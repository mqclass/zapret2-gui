import { invoke } from '@tauri-apps/api/core';
import type { RobloxReport } from '../types';
import type { Translations } from '../i18n/types';
import { comparisonBusy } from './profileComparison';
import { isComparisonOpen, setProbeCycleRunning } from './watchdog';

export const robloxChecks = ['site', 'client', 'cdn'] as const;

export async function checkRoblox(): Promise<RobloxReport> {
  if (comparisonBusy() || isComparisonOpen()) throw Error('PROBE_BUSY');
  setProbeCycleRunning(true);
  try { return await invoke<RobloxReport>('check_roblox'); }
  finally { setProbeCycleRunning(false); }
}

// Use only fixed service names, enum labels and numeric measurements. Never
// spread an IPC object, server message, URL, account or response body into text.
export function robloxReportText(report: RobloxReport, t: Translations): string {
  const text = t.roblox;
  return [
    `Roblox · ${t.header.version} · HTTPS`, text.scope,
    ...robloxChecks.map(id => {
      const endpoint = report.endpoints.find(endpoint => endpoint.id === id);
      return `${text.endpoints[id]}: ${endpoint?.attempts.map(attempt => {
        const label = Object.prototype.hasOwnProperty.call(text.statuses, attempt.status) ? text.statuses[attempt.status] : text.notChecked;
        const code = Number.isInteger(attempt.http_status) && attempt.http_status! >= 100 && attempt.http_status! <= 599 ? ` · HTTP ${attempt.http_status}` : '';
        const ms = Number.isSafeInteger(attempt.elapsed_ms) && attempt.elapsed_ms >= 0 ? ` · ${attempt.elapsed_ms} ${t.diagnostics.ms}` : '';
        return `${label}${code}${ms}`;
      }).join(' / ') || text.notChecked}`;
    }),
    ...(report.stopped_on_rate_limit ? [text.rateLimit] : []), text.unmeasured, text.route, text.safe,
  ].join('\n');
}
