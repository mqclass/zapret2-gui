import React, { useState, useCallback, useRef, useEffect } from "react";
import { createPortal } from "react-dom";
import { Sparkles, Zap, Loader2, X, HelpCircle, RotateCw } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import {
  EngineSnapshot,
  ProbeStatus,
  StrategyProbeResult,
  StrategyScreenResult,
  ProbeEvidence,
} from "../types";
import { ClassifierModal, ClassifierTargetRequest } from "./ClassifierModal";
import { ProbeStatusBadge } from "./ProbeStatusBadge";
import { VideoEvidence } from './VideoEvidence';
import { shouldOfferClassifier } from "../utils/classifier";
import { NavTab } from "./Sidebar";
import { useI18n } from "../i18n";
import { formatErrorMessage, profileCheckError } from "../utils/error";
import { preferCandidate, readNetwork } from '../utils/network';
import {
  installedCandidates,
  afterProbe,
  liveStatus,
  ownsEngine,
  restoreProbeState,
  runningPreset,
  sameRun,
  isProbeCycleRunning,
  setAutoTuneModalOpenFlag,
  setProbeCycleRunning,
} from "../utils/watchdog";

// Built-in order. installedCandidates appends saved custom profiles. The winws2
// lua presets (yt4k, discord-light, tspu-max) are included; sites-light
// is deliberately left out: the weakest tier cannot win YouTube/Discord
// probes, it is a manual pick for weak hardware.
// Exported: the watchdog's escalation cycle reuses this exact list
// instead of maintaining a second one.
export const AUTO_TUNE_CANDIDATES = [
  "flowseal-alt",
  "flowseal-alt11",
  "flowseal-fake-tls-auto",
  "zapret2-ru-ultimate",
  "flowseal-general",
  "yt4k",
  "discord-light",
  "tspu-max",
  "extsplit",
  "firstbyte",
  "prism",
  "orbit",
  "clone",
  "syndata",
  "ipfrag",
  // YouTube WS: resets the first googlevideo connection and shrinks
  // the retry's window so the server has to fragment its replies. It
  // costs speed by design, so it is probed only after the presets that
  // do not, and it will not win probes that do not measure video
  // download specifically.
  "wssize",
  "prism-ws",
  // Imported kinlay0 strategies: new techniques, probed after the
  // proven candidates — they exist for providers where the whole
  // standard pool fails.
  "kinlay0-double-fake",
  "kinlay0-double-fake-alt",
  "kinlay0-double-fake-alt2",
  "kinlay0-single-fake",
  "kinlay0-single-fake-alt",
  "kinlay0-hostfakesplit-ts",
  "kinlay0-hostfakesplit-ts-alt",
  // Second kinlay0 group: the ClientHello clone (EXP5), the EXP mix
  // and the continuations of known families, in translator order.
  "kinlay0-exp5",
  "kinlay0-exp",
  "kinlay0-alt14",
  "kinlay0-alt15",
  "kinlay0-alt16",
  "kinlay0-simple-fake-alt3",
  "kinlay0-simple-fake-alt4",
  "kinlay0-fake-tls-auto-alt4",
  "kinlay0-fake-tls-auto-alt5",
  "kinlay0-fake-tls-auto-alt6",
  "kinlay0-legacy10",
  "kinlay0-legacy11",
  "kinlay0-exp1",
  "kinlay0-exp2",
  "kinlay0-exp3",
  "kinlay0-exp4",
  "kinlay0-experimental-ts",
  // Third kinlay0 group, last: CIRCULAR/CIRCULAR1. The circular
  // orchestrator rotates between two desync chains per section when
  // the current one fails — a second controller on top of the
  // watchdog and auto-tune, so they are probed last.
  "kinlay0-circular",
  "kinlay0-circular1",
];

export const PUBLIC_PRESETS: ReadonlySet<string> = new Set([...AUTO_TUNE_CANDIDATES, 'flowseal-simple-fake', 'antidpi', 'sites-light']);

export type AutoTuneGoal = 'youtube' | 'discord' | 'all';
export const AUTO_TUNE_DEFAULT_GOAL: AutoTuneGoal = 'all';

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

function statusScore(status: ProbeStatus): number {
  return status === 'operational' ? 2 : status === 'degraded' ? 1 : 0;
}

export function probeGoalScore(result: StrategyProbeResult, goal: AutoTuneGoal): number {
  // A page by itself earns partial credit only. Keep the underlying website
  // result intact so users can distinguish a CDN failure from a site failure.
  const video = result.youtube_video?.status;
  const youtube = Math.min(statusScore(result.youtube_status), video === 'received' ? 2 : 1);
  return goal === 'youtube' ? youtube
    : goal === 'discord' ? statusScore(result.discord_status) + statusScore(result.discord_cdn_status)
    : youtube + statusScore(result.discord_status) + statusScore(result.discord_cdn_status);
}

export function AutoTuneGoalSelect({ value, onChange, disabled }: {
  value: AutoTuneGoal;
  onChange: (goal: AutoTuneGoal) => void;
  disabled?: boolean;
}) {
  const { t } = useI18n();
  return <label className="flex flex-wrap items-center gap-1.5 text-[11px] text-ink3">
    <span>{t.diagnostics.autoTuneGoalLabel}</span>
    <select value={value} disabled={disabled}
      onChange={event => onChange(event.target.value as AutoTuneGoal)}
      className="rounded-control border border-line bg-cardin px-2 py-1 text-xs text-ink2 disabled:opacity-50">
      <option value="all">{t.diagnostics.autoTuneGoalAll}</option>
      <option value="youtube">{t.diagnostics.autoTuneGoalYoutube}</option>
      <option value="discord">{t.diagnostics.autoTuneGoalDiscord}</option>
    </select>
  </label>;
}

function ProbeAttemptDetails({
  youtubeEvidence,
  discordEvidence,
  discordCdnEvidence,
}: {
  youtubeEvidence: ProbeEvidence;
  discordEvidence: ProbeEvidence;
  discordCdnEvidence: ProbeEvidence;
}) {
  const { t } = useI18n();
  const probes = [
    { label: "YouTube", evidence: youtubeEvidence },
    { label: "Gateway", evidence: discordEvidence },
    { label: "CDN", evidence: discordCdnEvidence },
  ].map(probe => ({ ...probe, messages: probe.evidence.attempt_messages ?? [] }))
    .filter(probe => probe.messages.length > 0);
  if (!probes.length) return null;

  return (
    <details className="w-full text-[10px] text-ink5">
      <summary className="cursor-pointer select-text">{t.diagnostics.autoTuneProbeDetails}</summary>
      <div className="mt-1 space-y-1 pl-2">
        {probes.map(({ label, messages }) => (
          <div key={label}>
            <span className="text-ink4">{label}: </span>
            {messages.map((message, index) => (
              <span key={`${label}-${index}`}>
                {index > 0 ? " · " : ""}{index + 1}. {message}
              </span>
            ))}
          </div>
        ))}
      </div>
    </details>
  );
}

/** Ranked finalists after screening, in addition to early confirmations. */
export const AUTO_TUNE_FINALIST_LIMIT = 8;
/** Confirm a few viable screens before scanning the entire candidate pool. */
const AUTO_TUNE_EARLY_CONFIRM_LIMIT = 3;

// Either service may qualify a candidate for 'all'; a specific goal only
// ranks its own screen. Providers can restrict the services independently.
function screenStatusRank(status: ProbeStatus): number {
  switch (status) {
    case "operational":
      return 0;
    case "degraded":
      return 1;
    default:
      return 2;
  }
}

function compareScreenResults(a: StrategyScreenResult, b: StrategyScreenResult, goal: AutoTuneGoal): number {
  const statuses = (result: StrategyScreenResult) => goal === 'youtube' ? [result.youtube_status]
    : goal === 'discord' ? [result.discord_status, result.discord_cdn_status]
      : [result.youtube_status, result.discord_status, result.discord_cdn_status];
  const rank = (result: StrategyScreenResult) => statuses(result).reduce((sum, status) => sum + screenStatusRank(status), 0);
  const latency = (result: StrategyScreenResult) => {
    const metrics = goal === 'youtube' ? [[result.youtube_status, result.youtube_ms]]
      : goal === 'discord' ? [[result.discord_status, result.discord_ms], [result.discord_cdn_status, result.discord_cdn_ms]]
        : [[result.youtube_status, result.youtube_ms], [result.discord_status, result.discord_ms], [result.discord_cdn_status, result.discord_cdn_ms]];
    const values = metrics.filter(([status, ms]) => screenStatusRank(status as ProbeStatus) < 2 && typeof ms === 'number')
      .map(([, ms]) => ms as number);
    return values.length ? Math.floor(values.reduce((sum, ms) => sum + ms, 0) / values.length) : Number.MAX_SAFE_INTEGER;
  };
  return (
    rank(a) - rank(b) || latency(a) - latency(b)
  );
}

function measured(result: StrategyScreenResult): boolean {
  return result.engine_running && result.error == null;
}

function isViableScreen(r: StrategyScreenResult, goal: AutoTuneGoal = AUTO_TUNE_DEFAULT_GOAL): boolean {
  return (
    measured(r) &&
    (goal === 'youtube' ? [r.youtube_status] : goal === 'discord' ? [r.discord_status, r.discord_cdn_status]
      : [r.youtube_status, r.discord_status, r.discord_cdn_status]).some(status => status === 'operational' || status === 'degraded')
  );
}

function selectFinalists(
  screened: StrategyScreenResult[],
  limit: number = AUTO_TUNE_FINALIST_LIMIT,
  goal: AutoTuneGoal = AUTO_TUNE_DEFAULT_GOAL,
): StrategyScreenResult[] {
  return [...screened].filter(result => isViableScreen(result, goal)).sort((a, b) => compareScreenResults(a, b, goal)).slice(0, limit);
}

function confirmsGoal(res: StrategyProbeResult, goal: AutoTuneGoal): boolean {
  if (!measured(res)) return false;
  if (goal !== 'discord' && res.youtube_video?.status !== 'received') return false;
  const stable = (evidence: ProbeEvidence) => evidence.attempt_count >= 2
    && evidence.success_count === evidence.attempt_count && !evidence.unstable;
  return goal === 'youtube' ? res.youtube_status === 'operational' && stable(res.youtube_evidence)
    : goal === 'discord' ? res.discord_status === 'operational' && stable(res.discord_evidence)
      && res.discord_cdn_status === 'operational' && stable(res.discord_cdn_evidence)
    : res.youtube_status === 'operational' && stable(res.youtube_evidence)
      && res.discord_status === 'operational' && stable(res.discord_evidence)
      && res.discord_cdn_status === 'operational' && stable(res.discord_cdn_evidence);
}

function compareGoalResults(a: StrategyProbeResult, b: StrategyProbeResult, goal: AutoTuneGoal): number {
  const latency = (result: StrategyProbeResult) => {
    const metrics = goal === 'youtube' ? [[result.youtube_status, result.youtube_ms]]
      : goal === 'discord' ? [[result.discord_status, result.discord_ms], [result.discord_cdn_status, result.discord_cdn_ms]]
      : [[result.youtube_status, result.youtube_ms], [result.discord_status, result.discord_ms], [result.discord_cdn_status, result.discord_cdn_ms]];
    const values = metrics.filter(([status, ms]) => (status === 'operational' || status === 'degraded') && typeof ms === 'number')
      .map(([, ms]) => ms as number);
    return values.length ? values.reduce((sum, value) => sum + value, 0) / values.length : Number.MAX_SAFE_INTEGER;
  };
  return Number(measured(b)) - Number(measured(a)) || Number(confirmsGoal(b, goal)) - Number(confirmsGoal(a, goal))
    || probeGoalScore(b, goal) - probeGoalScore(a, goal) || latency(a) - latency(b);
}

export interface UseAutoTuneOptions {
  goal?: AutoTuneGoal;
  onSelectAndStartStrategy?: (strategyId: string) => void;
  onNavigateTab?: (tab: NavTab) => void;
  /** Sink for user-initiated action errors (auto-tune pre-check failures). */
  onError?: (message: string | null) => void;
}

export interface UseAutoTuneResult {
  isAutoTuning: boolean;
  startAutoTune: () => void;
  /** The results modal (portal) plus the classifier modal it can offer. */
  autoTuneModal: React.ReactNode;
}

/**
 * Auto-tune: real per-strategy probing. The engine restarts on each
 * candidate, so connections drop during the run and the original state
 * is restored at the end (even on cancel or error). Extracted from
 * DiagnosticsCard so the dashboard's «Подобрать автоматически» button
 * opens the exact same modal with the exact same cycle; each host
 * component owns an instance, and the shared probe lock in
 * utils/watchdog keeps two cycles from ever interleaving.
 */
export function useAutoTune({
  goal = AUTO_TUNE_DEFAULT_GOAL,
  onSelectAndStartStrategy,
  onNavigateTab,
  onError,
}: UseAutoTuneOptions): UseAutoTuneResult {
  const { t } = useI18n();
  const reportError = useCallback(
    (message: string | null) => {
      onError?.(message === null ? null : profileCheckError(message, t));
    },
    [onError, t]
  );

  const [isAutoTuning, setIsAutoTuning] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [elapsedSeconds, setElapsedSeconds] = useState(0);
  const [showScreening, setShowScreening] = useState(false);
  const [autoTuneProgress, setAutoTuneProgress] = useState<{
    phase: "screen" | "final";
    index: number;
    total: number;
    id: string;
  } | null>(null);
  const [probeResults, setProbeResults] = useState<StrategyProbeResult[] | null>(null);
  // Keep the measured goal with the results, even if the launch selector changes.
  const [runGoal, setRunGoal] = useState<AutoTuneGoal>(goal);
  const [tunnelRoute, setTunnelRoute] = useState(false);
  // Phase-1 screens: kept for the classifier gate when phase 2 is
  // skipped (total screen failure) — the screened evidence is what makes
  // that failure honest and classifiable.
  const [screenResults, setScreenResults] = useState<StrategyScreenResult[] | null>(null);
  const [isAutoTuneModalOpen, setIsAutoTuneModalOpen] = useState(false);
  // Fast mode confirms early candidates before scanning the whole pool.
  // The ref mirrors the checkbox so the running loop reads the
  // live value — state captured at loop start would be stale.
  const [fastMode, setFastMode] = useState(true);
  const fastModeRef = useRef(true);
  const handleFastModeChange = useCallback((checked: boolean) => {
    setFastMode(checked);
    fastModeRef.current = checked;
  }, []);
  const autoTuneCancelRef = useRef(false);
  const autoTuneRunningRef = useRef(false);
  // Navigating away unmounts the only UI that can cancel this loop. Finish
  // the current measurement, then run the normal restore path and release it.
  useEffect(() => () => { autoTuneCancelRef.current = true; }, []);

  // Block classifier hint (§5): offered after an honest auto-tune
  // failure, behind the §5.2 gate in utils/classifier.
  const [classifierReq, setClassifierReq] = useState<ClassifierTargetRequest | null>(null);
  const [isClassifierOpen, setIsClassifierOpen] = useState(false);
  const [classifierBusy, setClassifierBusy] = useState(false);
  const classifierTarget = runGoal === 'discord' ? 'discord' : 'youtube';
  const classifierName = classifierTarget === 'discord' ? 'Discord' : 'YouTube';

  const handleOfferClassifier = useCallback(() => {
    // §4.2: another cycle (watchdog) may have claimed the probe lock
    // since the results rendered — never start on top of it.
    if (isProbeCycleRunning()) {
      setClassifierBusy(true);
      return;
    }
    setClassifierBusy(false);
    setClassifierReq({ target: classifierTarget, targetName: classifierName });
    setIsClassifierOpen(true);
  }, [classifierTarget, classifierName]);

  // Publish the modal state for the watchdog: it never ticks while the
  // manual modal is open, and never starts a cycle under it. The
  // cleanup matters: the host unmounts when the user leaves the tab,
  // and a leaked "open" flag would silence the watchdog indefinitely.
  useEffect(() => {
    if (!isAutoTuneModalOpen) return;
    setAutoTuneModalOpenFlag(true);
    return () => setAutoTuneModalOpenFlag(false);
  }, [isAutoTuneModalOpen]);

  const handleAutoTune = useCallback(async () => {
    // Ref guard, set synchronously: the state guard alone is stale until
    // re-render, so a double click before then would start two loops
    // whose probes interleave and get attributed to the wrong strategy.
    if (autoTuneRunningRef.current) return;
    // The watchdog escalation cycle owns the same probe lock: a probe
    // restarts the engine, so two loops must never interleave. Claimed
    // synchronously here, cleared in the pre-check aborts and the loop
    // finally below.
    if (isProbeCycleRunning()) {
      reportError(t.diagnostics.autoTuneBusy);
      return;
    }
    setProbeCycleRunning(true);
    const startedAt = performance.now();
    autoTuneRunningRef.current = true;
    autoTuneCancelRef.current = false;
    reportError(null);

    // Pre-check: read the starting state for the restore step. Starting /
    // Stopping are waited out (up to ~5s); anything else aborts, since a
    // probe started mid-transition would measure the wrong engine.
    // No elevation refusal here: with a running engine probing works
    // (elevated GUI or attached svc), and without elevation the first
    // probe fails fast with ADMIN_REQUIRED, which aborts the loop below.
    let initial: EngineSnapshot;
    let candidates: string[];
    let networkId: string | null = null;
    try {
      let st = await liveStatus();
      for (
        let i = 0;
        i < 10 && !autoTuneCancelRef.current && (st.state === "starting" || st.state === "stopping");
        i++
      ) {
        await new Promise((r) => setTimeout(r, 500));
        st = await liveStatus();
      }
      if (st.state === "starting" || st.state === "stopping") {
        reportError(t.diagnostics.autoTuneBusy);
        autoTuneRunningRef.current = false;
        setProbeCycleRunning(false);
        return;
      }
      initial = st;
      if (st.active_custom_args || (st.state === 'running' && !runningPreset(st))) {
        throw new Error(t.diagnostics.autoTuneCustom);
      }
      candidates = await installedCandidates(AUTO_TUNE_CANDIDATES);
      const network = await readNetwork().catch(() => null);
      networkId = network?.id ?? null;
      setTunnelRoute(network?.tunnel_route === true);
      candidates = preferCandidate(candidates, network, goal);
    } catch (err) {
      console.error("Auto-tune pre-check error:", err);
      reportError(formatErrorMessage(err));
      autoTuneRunningRef.current = false;
      setProbeCycleRunning(false);
      return;
    }

    setIsAutoTuning(true);
    setRunGoal(goal);
    setProbeResults(null);
    setScreenResults(null);
    setClassifierBusy(false);
    setIsAutoTuneModalOpen(true);
    const results: StrategyProbeResult[] = [];
    const screened: StrategyScreenResult[] = [];
    const confirmed = new Set<string>();
    let probedAny = false;
    let owned = initial;
    // Check before every launch, including the first finalist. A tray action
    // can change the process while a slow screen is still returning to JS.
    const canContinue = async () => {
      if (autoTuneCancelRef.current) return false;
      const current = await liveStatus();
      if (autoTuneCancelRef.current) return false;
      if (!(probedAny ? ownsEngine(current, owned) : sameRun(current, initial))) return false;
      owned = current;
      return true;
    };
    // ADMIN_REQUIRED / SVC_UNREACHABLE aborts the whole run (both
    // phases): without elevation — or without a reachable svc — no
    // probe can measure anything, and phase 2 would only repeat the
    // same failure on the finalists.
    let aborted = false;
    let finishEarly = false;
    const confirmCandidate = async (id: string, reuseRunning: boolean): Promise<boolean> => {
      confirmed.add(id);
      try {
        const res = await invoke<StrategyProbeResult>("probe_strategy", {
          strategyId: id, expected: owned, reuseRunning, networkId, checkVideo: goal !== 'discord',
        });
        if (res == null || typeof res !== "object") {
          throw new Error("Проверка не вернула результат");
        }
        results.push(res);
        owned = afterProbe(owned, res);
        if (res.error === 'PROBE_RATE_LIMITED') {
          reportError(t.diagnostics.probeRateLimited);
          aborted = true;
          return false;
        }
        if (res.error === 'ENGINE_CHANGED' || res.error === 'APP_EXITING' || res.error?.startsWith('NETWORK_')) {
          if (res.error?.startsWith('NETWORK_')) reportError(t.network.changed);
          aborted = true;
        }
        else if (res.error?.includes("SVC_UNREACHABLE")) {
          reportError(res.error);
          aborted = true;
        } else if (res.error?.includes("ADMIN_REQUIRED")) {
          reportError(t.adminGate.message);
          aborted = true;
        }
        return !aborted && confirmsGoal(res, goal);
      } catch (err) {
        console.error("Probe error:", err);
        results.push({
          strategy_id: id, engine_pid: null, strategy_name: id,
          youtube_status: "blocked", youtube_ms: null,
          youtube_evidence: unavailableEvidence('youtube_web_body'),
          discord_status: "blocked", discord_ms: null,
          discord_evidence: unavailableEvidence('discord_gateway'),
          discord_cdn_status: "blocked", discord_cdn_ms: null,
          discord_cdn_evidence: unavailableEvidence('discord_cdn_image'),
          score: 0, average_ping_ms: null, engine_running: false,
          error: formatErrorMessage(err),
        });
        return false;
      }
    };
    try {
      // Screen YouTube Web, Discord Gateway and CDN. Quick mode may confirm an
      // early candidate immediately; otherwise, rank the pool for phase 2.
      for (let i = 0; i < candidates.length; i++) {
        if (!await canContinue()) {
          aborted = true;
          break;
        }
        const id = candidates[i];
        setAutoTuneProgress({ phase: "screen", index: i + 1, total: candidates.length, id });
        probedAny = true;
        try {
          const res = await invoke<StrategyScreenResult>("probe_strategy_screen", { strategyId: id, expected: owned, networkId });
          if (res == null || typeof res !== "object") {
            // Same null-transport guard as the full probe below: a null
            // entry would crash the ranking comparator.
            throw new Error("Проверка не вернула результат");
          }
          screened.push(res);
          owned = afterProbe(owned, res);
          if (res.error === 'PROBE_RATE_LIMITED') {
            reportError(t.diagnostics.probeRateLimited);
            aborted = true;
            break;
          }
          if (res.error === 'ENGINE_CHANGED' || res.error === 'APP_EXITING' || res.error?.startsWith('NETWORK_')) {
            if (res.error?.startsWith('NETWORK_')) reportError(t.network.changed);
            aborted = true;
            break;
          }
          if (res.error && res.error.includes("SVC_UNREACHABLE")) {
            // A disconnected service is distinct from an elevation failure.
            reportError(res.error);
            aborted = true;
            break;
          }
          if (res.error && res.error.includes("ADMIN_REQUIRED")) {
            reportError(t.adminGate.message);
            aborted = true;
            break;
          }
          // Confirm while the screened process is still running. Limit
          // early work so difficult networks retain the ranked fallback.
          if (fastModeRef.current && confirmed.size < AUTO_TUNE_EARLY_CONFIRM_LIMIT && isViableScreen(res, goal)) {
            if (!await canContinue()) {
              aborted = true;
              break;
            }
            setAutoTuneProgress({ phase: "final", index: confirmed.size + 1, total: AUTO_TUNE_EARLY_CONFIRM_LIMIT, id });
            const perfect = await confirmCandidate(id, true);
            if (aborted) break;
            // Don't cycle through the whole pool in quick mode if the public
            // watch page repeatedly supplies no usable sample (e.g. consent).
            const noSample = results.length >= AUTO_TUNE_EARLY_CONFIRM_LIMIT &&
              results.every(row => row.youtube_video?.status === 'unavailable' || row.youtube_video?.status === 'adaptive');
            if ((perfect || noSample) && fastModeRef.current) {
              finishEarly = true;
              break;
            }
          }
        } catch (err) {
          console.error("Screen error:", err);
          screened.push({
            strategy_id: id,
            engine_pid: null,
            strategy_name: id,
            youtube_status: "blocked",
            youtube_ms: null,
            youtube_evidence: unavailableEvidence('youtube_web'),
            discord_status: 'blocked',
            discord_ms: null,
            discord_evidence: unavailableEvidence('discord_gateway'),
            discord_cdn_status: 'blocked',
            discord_cdn_ms: null,
            discord_cdn_evidence: unavailableEvidence('discord_cdn_image'),
            engine_running: false,
            error: formatErrorMessage(err),
          });
        }
      }
      // Phase 2: full probes on the top-8 screened finalists, in ranked
      // order. Skipped on cancel, on abort, and when no candidate
      // survived the screen — in the last case the classifier hint below
      // reads the screened evidence instead of full results.
      const finalists = aborted || autoTuneCancelRef.current || finishEarly ? []
        : selectFinalists(screened, AUTO_TUNE_FINALIST_LIMIT, goal).filter(result => !confirmed.has(result.strategy_id));
      for (let i = 0; i < finalists.length; i++) {
        if (!await canContinue()) {
          aborted = true;
          break;
        }
        const id = finalists[i].strategy_id;
        setAutoTuneProgress({ phase: "final", index: i + 1, total: finalists.length, id });
        probedAny = true;
        const perfect = await confirmCandidate(id, false);
        if (aborted || (fastModeRef.current && perfect)) break;
      }
    } catch (err) {
      aborted = true;
      reportError(formatErrorMessage(err));
    } finally {
      // Restore only what the loop itself left behind. The user may have
      // intervened while a probe was in flight (started or stopped the
      // engine by hand): re-read the state and never override their choice.
      if (probedAny) {
        try {
          await restoreProbeState(initial, owned);
        } catch (err) {
          aborted = true;
          if (formatErrorMessage(err) !== 'ENGINE_CHANGED') reportError(t.diagnostics.autoTuneRestoreFailed);
        }
      }
      // Interrupted runs are not evidence of blocking or a valid winner.
      if (aborted || autoTuneCancelRef.current) setIsAutoTuneModalOpen(false);
      else {
        // The results panel is hidden during the run. Publish once after
        // restoration, retaining first-round errors if nobody qualified.
        setElapsedSeconds(Math.round((performance.now() - startedAt) / 1000));
        setShowScreening(results.length === 0);
        setScreenResults(screened);
        setProbeResults(results);
      }
      setIsAutoTuning(false);
      setCancelling(false);
      setAutoTuneProgress(null);
      autoTuneRunningRef.current = false;
      setProbeCycleRunning(false);
      void readNetwork().catch(() => {});
    }
  }, [t, reportError, goal]);

  const handleCancelAutoTune = useCallback(() => {
    autoTuneCancelRef.current = true;
    setCancelling(true);
  }, []);

  const sortedProbeResults = React.useMemo(() => [...(probeResults ?? [])].sort((a, b) => compareGoalResults(a, b, runGoal)), [probeResults, runGoal]);
  const candidate = sortedProbeResults.find(r => measured(r) && probeGoalScore(r, runGoal) > 0) ?? null;
  const autoTuneWinner = candidate && confirmsGoal(candidate, runGoal) ? candidate : null;
  const evidence = sortedProbeResults.length ? sortedProbeResults : screenResults;
  const offerClassifier = shouldOfferClassifier(evidence, candidate);
  const probeError = (error: string | null) => error
    ? profileCheckError(error, t) : t.diagnostics.autoTuneEngineFailed;
  const rerun = () => {
    setIsAutoTuneModalOpen(false);
    void handleAutoTune();
  };

  const autoTuneModal = (
    <>
      {/* Auto-Tune Results Modal (portal: see CustomProfileModal — glass
          ancestors would otherwise confine the fixed backdrop) */}
      {isAutoTuneModalOpen && (isAutoTuning || probeResults) &&
        createPortal(
          <div className="fixed inset-0 z-50 flex bg-overlay backdrop-blur-md p-4 overflow-y-auto no-scrollbar modal-backdrop-enter">
            <div role="dialog" aria-modal="true" aria-label={t.diagnostics.autoTuneModalTitle}
              className="m-auto min-w-0 w-full max-w-lg rounded-card border border-line bg-card p-5 shadow-2xl modal-panel-enter [overflow-wrap:anywhere]">
            <div className="flex items-center justify-between pb-3 border-b border-raise">
              <div className="flex items-center gap-2">
                <Sparkles className="h-5 w-5 text-accent" />
                <h3 className="text-sm font-semibold text-ink">{t.diagnostics.autoTuneModalTitle}</h3>
              </div>
              <button
                type="button"
                aria-label={isAutoTuning ? t.diagnostics.autoTuneCancel : t.speedtest.closeBtn}
                disabled={cancelling}
                onClick={isAutoTuning ? handleCancelAutoTune : () => setIsAutoTuneModalOpen(false)}
                className="rounded-control p-1 text-ink4 hover:text-ink hover:bg-raise transition-colors cursor-pointer disabled:cursor-wait disabled:opacity-40"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <p className="mt-3 text-xs text-ink2">{t.diagnostics.autoTuneGoalLabel}: {runGoal === 'youtube'
              ? t.diagnostics.autoTuneGoalYoutube : runGoal === 'discord' ? t.diagnostics.autoTuneGoalDiscord : t.diagnostics.autoTuneGoalAll}</p>
            {tunnelRoute && <p className="mt-2 text-xs text-amber-400">{t.network.tunnel}</p>}

            {isAutoTuning ? (
              <div className="mt-4 space-y-3">
                <p className="text-xs text-ink3">{t.diagnostics.autoTuneDesc}</p>
                <div role="status" className="flex items-center gap-2 text-xs text-ink2">
                  <Loader2 className="h-4 w-4 shrink-0 animate-spin text-accent" />
                  <span>
                    {cancelling ? t.diagnostics.autoTuneCancelling : autoTuneProgress ? <>
                      {autoTuneProgress.phase === 'screen' ? t.diagnostics.autoTuneScreening : t.diagnostics.autoTuneFinal}{' '}
                      {autoTuneProgress.index}/{autoTuneProgress.total}: {autoTuneProgress.id}
                    </> : t.diagnostics.checking}
                  </span>
                </div>
                <label className="flex items-center gap-3 cursor-pointer has-[:disabled]:cursor-wait has-[:disabled]:opacity-50">
                  <input
                    type="checkbox"
                    checked={fastMode}
                    disabled={cancelling}
                    onChange={(e) => handleFastModeChange(e.target.checked)}
                    className="h-4 w-4 rounded accent-accent cursor-pointer"
                  />
                  <span className="text-xs text-ink4">{t.diagnostics.autoTuneFastMode}</span>
                </label>
                <button
                  type="button"
                  onClick={handleCancelAutoTune}
                  disabled={cancelling}
                  className="rounded-control border border-linestrong bg-raise px-4 py-1.5 text-xs font-semibold text-ink2 hover:bg-linestrong cursor-pointer disabled:cursor-wait disabled:opacity-50"
                >
                  {t.diagnostics.autoTuneCancel}
                </button>
              </div>
            ) : (
              <>
                <div className="mt-3 flex flex-wrap items-center gap-1.5 text-xs tabular-nums text-ink2">
                  {[
                    { screen: true, label: t.diagnostics.autoTuneScreening, count: screenResults?.length ?? 0 },
                    { screen: false, label: t.diagnostics.autoTuneFinal, count: sortedProbeResults.length },
                  ].map(({ screen, label, count }) => (
                    <button key={label} type="button" aria-pressed={showScreening === screen}
                      disabled={count === 0} onClick={() => setShowScreening(screen)}
                      className="rounded-control border border-line px-2 py-1.5 hover:bg-raise aria-pressed:border-accent aria-pressed:bg-raise aria-pressed:text-ink disabled:opacity-50">
                      {label}: {count}
                    </button>
                  ))}
                  <span className="ml-auto">{t.diagnostics.autoTuneTime}: {Math.floor(elapsedSeconds / 60)}:{String(elapsedSeconds % 60).padStart(2, '0')}</span>
                </div>
                <p className="mt-2 text-[11px] leading-relaxed text-ink4">{showScreening ? t.diagnostics.autoTuneScreenScope : t.diagnostics.autoTuneScope}</p>
                {!showScreening && candidate && !autoTuneWinner && (
                  <p role="status" className="mt-2 text-xs text-ink2">{t.diagnostics.autoTunePartial}</p>
                )}
                <label className="mt-3 flex items-center gap-3 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={fastMode}
                    onChange={(e) => handleFastModeChange(e.target.checked)}
                    className="h-4 w-4 rounded accent-accent cursor-pointer"
                  />
                  <span className="text-xs text-ink4">{t.diagnostics.autoTuneFastMode}</span>
                </label>

                {!showScreening && autoTuneWinner && onSelectAndStartStrategy && (
                  <button
                    type="button"
                    onClick={() => {
                      onSelectAndStartStrategy(autoTuneWinner.strategy_id);
                      setIsAutoTuneModalOpen(false);
                    }}
                    className="mt-3 flex max-w-full items-center gap-1 rounded-control bg-emerald-600/30 border border-emerald-500/50 px-3 py-1.5 text-xs font-semibold text-emerald-300 hover:bg-emerald-600/50 cursor-pointer transition-colors"
                  >
                    <Zap className="h-3 w-3" />
                    <span>
                      {t.diagnostics.autoTuneApplyBest}: {autoTuneWinner.strategy_name}
                    </span>
                  </button>
                )}

                {/* Classifier hint (§5): only behind the §5.2 gate —
                    at least one candidate was really started and
                    measured, and still nothing scored. When phase 2 was
                    skipped (total screen failure) the gate reads the
                    screened evidence instead of full results. */}
                {offerClassifier && (!showScreening || !sortedProbeResults.length) && (
                  <div className="mt-3 rounded-panel border border-raise bg-cardin/40 p-3">
                    <p className="text-xs text-ink2">{t.classifier.hintText.replace('{target}', classifierName)}</p>
                    {classifierBusy && (
                      <p className="mt-1.5 text-[11px] text-amber-300">{t.classifier.busyNote}</p>
                    )}
                    <button
                      type="button"
                      onClick={handleOfferClassifier}
                      className="mt-2 flex items-center gap-1 rounded-control bg-accent px-3 py-1.5 text-[11px] font-semibold text-white hover:opacity-90 cursor-pointer transition-opacity"
                    >
                      <HelpCircle className="h-3 w-3" />
                      <span>{t.classifier.hintBtn}</span>
                    </button>
                  </div>
                )}

                <div key={showScreening ? 'screen' : 'final'} className="mt-3 space-y-2 max-h-72 overflow-y-auto pr-1">
                  {!candidate && !offerClassifier && (!showScreening || !sortedProbeResults.length) && (
                    <p className="text-xs text-ink3">{evidence?.length ? t.diagnostics.autoTuneUnmeasured : t.diagnostics.autoTuneEmpty}</p>
                  )}
                  {showScreening && screenResults?.map(res => (
                    <div key={res.strategy_id} className="rounded-panel border border-raise bg-cardin/40 p-3 text-xs">
                      <div className="font-semibold text-ink">{res.strategy_name}</div>
                      {measured(res) ? (
                        <div className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-ink4">
                          <span className="flex items-center gap-1">YouTube Web <ProbeStatusBadge status={res.youtube_status} /></span>
                          <span className="flex items-center gap-1">Discord Gateway <ProbeStatusBadge status={res.discord_status} /></span>
                          <span className="flex items-center gap-1">{t.dashboard.svcCdn} <ProbeStatusBadge status={res.discord_cdn_status} /></span>
                          <span className="w-full text-[10px] text-ink5">
                            {t.diagnostics.autoTuneRepeatLabel}: YouTube {res.youtube_evidence.success_count}/{res.youtube_evidence.attempt_count},
                            Gateway {res.discord_evidence.success_count}/{res.discord_evidence.attempt_count},
                            CDN {res.discord_cdn_evidence.success_count}/{res.discord_cdn_evidence.attempt_count}
                            {[res.youtube_evidence, res.discord_evidence, res.discord_cdn_evidence].some(item => item.unstable)
                              ? ` · ${t.diagnostics.autoTuneUnstable}` : ''}
                          </span>
                          <ProbeAttemptDetails
                            youtubeEvidence={res.youtube_evidence}
                            discordEvidence={res.discord_evidence}
                            discordCdnEvidence={res.discord_cdn_evidence}
                          />
                        </div>
                      ) : <p className="mt-1.5 text-[11px] text-rose-400">{probeError(res.error)}</p>}
                    </div>
                  ))}
                  {!showScreening && sortedProbeResults.map((res) => {
                    const isWinner = autoTuneWinner?.strategy_id === res.strategy_id;
                    return (
                      <div
                        key={res.strategy_id}
                        className={`rounded-panel border p-3 text-xs transition-all ${
                          isWinner
                            ? "border-emerald-500/60 bg-emerald-950/30"
                            : probeGoalScore(res, runGoal) > 0
                              ? "border-raise bg-cardin/40"
                              : "border-raise bg-cardin/40 opacity-70"
                        }`}
                      >
                        <div className="flex items-center justify-between mb-1.5">
                          <span className="font-semibold text-ink">
                            {res.strategy_name}
                            {isWinner && (
                              <span className="ml-2 rounded-full bg-emerald-500/20 border border-emerald-500/40 px-2 py-0.5 text-[10px] font-semibold text-emerald-300">
                                {t.diagnostics.autoTuneWinner}
                              </span>
                            )}
                          </span>
                          {measured(res) && res.average_ping_ms != null && (
                            <span className="ml-2 shrink-0 font-mono text-[11px] text-accent">
                              ~{res.average_ping_ms} ms
                            </span>
                          )}
                        </div>
                        {measured(res) ? <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
                          <span className="flex items-center gap-1 text-ink4">
                            YouTube Web <ProbeStatusBadge status={res.youtube_status} />
                          </span>
                          <span className="flex items-center gap-1 text-ink4">
                            Discord <ProbeStatusBadge status={res.discord_status} />
                          </span>
                          <span className="flex items-center gap-1 text-ink4">
                            {t.dashboard.svcCdn} <ProbeStatusBadge status={res.discord_cdn_status} />
                          </span>
                          <span className="w-full text-[10px] text-ink5">
                            {t.diagnostics.autoTuneRepeatLabel}: YouTube {res.youtube_evidence.success_count}/{res.youtube_evidence.attempt_count},
                            Gateway {res.discord_evidence.success_count}/{res.discord_evidence.attempt_count},
                            CDN {res.discord_cdn_evidence.success_count}/{res.discord_cdn_evidence.attempt_count}
                            {[res.youtube_evidence, res.discord_evidence, res.discord_cdn_evidence].some(item => item.unstable)
                              ? ` · ${t.diagnostics.autoTuneUnstable}` : ''}
                          </span>
                          {res.youtube_video && <VideoEvidence sample={res.youtube_video}/>}
                          <ProbeAttemptDetails
                            youtubeEvidence={res.youtube_evidence}
                            discordEvidence={res.discord_evidence}
                            discordCdnEvidence={res.discord_cdn_evidence}
                          />
                        </div> : (
                          <p className="mt-1.5 text-[11px] text-rose-400">
                            {probeError(res.error)}
                          </p>
                        )}
                        {probeGoalScore(res, runGoal) > 0 && measured(res) && onSelectAndStartStrategy && (
                          <button
                            type="button"
                            onClick={() => {
                              onSelectAndStartStrategy(res.strategy_id);
                              setIsAutoTuneModalOpen(false);
                            }}
                            className="mt-2.5 flex items-center gap-1 rounded-control bg-emerald-600/30 border border-emerald-500/50 px-2.5 py-1 text-[11px] font-semibold text-emerald-300 hover:bg-emerald-600/50 cursor-pointer transition-colors"
                          >
                            <Zap className="h-3 w-3" />
                            <span>{t.diagnostics.autoTuneApply}</span>
                          </button>
                        )}
                      </div>
                    );
                  })}
                </div>

                <div className="mt-4 flex flex-wrap justify-end gap-2">
                  <button type="button" onClick={rerun} className="t-btn t-btn-ghost">
                    <RotateCw size={14} />{t.classifier.sniRerunBtn}
                  </button>
                  <button
                    type="button"
                    onClick={() => setIsAutoTuneModalOpen(false)}
                    className="rounded-control border border-linestrong bg-raise px-4 py-1.5 text-xs font-semibold text-ink2 hover:bg-linestrong cursor-pointer"
                  >
                    {t.speedtest.closeBtn}
                  </button>
                </div>
              </>
            )}
          </div>
          </div>,
          document.body
        )}

      {/* Block Classifier Modal (from the §5 hint) */}
      <ClassifierModal
        open={isClassifierOpen}
        request={classifierReq}
        onClose={() => setIsClassifierOpen(false)}
        onOpenStrategies={() => onNavigateTab?.("presets")}
        onRerunAutoTune={rerun}
      />
    </>
  );

  return { isAutoTuning, startAutoTune: handleAutoTune, autoTuneModal };
}
