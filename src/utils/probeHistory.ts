import type { DiagnosticsReport } from '../types';

export const targets = ['youtube', 'discord', 'discord_voice', 'telegram', 'twitter', 'cloudflare'] as const;
export type Target = typeof targets[number];
export const defaultTargets: Target[] = targets.slice(0, 4);
export type ProbeHistory = Partial<Record<Target, (number | null)[]>>;
export interface ProbeSnapshot {
  diagnostics: DiagnosticsReport;
  history: ProbeHistory;
}

// IPC events and command results may describe the same second. Replace that
// sample, and break the line after a pause in the visible 30 s polling loop.
export function acceptReport(previous: ProbeSnapshot, diagnostics: DiagnosticsReport): ProbeSnapshot {
  const elapsed = diagnostics.timestamp - previous.diagnostics.timestamp;
  if (elapsed < 0 || diagnostics === previous.diagnostics) return previous;
  // An expert layout may only show Telegram. Only a wholly empty startup
  // snapshot should be ignored when it arrives after a real measurement.
  if (!targets.some(id => diagnostics[id] && diagnostics[id]?.status !== 'checking')) return previous;
  const history = { ...previous.history };
  for (const id of targets) {
    const metric = diagnostics[id];
    if (!metric || metric.status === 'checking') continue;
    const series = history[id] ?? [];
    const last = previous.diagnostics[id];
    const gap = last && last.status !== 'checking' ? metric.last_checked_epoch - last.last_checked_epoch : null;
    if (gap === 0 && last?.latency_ms === metric.latency_ms) continue;
    const replace = gap === 0;
    const next = replace ? series.slice(0, -1) : series.slice();
    if ((gap == null || gap > 60) && next.length) next.push(null);
    next.push(metric.latency_ms);
    history[id] = next.slice(-40);
  }
  return { diagnostics, history };
}
