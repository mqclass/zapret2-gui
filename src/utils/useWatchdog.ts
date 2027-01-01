/**
 * Watchdog hook: periodic light checks of the current strategy, automatic
 * escalation on confirmed degradation. Used once, in App.
 *
 * Tick rules:
 * - Only while the engine is running. Stopped/starting/stopping ticks are
 *   skipped and do not count toward the failure streak.
 * - Never while the manual auto-tune modal is open or a probe cycle is
 *   already running (same lock the modal respects).
 * - A failed light check (refresh_probes error) is not degradation
 *   evidence: it is skipped, not counted. A mid-flight "checking"
 *   report is likewise skipped, not treated as a clean bill of health.
 * - The same service must degrade on two ticks (15 minutes apart by
 *   default). A complete outage resets the streak instead of cycling
 *   every profile while there is no evidence of connectivity.
 * - The failure streak resets whenever the active strategy changes, for
 *   any reason: a new strategy starts with a clean slate.
 * - Escalation ranks candidates and compares against the present on the
 *   YouTube/Discord Gateway subscore only (0-4). A CDN failure alone
 *   must not decide the switch. Rollback is manual, via the Strategies tab.
 * - A cycle takes minutes, so before applying the winner the hook
 *   re-validates that nothing changed mid-cycle: still enabled, engine
 *   still running, same strategy the trigger fired on, modal still
 *   closed. A user switch, stop, or disable during the cycle wins over
 *   the watchdog. The toast fires only after verifying the engine
 *   actually moved to the winner.
 */

import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { notifyUser } from "./notify";
import { formatErrorMessage } from './error';
import { readNetwork } from './network';
import { AUTO_TUNE_CANDIDATES } from "../components/DiagnosticsCard";
import {
  degradedServices,
  isAutoTuneModalOpen,
  isComparisonOpen,
  isClassifierModalOpen,
  isProbeCycleRunning,
  liveStatus,
  runningPreset,
  sameRun,
  type RunningPreset,
  ytDiscScore,
  probeYtDiscScore,
  pickWinner,
  runHeadlessAutoTune,
} from "./watchdog";
import type {
  DiagnosticsReport,
  LuaStrategy,
  EngineSnapshot,
} from "../types";

export interface UseWatchdogOptions {
  enabled: boolean;
  intervalMinutes: number;
  networkId?: string | null;
  strategies: LuaStrategy[];
  onApplyStrategy: (
    id: string,
    opts?: { silent?: boolean; expected?: EngineSnapshot }
  ) => Promise<void>;
}

export function useWatchdog(options: UseWatchdogOptions): void {
  const { t } = useI18n();
  const optsRef = useRef(options);
  optsRef.current = options;
  const tRef = useRef(t);
  tRef.current = t;
  const previousFailure = useRef<{ run: RunningPreset; services: string[] } | null>(null);
  const tickInFlightRef = useRef(false);
  const revision = useRef(0);

  useEffect(() => {
    // Fresh streak on every (re)arm: disabling, enabling, or changing
    // the cadence all start from zero, so a stale streak can never
    // escalate on a single fresh tick after re-enable.
    previousFailure.current = null;
    if (!options.enabled) return;
    const ms =
      Math.min(120, Math.max(5, options.intervalMinutes)) * 60_000;
    // Immediate first tick on mount/enable: the tick itself no-ops
    // unless the engine is running, so this cannot start an engine.
    void tick();
    const timer = window.setInterval(() => {
      void tick();
    }, ms);
    return () => {
      revision.current++;
      window.clearInterval(timer);
    };
    // Tick reads fresh values from optsRef; only the cadence restarts here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [options.enabled, options.intervalMinutes, options.networkId]);

  async function tick(): Promise<void> {
    // A tick is async and the interval does not await it: a slow
    // refresh_probes (slow network) could otherwise overlap the next
    // tick, and two overlapping ticks would each count the same
    // degradation, escalating after one real interval instead of two
    // consecutive ticks. The in-flight guard drops the overlap.
    if (tickInFlightRef.current) return;
    tickInFlightRef.current = true;
    try {
      await tickOnce(revision.current);
    } catch (err) {
      if (formatErrorMessage(err) !== 'ENGINE_CHANGED') console.warn('Watchdog check failed:', err);
    } finally {
      tickInFlightRef.current = false;
    }
  }

  async function tickOnce(version: number): Promise<void> {
    // The window may have spent hours in the tray on a different connection.
    // Refresh the OS cost before issuing any background network request.
    const network = await readNetwork();
    // A tunnel failure must not trigger a background round of engine restarts.
    if (network.tunnel_route) {
      previousFailure.current = null;
      return;
    }
    const cancelled = () => version !== revision.current || !optsRef.current.enabled ||
      isAutoTuneModalOpen() || isComparisonOpen() || isClassifierModalOpen() || network.economy ||
      network.id !== optsRef.current.networkId;
    if (cancelled() || isProbeCycleRunning()) return;
    // A hidden window has no heartbeat. Even the same preset may have
    // restarted in the tray, so bind both samples to the live process.
    const before = await liveStatus();
    if (!runningPreset(before)) {
      previousFailure.current = null;
      return;
    }
    if (cancelled() || isProbeCycleRunning()) return;
    const report = await invoke<DiagnosticsReport>('refresh_probes');
    if (!sameRun(await liveStatus(), before)) {
      previousFailure.current = null;
      return;
    }
    if (cancelled() || isProbeCycleRunning()) return;
    // A server asking us to back off cannot justify changing a profile.
    if ([report.youtube, report.discord, report.discord_voice].some(m => m?.http_status === 429)) {
      previousFailure.current = null;
      return;
    }
    // A mid-flight report proves nothing either way: skip, do not reset.
    if (
      report.youtube.status === "checking" ||
      report.discord.status === "checking"
    ) {
      return;
    }
    // Use the other targets in this very sample. A blocked endpoint can
    // still have an HTTP status (e.g. a login page instead of Discord JSON).
    const connected = [report.youtube, report.discord, report.discord_voice,
      report.telegram, report.twitter, report.cloudflare].some(metric =>
      metric?.status === 'operational' || (metric?.status === 'degraded' &&
        metric.http_status != null && metric.http_status >= 200 && metric.http_status < 400));
    if (!connected) {
      previousFailure.current = null;
      return;
    }
    const bad = degradedServices(report);
    const previous = previousFailure.current;
    const repeated = previous && sameRun(before, previous.run)
      ? bad.filter(service => previous.services.includes(service)) : [];
    if (!repeated.length) {
      previousFailure.current = bad.length ? { run: before, services: bad } : null;
      return;
    }
    previousFailure.current = null;
    const latest = await readNetwork();
    if (latest.tunnel_route || latest.economy || latest.id !== network.id || cancelled()) return;
    await escalate(report, repeated, before, cancelled);
  }

  async function escalate(
    triggerReport: DiagnosticsReport,
    bad: string[],
    trigger: RunningPreset,
    cancelled: () => boolean
  ): Promise<void> {
    try {
      const cycle = await runHeadlessAutoTune({
        candidates: AUTO_TUNE_CANDIDATES,
        trigger,
        isCancelled: cancelled,
        networkId: optsRef.current.networkId ?? null,
      });
      if (!cycle || cycle.restore.state === 'interrupted') return;
      const { results, restore } = cycle;
      const o3 = optsRef.current;
      if (restore.state === 'failed') {
        const tt = tRef.current;
        const origName =
          o3.strategies.find((s) => s.id === trigger.active_strategy)?.name ??
          trigger.active_strategy;
        const curName =
          o3.strategies.find((s) => s.id === restore.currentId)?.name ??
          restore.currentId;
        await notifyUser(
          tt.notify.watchdogRestoreFailedTitle,
          curName ? tt.notify.watchdogRestoreFailedBody
            .replace("{from}", origName)
            .replace("{to}", curName) : tt.diagnostics.autoTuneRestoreFailed
        );
        return;
      }
      // The cycle took minutes: re-validate everything before touching
      // the engine. A user switch, stop, disable, or an opened modal
      // during the cycle wins over the watchdog, unconditionally.
      if (restore.state !== 'restored' || cancelled() || !results.length) return;
      const winner = pickWinner(results);
      const currentId = trigger.active_strategy;
      // Baseline: when the present strategy was itself probed in this
      // cycle, its fresh cycle score replaces the minutes-old trigger
      // report score, so a recovered present cannot lose to an equal
      // candidate. Both scores use the same YouTube/Discord mapping
      // (Operational 2, Degraded 1, anything else 0), so they compare
      // directly. A failed probe of the present (engine not running)
      // is not a usable baseline: fall back to the trigger report.
      const freshCurrent = results.find(
        (r) => r.strategy_id === currentId
      );
      const currentScore =
        freshCurrent && freshCurrent.engine_running && !freshCurrent.error
          ? probeYtDiscScore(freshCurrent)
          : ytDiscScore(triggerReport);
      if (
        !winner ||
        winner.strategy_id === currentId ||
        probeYtDiscScore(winner) <= currentScore
      ) {
        return;
      }
      const network = await readNetwork();
      if (network.tunnel_route || network.economy || network.id !== o3.networkId) return;
      const current = await liveStatus();
      if (!sameRun(current, restore.run) || cancelled() || isProbeCycleRunning()) return;
      const fromName =
        o3.strategies.find((s) => s.id === currentId)?.name ?? currentId;
      await o3.onApplyStrategy(winner.strategy_id, { silent: true, expected: current });
      // handleStartStrategy can silently no-op (engine transition guard),
      // so toast only after verifying the engine actually moved.
      const st = await liveStatus();
      if (!runningPreset(st) || st.active_strategy !== winner.strategy_id || st.engine_revision !== current.engine_revision) return;
      const tt = tRef.current;
      const body = fromName
        ? tt.notify.watchdogSwitchedBody
            .replace("{services}", bad.join(", "))
            .replace("{from}", fromName)
            .replace("{to}", winner.strategy_name)
        : tt.notify.watchdogSwitchedBodyNoFrom
            .replace("{services}", bad.join(", "))
            .replace("{to}", winner.strategy_name);
      await notifyUser(tt.notify.watchdogSwitchedTitle, body);
    } catch (err) {
      console.error("Watchdog escalation error:", err);
    }
  }
}
