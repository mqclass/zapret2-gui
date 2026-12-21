/**
 * Watchdog (strategy guard): background re-checks of the current strategy
 * and automatic escalation to a better one on confirmed degradation.
 *
 * Design constraints, all load-bearing:
 * - Checks use `refresh_probes` only: plain HTTP through the already
 *   running engine (YouTube runs a deep body probe there — still no
 *   engine restart). `probe_strategy` is NEVER used for checks: it
 *   restarts the engine per strategy and would drop connections on
 *   every tick.
 * - Only YouTube and Discord Gateway drive escalation. A failed CDN
 *   image download alone is insufficient reason to restart the engine.
 * - The probe-cycle lock keeps the watchdog's escalation cycle and the
 *   manual auto-tune modal from interleaving probes (each probe restarts
 *   the engine; two loops would attribute results to the wrong strategy).
 * - The headless cycle below mirrors DiagnosticsCard's manual cycle
 *   (pre-check, per-candidate probe_strategy, restore original state)
 *   without its modal UI. The candidate list itself is NOT duplicated:
 *   it is imported from DiagnosticsCard (AUTO_TUNE_CANDIDATES).
 */

import { invoke } from "@tauri-apps/api/core";
import type {
  LuaStrategy,
  DiagnosticsReport,
  ProbeStatus,
  StrategyProbeResult,
  EngineSnapshot,
  StrategyScreenResult,
  SupervisorStatusResponse,
  ProbeEvidence,
} from "../types";
import { formatErrorMessage } from "./error";

const unavailableEvidence = (measurement_scope: string): ProbeEvidence => ({
  schema_version: 1,
  measurement_scope,
  attempt_count: 0,
  success_count: 0,
  attempt_messages: [],
  median_ms: null,
  mean_ms: null,
  spread_ms: null,
  unstable: false,
});

export async function installedCandidates(defaults: string[]): Promise<string[]> {
  const list = await invoke<LuaStrategy[]>("list_strategies");
  const ids = new Set(list.map(s => s.id));
  const custom = list.filter(s => s.category === 'custom').map(s => s.id);
  return Array.from(new Set([...defaults.filter(id => ids.has(id)), ...custom]));
}

export async function liveStatus(): Promise<EngineSnapshot> {
  const { supervisor, engine_revision } = await invoke<SupervisorStatusResponse>('get_supervisor_status', { live: true });
  const { state, pid, active_strategy, active_custom_args = false } = supervisor;
  return { state, pid, active_strategy, active_custom_args, engine_revision };
}

export type RunningPreset = EngineSnapshot & { pid: number; active_strategy: string };

export function runningPreset(status: EngineSnapshot): status is RunningPreset {
  return status.state === 'running' && !status.active_custom_args &&
    !!status.active_strategy && status.pid != null && status.pid > 0;
}

export function sameRun(status: EngineSnapshot, expected: EngineSnapshot): boolean {
  return status.engine_revision === expected.engine_revision && status.state === expected.state &&
    status.pid === expected.pid && status.active_strategy === expected.active_strategy && !status.active_custom_args;
}

export function afterProbe(previous: EngineSnapshot, result: StrategyScreenResult): EngineSnapshot {
  return result.engine_pid ? { ...previous, state: 'running', pid: result.engine_pid, active_strategy: result.strategy_id } : previous;
}

export function ownsEngine(current: EngineSnapshot, expected: EngineSnapshot): boolean {
  // A failed launch can leave stale PID fields. Manual actions always change
  // the revision, including a failed start or a stop while already stopped.
  return sameRun(current, expected) || (current.engine_revision === expected.engine_revision &&
    current.state === 'error' && !current.active_custom_args);
}

export type RestoreResult =
  | { state: 'restored'; run: RunningPreset }
  | { state: 'failed'; currentId: string }
  | { state: 'interrupted' };

/** Both tuning modes must give manual actions priority, even during a retry. */
export async function restoreAfterCycle(original: RunningPreset, owned: EngineSnapshot): Promise<RestoreResult> {
  let attempted = false;
  for (let attempt = 0; ; attempt++) {
    let current: EngineSnapshot;
    try {
      current = await liveStatus();
    } catch {
      if (attempt >= 2) return { state: 'failed', currentId: '' };
      await new Promise(resolve => setTimeout(resolve, 500));
      continue;
    }
    if (current.engine_revision !== original.engine_revision) return { state: 'interrupted' };
    if (runningPreset(current) && current.active_strategy === original.active_strategy) {
      return attempted || sameRun(current, owned) ? { state: 'restored', run: current } : { state: 'interrupted' };
    }
    if (!ownsEngine(current, owned)) return { state: 'interrupted' };
    if (attempt >= 2) return { state: 'failed', currentId: runningPreset(current) ? current.active_strategy : '' };
    try {
      attempted = true;
      await invoke('start_supervisor', { strategyId: original.active_strategy, expected: current });
    } catch (err) {
      if (formatErrorMessage(err) === 'ENGINE_CHANGED') return { state: 'interrupted' };
    }
    if (attempt === 0) await new Promise(resolve => setTimeout(resolve, 500));
  }
}

/* Shared probe-cycle state (module-level: App, DiagnosticsCard and the
 * watchdog hook all run in the same webview). */

let autoTuneModalOpen = false;

export function setAutoTuneModalOpenFlag(open: boolean): void {
  autoTuneModalOpen = open;
}

export function isAutoTuneModalOpen(): boolean {
  return autoTuneModalOpen;
}

let classifierModalOpen = false;

export function setClassifierModalOpenFlag(open: boolean): void {
  classifierModalOpen = open;
}

export function isClassifierModalOpen(): boolean {
  return classifierModalOpen;
}

let probeCycleRunning = false;
const cycleEndListeners = new Set<() => void>();

export function onProbeCycleEnd(listener: () => void) {
  cycleEndListeners.add(listener);
  return () => { cycleEndListeners.delete(listener); };
}

export function isProbeCycleRunning(): boolean {
  return probeCycleRunning;
}

export function setProbeCycleRunning(running: boolean): void {
  if (probeCycleRunning === running) return;
  probeCycleRunning = running;
  if (!running) cycleEndListeners.forEach(listener => listener());
}

/** Auto-tune scoring: Operational 2, Degraded 1, anything else 0. */
export function scoreStatus(status: ProbeStatus): number {
  return status === "operational" ? 2 : status === "degraded" ? 1 : 0;
}

/** YouTube/Discord Gateway subscore (0-4), excluding the CDN. */
export function ytDiscScore(report: DiagnosticsReport): number {
  return scoreStatus(report.youtube.status) + scoreStatus(report.discord.status);
}

/** Same YouTube/Discord subscore for a probe-cycle result. */
export function probeYtDiscScore(result: StrategyProbeResult): number {
  return (
    scoreStatus(result.youtube_status) + scoreStatus(result.discord_status)
  );
}

/**
 * Services that count toward degradation. "checking" is not degradation:
 * a report mid-flight must not count as a failed check.
 */
export function degradedServices(report: DiagnosticsReport): string[] {
  const out: string[] = [];
  if (
    report.youtube.status === "degraded" ||
    report.youtube.status === "blocked"
  ) {
    out.push("YouTube");
  }
  if (
    report.discord.status === "degraded" ||
    report.discord.status === "blocked"
  ) {
    out.push("Discord");
  }
  return out;
}

/**
 * Cycle winner for the watchdog: highest YouTube/Discord subscore, then
 * lowest average ping. Requires a positive
 * YouTube/Discord subscore: a candidate that fixes nothing is not a win.
 */
export function pickWinner(
  results: StrategyProbeResult[]
): StrategyProbeResult | null {
  const usable = results.filter(
    (r) =>
      r != null &&
      typeof r === "object" &&
      !r.error &&
      r.engine_running &&
      probeYtDiscScore(r) > 0
  );
  const sorted = [...usable].sort(
    (a, b) =>
      probeYtDiscScore(b) - probeYtDiscScore(a) ||
      (a.average_ping_ms ?? Number.MAX_SAFE_INTEGER) -
        (b.average_ping_ms ?? Number.MAX_SAFE_INTEGER)
  );
  return sorted[0] ?? null;
}

export interface HeadlessCycleDeps {
  candidates: string[];
  trigger: RunningPreset;
  /** Abort between probes (e.g. the user opened the manual modal). */
  isCancelled: () => boolean;
  networkId?: string | null;
}

/**
 * Headless auto-tune cycle: recheck the present preset first, then probe
 * alternatives until YouTube and Discord Gateway are both Operational,
 * then restore the original engine state exactly like the manual modal
 * does. A winner can only be applied to the verified restored process.
 */
export async function runHeadlessAutoTune(
  deps: HeadlessCycleDeps
): Promise<{ results: StrategyProbeResult[]; restore: RestoreResult } | null> {
  // Claimed synchronously before the first await: whoever claims the lock
  // first runs, the other side (manual modal or watchdog tick) backs off.
  if (isProbeCycleRunning() || deps.isCancelled()) return null;
  setProbeCycleRunning(true);
  try {
    // Only the process that produced both failed checks can trigger a cycle.
    // List discovery may take time, so verify ownership after it finishes.
    const installed = await installedCandidates(deps.candidates);
    const currentId = deps.trigger.active_strategy;
    const candidates = installed.includes(currentId)
      ? [currentId, ...installed.filter(id => id !== currentId)] : installed;
    if (!candidates.length || !sameRun(await liveStatus(), deps.trigger)) return null;
    const results: StrategyProbeResult[] = [];
    let owned: EngineSnapshot = deps.trigger;
    let restore: RestoreResult;
    try {
      for (const id of candidates) {
        if (deps.isCancelled()) break;
        try {
          const res = await invoke<StrategyProbeResult>("probe_strategy", {
            strategyId: id,
            expected: owned,
            networkId: deps.networkId ?? null,
          });
          if (res == null || typeof res !== "object") {
            // Same latent hole as the manual modal: a null probe result
            // must never reach the results array (it crashes the
            // winner sort downstream). Treat it like a failed probe.
            throw new Error("Проверка не вернула результат");
          }
          results.push(res);
          owned = afterProbe(owned, res);
          if (res.error && /ADMIN_REQUIRED|SVC_UNREACHABLE|ENGINE_CHANGED|APP_EXITING|NETWORK_/.test(res.error)) {
            results.length = 0;
            break;
          }
        } catch (err) {
          console.error("Watchdog probe error:", err);
          results.push({
            strategy_id: id,
            engine_pid: null,
            strategy_name: id,
            youtube_status: "blocked",
            youtube_ms: null,
            discord_status: "blocked",
            discord_ms: null,
            discord_cdn_status: "blocked",
            discord_cdn_ms: null,
            youtube_evidence: unavailableEvidence('youtube_web_body'),
            discord_evidence: unavailableEvidence('discord_gateway'),
            discord_cdn_evidence: unavailableEvidence('discord_cdn_image'),
            score: 0,
            average_ping_ms: null,
            engine_running: false,
            error: formatErrorMessage(err),
          });
        }
        // Do not start another candidate over a manual stop, a one-off
        // launch, or a different preset selected during the previous probe.
        const current = await liveStatus();
        if (!ownsEngine(current, owned)) return null;
        owned = current;
        // No later candidate can improve on two Operational services. CDN
        // availability and a few milliseconds do not justify more restarts.
        const result = results[results.length - 1];
        if (result?.engine_running && !result.error && probeYtDiscScore(result) === 4) break;
      }
    } catch (err) {
      // No decision based on partial results if the service disappeared.
      results.length = 0;
      console.warn('Watchdog lost engine status:', err);
    } finally {
      restore = await restoreAfterCycle(deps.trigger, owned);
    }
    return { results, restore };
  } finally {
    setProbeCycleRunning(false);
  }
}
