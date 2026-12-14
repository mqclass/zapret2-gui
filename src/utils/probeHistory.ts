import type { DiagnosticsReport } from '../types';

export const targets = ['youtube', 'discord', 'discord_voice', 'telegram', 'twitter', 'cloudflare'] as const;
export type Target = typeof targets[number];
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
  // Startup can deliver the service's empty snapshot after a live result.
  if (diagnostics.youtube.status === 'checking' && previous.diagnostics.youtube.status !== 'checking') return previous;
  const history = { ...previous.history };
  for (const id of targets) {
    const metric = diagnostics[id];
    if (!metric || metric.status === 'checking') continue;
    const series = history[id] ?? [];
    const last = previous.diagnostics[id];
    const replace = elapsed === 0 && last && last.status !== 'checking';
    const next = replace ? series.slice(0, -1) : series.slice();
    if (elapsed > 60 && next.length) next.push(null);
    next.push(metric.latency_ms);
    history[id] = next.slice(-40);
  }
  return { diagnostics, history };
}
