import { useEffect, useId, useRef, useState } from 'react';
import { Gamepad2, Loader2 } from 'lucide-react';
import { useI18n } from '../i18n';
import type { RobloxReport } from '../types';
import { checkRoblox, robloxChecks, robloxReportText } from '../utils/roblox';
import { ReportCopy } from './ReportCopy';

export function RobloxDiagnostics() {
  const { t } = useI18n();
  const text = t.roblox;
  const title = useId();
  const mounted = useRef(true);
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [report, setReport] = useState<RobloxReport | null>(null);
  const [error, setError] = useState<'' | 'busy' | 'cooldown' | 'changed' | 'failed'>('');
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);

  const run = async () => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError('');
    setReport(null);
    try {
      const result = await checkRoblox();
      if (mounted.current) setReport(result);
    } catch (error) {
      const code = error instanceof Error ? error.message : String(error);
      if (mounted.current) setError(code === 'PROBE_BUSY' ? 'busy' : code === 'ROBLOX_COOLDOWN' ? 'cooldown'
        : code === 'ROBLOX_CONTEXT_CHANGED' ? 'changed' : 'failed');
    } finally {
      pending.current = false;
      if (mounted.current) setBusy(false);
    }
  };

  return <section aria-labelledby={title} className="rounded-panel border border-line bg-card p-4">
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div className="flex min-w-0 items-start gap-2">
        <Gamepad2 aria-hidden size={17} className="mt-0.5 shrink-0 text-accent"/>
        <div><h3 id={title} className="text-xs font-semibold text-ink">{text.title}</h3>
          <p className="mt-1 text-[11px] leading-relaxed text-ink3">{text.scope}</p></div>
      </div>
      <button type="button" onClick={run} disabled={busy} className="flex items-center gap-2 rounded-control border border-accent-line bg-accent-wash px-3 py-2 text-xs font-semibold text-accent-soft disabled:opacity-50">
        {busy && <Loader2 aria-hidden size={13} className="animate-spin"/>}{busy ? text.running : text.check}
      </button>
    </div>
    <p className="mt-2 text-[11px] leading-relaxed text-ink3">{text.safe}</p>
    <p className="mt-2 text-[11px] leading-relaxed text-amber-300">{text.unmeasured}</p>
    {busy && <p role="status" className="mt-2 text-[11px] text-ink3">{text.wait}</p>}
    {error && <p role="alert" className="mt-2 text-xs text-amber-300">{text.errors[error]}</p>}
    {report && <div className="mt-3 space-y-2" aria-live="polite">
      <p className="text-[10px] text-ink4">{text.snapshot}{report.checked_at > 0 ? ` · ${new Date(report.checked_at * 1000).toLocaleTimeString()}` : ''}</p>
      {robloxChecks.map(id => {
        const endpoint = report.endpoints.find(endpoint => endpoint.id === id);
        return <div key={id} className="rounded-control border border-line bg-cardin p-2.5 text-[11px]">
          <h4 className="font-semibold text-ink2">{text.endpoints[id]}</h4>
          <p className="mt-1 text-ink4">{text.hints[id]}</p>
          {endpoint?.attempts.length ? <ol className="mt-1.5 space-y-1">{endpoint.attempts.map((attempt, index) => <li key={index} className={attempt.status === 'received' ? 'text-emerald-400' : 'text-amber-300'}>
            {index + 1}. {text.statuses[attempt.status]}{attempt.http_status != null ? ` · HTTP ${attempt.http_status}` : ''} · {attempt.elapsed_ms} {t.diagnostics.ms}
          </li>)}</ol> : <p className="mt-1.5 text-ink3">{text.notChecked}</p>}
        </div>;
      })}
      {report.stopped_on_rate_limit && <p className="text-[11px] text-amber-300">{text.rateLimit}</p>}
      <p className="text-[11px] leading-relaxed text-ink3">{text.route}</p>
      <ReportCopy report={robloxReportText(report, t)} privacy={text.privacy}/>
    </div>}
  </section>;
}
