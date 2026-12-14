import React, { useId, useState } from 'react';
import { ChevronDown, RefreshCw } from 'lucide-react';
import { useI18n } from '../i18n';
import type { DiagnosticsReport, ProbeMetric } from '../types';
import { defaultTargets, type ProbeHistory, type Target } from '../utils/probeHistory';
import { serviceNames } from './ExpertLayout';
import { AnimatedNumber } from './AnimatedNumber';
import { ServiceIcon } from './ServiceIcon';
import { Sparkline } from './Sparkline';
import { ServiceFeedback } from './ServiceFeedback';
import './serviceCards.css';

const empty: (number | null)[] = [];

interface ServiceCardsProps {
  diagnostics: DiagnosticsReport;
  history?: ProbeHistory;
  shown?: readonly Target[];
  onRefresh?: () => void;
  refreshing?: boolean;
  detailed?: boolean;
}

export const ServiceCards = React.memo(function ServiceCards({ diagnostics, history, shown = defaultTargets, onRefresh, refreshing, detailed }: ServiceCardsProps) {
  const { t } = useI18n();
  const detailId = useId();
  const [expanded, setExpanded] = useState<Target | null>(null);
  const names = detailed ? {
    youtube: t.diagnostics.youtubeTitle, discord: t.diagnostics.discordTitle,
    discord_voice: t.diagnostics.discordVoiceTitle, telegram: t.diagnostics.telegramTitle,
    twitter: t.diagnostics.twitterTitle, cloudflare: t.diagnostics.cloudflareTitle,
  } : serviceNames(t);
  const descriptions: Record<Target, string> = {
    youtube: t.diagnostics.youtubeSubtitle, discord: t.diagnostics.discordSubtitle,
    discord_voice: t.diagnostics.discordVoiceSubtitle, telegram: t.diagnostics.telegramSubtitle,
    twitter: t.diagnostics.twitterSubtitle, cloudflare: t.diagnostics.cloudflareSubtitle,
  };
  const active = expanded && shown.includes(expanded) ? expanded : null;
  const metric = active ? diagnostics[active] : undefined;
  const available = shown.filter(id => diagnostics[id]?.status === 'operational').length;
  const checking = shown.some(id => !diagnostics[id] || diagnostics[id]?.status === 'checking');
  const words = { operational: t.dashboard.svcWorks, degraded: t.dashboard.svcSlow, blocked: t.dashboard.svcDown, checking: t.dashboard.svcChecking };
  // A captive portal or an unexpected response body can fail a probe even with HTTP 200.
  const verdict = (probe?: ProbeMetric) => probe?.status === 'blocked' && probe.http_status != null
    ? t.dashboard.svcUnexpected : words[probe?.status ?? 'checking'];
  const ms = (value: number) => `${value} ${t.diagnostics.ms}`;
  return <section className="service-panel" aria-label={t.dashboard.servicesTitle}>
    {onRefresh && <div className="service-header">
      <h2 className="t-section-title">{t.dashboard.servicesTitle}<span>{checking ? '—' : available}/{shown.length}</span></h2>
      <button type="button" disabled={refreshing} onClick={onRefresh}>
        <RefreshCw size={13} className={refreshing ? 'animate-spin' : ''}/>{t.dashboard.checkBtn}
      </button>
    </div>}
    <div className="service-grid" data-count={shown.length} data-detailed={detailed} aria-busy={checking || refreshing}>
      {shown.map(id => {
        const probe = diagnostics[id];
        const state = probe?.status ?? 'checking';
        const value = probe?.latency_ms;
        return <button key={id} type="button" data-status={state} className="service-card" title={descriptions[id]}
          aria-controls={active === id ? detailId : undefined} aria-expanded={active === id}
          onClick={() => setExpanded(active === id ? null : id)}>
          <span className="service-name">
            <ServiceIcon id={id} size={17}/><span>{names[id]}</span>
            <ChevronDown size={13} aria-hidden/>
          </span>
          {detailed ? <>
            <span className="mt-1 text-[11px] text-ink3">{descriptions[id]}</span>
            <span className="mt-2 flex flex-wrap gap-x-4 border-t border-line pt-2 text-[11px] text-ink3">
              <span>{t.diagnostics.latency} · {value == null ? '—' : ms(value)}</span>
              <span>DNS · {probe?.dns_ms == null ? '—' : ms(probe.dns_ms)}</span>
              <span>HTTP · {probe?.http_status ?? '—'}</span>
            </span>
            {probe?.ip_address && <span className="mt-1 break-all font-mono text-[10px] text-ink4">{probe.ip_address}</span>}
            <span className="mt-1 truncate text-[11px] text-ink3" title={probe?.message}>{probe?.message}</span>
          </> : <span className="service-value font-mono">
            {value == null ? '—' : <><AnimatedNumber value={value}/><small>{t.diagnostics.ms}</small></>}
          </span>}
          <span className="service-status">{verdict(probe)}</span>
          {history && <Sparkline values={history[id] ?? empty}/>}
        </button>;
      })}
    </div>
    {active && <div id={detailId} className="service-detail t-card mt-2 select-text px-4 py-3 text-xs text-ink3">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
        <strong className="text-ink">{names[active]}</strong>
        <span>{descriptions[active]}</span>
        {metric && metric.status !== 'checking' && <>
          {metric.dns_ms != null && <span>DNS · {ms(metric.dns_ms)}</span>}
          {metric.tcp_ms != null && <span>TCP · {ms(metric.tcp_ms)}</span>}
          {metric.http_status != null && <span>HTTP · {metric.http_status}</span>}
          {metric.ip_address && <span className="break-all">{metric.ip_address}</span>}
          {metric.last_checked_epoch > 0 && <time className="ml-auto font-mono text-[10px]">{new Date(metric.last_checked_epoch * 1000).toTimeString().slice(0, 8)}</time>}
        </>}
      </div>
      <p className="mt-1.5 break-words">{metric?.message || verdict(metric)}</p>
      <p className="mt-2 leading-relaxed text-ink2">{t.feedback[active]}</p>
      {metric && metric.status !== 'checking' && metric.last_checked_epoch > 0 &&
        <ServiceFeedback key={active} service={names[active]} scope={active === 'cloudflare' ? '' : descriptions[active]}
          metric={metric} stateLabel={verdict(metric)} refreshing={refreshing}/>}
    </div>}
  </section>;
});
