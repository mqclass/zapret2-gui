import React, { useContext, useState } from 'react';
import { Check, Copy } from 'lucide-react';
import { useI18n } from '../i18n';
import type { EngineViewStatus, ProbeMetric } from '../types';
import { AUTO_TUNE_CANDIDATES } from './AutoTuneModal';

export const FeedbackEngine = React.createContext<EngineViewStatus | null>(null);
const publicPresets = new Set([...AUTO_TUNE_CANDIDATES, 'flowseal-simple-fake', 'antidpi', 'sites-light']);
const outcomes = ['unchecked', 'passed', 'partial', 'failed'] as const;

interface FeedbackProps {
  service: string;
  scope: string;
  metric: ProbeMetric;
  stateLabel: string;
  refreshing?: boolean;
}

export function ServiceFeedback(props: FeedbackProps) {
  const engine = useContext(FeedbackEngine);
  if (!engine || engine.state === 'starting' || engine.state === 'stopping') return null;
  // A manual observation belongs to one run, even if the same preset starts again.
  const run = JSON.stringify([engine.state, engine.pid, engine.active_strategy, engine.active_custom_args]);
  return <FeedbackDraft key={run} {...props} engine={engine}/>;
}

function FeedbackDraft({ service, scope, metric, stateLabel, engine, refreshing }: FeedbackProps & { engine: EngineViewStatus }) {
  const { t, language } = useI18n();
  const text = t.feedback;
  const [outcome, setOutcome] = useState<typeof outcomes[number]>('unchecked');
  const [restarted, setRestarted] = useState(false);
  const [result, setResult] = useState<{ draft: string; copied: boolean }>();

  // Only include known built-in IDs and numeric readings. Probe messages, IPs,
  // user-defined profile names and launch arguments stay out of the clipboard.
  const id = engine.active_strategy;
  const preset = engine.active_custom_args || (id && !publicPresets.has(id)) ? t.strategies.goalCustom : id;
  const context = engine.state === 'running' ? [t.dashboard.active, preset].filter(Boolean).join(' · ')
    : engine.state === 'error' ? t.status.error : t.dashboard.stopped;
  const readings = [stateLabel];
  if (Number.isFinite(metric.latency_ms)) readings.push(`${metric.latency_ms} ${t.diagnostics.ms}`);
  if (Number.isFinite(metric.http_status)) readings.push(`HTTP ${metric.http_status}`);
  const draft = [
    ['zapret2-gui', t.header.version, __BUILD_COMMIT__].filter(Boolean).join(' '),
    context,
    [service, scope].filter(Boolean).join(' · '),
    `${new Date(metric.last_checked_epoch * 1000).toLocaleString(language)} · ${readings.join(' · ')}`,
    [text.outcome, restarted && text.restarted, text[outcome]].filter(Boolean).join(' · '),
  ].join('\n');
  const copied = result?.draft === draft && result.copied;
  async function copy() {
    try {
      await navigator.clipboard.writeText(draft);
      setResult({ draft, copied: true });
    } catch {
      setResult({ draft, copied: false });
    }
  }

  return <details className="mt-2 border-t border-line pt-2">
    <summary className="w-fit cursor-pointer font-medium text-sun2">{text.title}</summary>
    <div className="mt-3 flex flex-wrap items-center gap-x-5 gap-y-2 text-ink2">
      <label className="flex flex-wrap items-center gap-2">{text.outcome}
        <select className="rounded-control border border-line bg-raise px-2 py-1.5 text-ink" value={outcome}
          onChange={event => setOutcome(outcomes[event.currentTarget.selectedIndex])}>
          {outcomes.map(value => <option key={value} value={value}>{text[value]}</option>)}
        </select>
      </label>
      <label className="flex cursor-pointer items-center gap-2">
        <input type="checkbox" checked={restarted} onChange={event => setRestarted(event.target.checked)}/>{text.restarted}
      </label>
    </div>
    <pre className="t-card-in my-2 select-text whitespace-pre-wrap break-words p-3 font-mono text-[11px] leading-relaxed text-ink2">{draft}</pre>
    <div className="flex flex-wrap items-center gap-3">
      <button type="button" disabled={refreshing} className="t-btn t-btn-ghost" onClick={copy}>
        {copied ? <Check aria-hidden size={14}/> : <Copy aria-hidden size={14}/>}
        <span aria-live="polite">{copied ? t.diagTab.copied : text.copy}</span>
      </button>
      <p className="min-w-[160px] flex-1 leading-relaxed" role="status">
        {result?.draft === draft && !result.copied ? text.manual : text.privacy}
      </p>
    </div>
  </details>;
}
