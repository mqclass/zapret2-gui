import { invoke } from '@tauri-apps/api/core';
import type { EngineSnapshot, ProbeEvidence, StrategyProbeResult } from '../types';
import type { Translations } from '../i18n/types';
import { readNetwork } from './network';
import {
  afterProbe, isAutoTuneModalOpen, isClassifierModalOpen, isProbeCycleRunning, liveStatus,
  ownsEngine, restoreProbeState, runningPreset, sameRun, setProbeCycleRunning,
} from './watchdog';

export type Check = 'web' | 'video' | 'gateway' | 'cdn';
export type Outcome = 'pass' | 'fail' | 'unknown';
export interface ComparisonRow {
  id: string;
  samples: StrategyProbeResult[];
}
export interface ComparisonReport {
  rows: ComparisonRow[];
  initialId: string | null;
  restored: EngineSnapshot;
  networkId: string | null;
  tunnelRoute: boolean;
  elapsedMs: number;
}

export type ComparisonProgress =
  | { phase: 'measuring'; id: string; round: number; index: number; total: number }
  | { phase: 'restoring' };

export function sampleOutcome(sample: StrategyProbeResult, check: Check): Outcome {
  if (!sample.engine_running || sample.error != null) return 'unknown';
  if (check === 'video') {
    const status = sample.youtube_video?.status;
    if (status === 'received') return 'pass';
    if (status && ['slow', 'interrupted', 'unreachable', 'connect_timeout', 'connect_failed', 'response_timeout', 'read_timeout', 'truncated', 'recovered'].includes(status)) return 'fail';
    return 'unknown';
  }
  const evaluate = (status: string, data: ProbeEvidence): Outcome => {
    if (data.attempt_count < 2 || status === 'checking') return 'unknown';
    return status === 'operational' && !data.unstable && data.success_count === data.attempt_count ? 'pass' : 'fail';
  };
  if (check === 'web') return evaluate(sample.youtube_status, sample.youtube_evidence);
  if (check === 'gateway') return evaluate(sample.discord_status, sample.discord_evidence);
  return evaluate(sample.discord_cdn_status, sample.discord_cdn_evidence);
}

export function outcome(row: ComparisonRow, check: Check): Outcome {
  const results = row.samples.map(sample => sampleOutcome(sample, check));
  if (results.includes('fail')) return 'fail';
  return results.length === 2 && results.every(value => value === 'pass') ? 'pass' : 'unknown';
}

function videoDescription(sample: StrategyProbeResult | undefined, t: Translations) {
  if (!sample?.engine_running || sample.error != null) return;
  const status = sample.youtube_video?.status;
  const labels = t.speedtest.videoStatus;
  if (!status || !Object.prototype.hasOwnProperty.call(labels, status)) return;
  const first = sample.youtube_video?.first_failure;
  return first && Object.prototype.hasOwnProperty.call(labels, first)
    ? `${t.speedtest.firstAttempt} ${labels[first]} ${t.speedtest.retry} ${labels[status]}` : labels[status];
}

// A bad link and an interrupted transfer can occur on different rounds.
// Keep both explanations next to their own results; share identical ones.
export function videoNotes(row: ComparisonRow, t: Translations) {
  const notes = [0, 1].map(index => {
    const sample = row.samples[index];
    if (sample && sampleOutcome(sample, 'video') !== 'pass') return videoDescription(sample, t);
  });
  return notes[0] === notes[1] ? [undefined, notes[1]] : notes;
}

export function qualifies(row: ComparisonRow, required: Check[]) {
  return required.length > 0 && required.every(check => outcome(row, check) === 'pass');
}

export function checkNames(t: Translations): Record<Check, string> {
  return { web: 'YouTube Web', video: t.diagnostics.comparison.video, gateway: 'Discord Gateway', cdn: 'Discord CDN' };
}

export function comparisonSummary(report: ComparisonReport, required: Check[], t: Translations): string {
  const text = t.diagnostics.comparison;
  if (!report.networkId) return text.unverified;
  const matches = report.rows.flatMap((row, i) => qualifies(row, required) ? [`#${i + 1}`] : []);
  if (!matches.length) return text.noMatch;
  const current = report.rows.find(row => row.id === report.initialId);
  return current && qualifies(current, required) ? text.keep : `${text.matches} ${matches.join(', ')}.`;
}

// Build from fixed labels, numeric readings and known presets only. The raw
// probe may include personal names, URLs, hosts and service error messages.
export function comparisonText(report: ComparisonReport, required: Check[], t: Translations,
  publicPresets: ReadonlySet<string>, commit: string): string {
  const text = t.diagnostics.comparison;
  const names = checkNames(t);
  const lines = [
    ['zapret2-gui', t.header.version, commit].filter(Boolean).join(' '),
    `${text.title} · ${t.diagnostics.autoTuneTime}: ${report.elapsedMs} ${t.diagnostics.ms}`,
    `${text.restored} ${comparisonSummary(report, required, t)}`,
  ];
  if (report.tunnelRoute) lines.push(t.network.tunnel);
  report.rows.forEach((row, i) => {
    const preset = publicPresets.has(row.id) ? row.id : t.strategies.goalCustom;
    lines.push('', `#${i + 1} ${preset}${row.id === report.initialId ? ` · ${text.current}` : ''}`);
    for (const key of required) {
      const rounds = [0, 1].map(index => {
        const sample = row.samples[index];
        if (!sample) return text.skipped;
        const result = text[sampleOutcome(sample, key)];
        if (!sample.engine_running || sample.error != null) return result;
        if (key === 'video') {
          const description = videoDescription(sample, t);
          return description ? `${result} (${description})` : result;
        }
        const data = key === 'web' ? sample.youtube_evidence : key === 'gateway' ? sample.discord_evidence : sample.discord_cdn_evidence;
        return data.attempt_count > 0 && Number.isInteger(data.attempt_count) && Number.isInteger(data.success_count)
          ? `${result} (${data.success_count}/${data.attempt_count}${data.unstable ? `, ${t.diagnostics.autoTuneUnstable}` : ''})` : result;
      });
      lines.push(`${names[key]}: 1. ${rounds[0]} · 2. ${rounds[1]}`);
    }
  });
  return lines.join('\n');
}

export function comparisonBusy() {
  return isProbeCycleRunning() || isClassifierModalOpen() || isAutoTuneModalOpen();
}

// A small, explicit set of profiles. The current process goes first and is
// measured in place. Never launch a profile on the strength of a stale UI.
export async function compareProfiles(initial: EngineSnapshot, selected: string[], checkVideo: boolean,
  signal: AbortSignal, progress: (event: ComparisonProgress) => void): Promise<ComparisonReport | null> {
  if (comparisonBusy()) throw new Error('PROBE_BUSY');
  if (initial.active_custom_args || (!runningPreset(initial) && initial.state !== 'stopped')) throw new Error('ENGINE_CHANGED');
  const initialId = runningPreset(initial) ? initial.active_strategy : null;
  const ids = [...new Set(initialId ? [initialId, ...selected] : selected)];
  if (ids.length < 2 || ids.length > 4) throw new Error('INVALID_SELECTION');
  const started = performance.now();
  setProbeCycleRunning(true);
  const rows: ComparisonRow[] = [];
  let owned = initial;
  let launched = false;
  let restored = initial;
  try {
    const { id: networkId, tunnel_route } = await readNetwork();
    try {
      for (const id of ids) {
        const row: ComparisonRow = { id, samples: [] };
        rows.push(row);
        for (let round = 0; round < 2; round++) {
          if (signal.aborted) return null;
          const current = await liveStatus();
          if (signal.aborted) return null;
          if (!(launched ? ownsEngine(current, owned) : sameRun(current, owned))) throw new Error('ENGINE_CHANGED');
          const reuseRunning = round === 1 || id === initialId;
          progress({ phase: 'measuring', id, round: round + 1, index: rows.length, total: ids.length });
          if (!reuseRunning) launched = true;
          const sample = await invoke<StrategyProbeResult>('probe_strategy', {
            strategyId: id, expected: current, reuseRunning, networkId, checkVideo, comparison: true,
          });
          if (!sample || sample.strategy_id !== id) throw new Error('ENGINE_CHANGED');
          owned = afterProbe(current, sample);
          if (sample.error && /^(ENGINE_CHANGED|APP_EXITING|NETWORK_|SVC_UNREACHABLE|ADMIN_REQUIRED|PROBE_RATE_LIMITED)/.test(sample.error)) {
            throw new Error(sample.error);
          }
          row.samples.push(sample);
          if (sample.error || !sample.engine_running || !sample.engine_pid) {
            // Never replace a live baseline that we couldn't measure or restore.
            if (id === initialId) throw new Error(sample.error || 'ENGINE_CHANGED');
            break;
          }
        }
      }
    } finally {
      if (launched) {
        try { progress({ phase: 'restoring' }); }
        finally { restored = await restoreProbeState(initial, owned); }
      }
    }
    if (signal.aborted) return null;
    const final = await readNetwork();
    if (final.id !== networkId || final.tunnel_route !== tunnel_route) throw new Error('NETWORK_CHANGED');
    return signal.aborted ? null : { rows, initialId, restored, networkId, tunnelRoute: tunnel_route === true, elapsedMs: Math.round(performance.now() - started) };
  } finally {
    setProbeCycleRunning(false);
  }
}

export async function verifyComparison(report: ComparisonReport) {
  if (comparisonBusy()) throw new Error('PROBE_BUSY');
  if (!report.networkId || (await readNetwork()).id !== report.networkId) throw new Error('NETWORK_CHANGED');
  if (!sameRun(await liveStatus(), report.restored) || comparisonBusy()) throw new Error('ENGINE_CHANGED');
}

// Guarded starts keep the revision. A manual action, even a second start of
// the same profile, takes precedence over the pending comparison request.
export async function confirmProfileStart(id: string | null, expected?: EngineSnapshot, custom = false) {
  const current = await liveStatus(true).catch(() => { throw new Error('APPLY_UNCONFIRMED'); });
  if (expected && current.engine_revision !== expected.engine_revision) throw new Error('ENGINE_CHANGED');
  const matches = custom
    ? current.state === 'running' && current.active_custom_args && (current.pid ?? 0) > 0
    : runningPreset(current) && (!id || current.active_strategy === id);
  if (!matches) throw new Error('APPLY_UNCONFIRMED');
  return current;
}
