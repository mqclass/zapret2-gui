import React, { useState } from 'react';
import {
  Activity, ArrowUpRight, ChevronDown, Cloud, Cpu, FlaskConical, Globe2, Layers,
  MessageCircle, Mic, Radio, RefreshCw, Send, Terminal, Tv, Waypoints, X,
} from 'lucide-react';
import { useI18n } from '../../i18n';
import type { DiagnosticsReport, LogEntry, LuaStrategy, SplitTunnelMode, SupervisorStatus } from '../../types';
import { LayoutEditor, readLayout, serviceNames, targets, type Section, type Target, type Layout } from '../ExpertLayout';
import { HeroOrb } from '../HeroOrb';
import { ExpertJump } from '../ExpertNav';
import { Sparkline } from '../Sparkline';
import type { NavTab } from '../Sidebar';
import { TransportsSection } from '../TransportsSection';
import { TelegramView } from './TelegramView';
import { formatLogTime } from '../LogViewer';
import './expert.css';

interface ExpertProps {
  status: SupervisorStatus;
  headline: string;
  strategy: LuaStrategy | undefined;
  strategyName: string;
  uptime: string;
  mode: SplitTunnelMode;
  watchdog: boolean;
  interval: number;
  logs: LogEntry[];
  onToggle: () => void;
  onNavigate: (tab: NavTab) => void;
  diagnostics: DiagnosticsReport;
  history: Record<string, (number | null)[]>;
  onRefresh: () => void;
  refreshing: boolean;
}

const icons = { youtube: Tv, discord: MessageCircle, discord_voice: Mic, telegram: Send, twitter: X, cloudflare: Cloud };
const colors = { operational: 'text-emerald-300', degraded: 'text-amber-300', blocked: 'text-rose-300', checking: 'text-ink3' };

function Services({ diagnostics, history, onRefresh, refreshing, layout }:
  Pick<ExpertProps, 'diagnostics' | 'history' | 'onRefresh' | 'refreshing'> & { layout: Layout }) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState<Target | null>(null);
  const names = serviceNames(t);
  const shown = targets.filter(id => layout.services.includes(id));
  const active = expanded && shown.includes(expanded) ? expanded : null;
  const metric = active ? diagnostics[active] : null;
  const available = shown.filter(id => ['operational', 'degraded'].includes(diagnostics[id]?.status ?? '')).length;
  const words = { operational: t.dashboard.svcWorks, degraded: t.dashboard.svcSlow, blocked: t.dashboard.svcDown, checking: t.dashboard.svcChecking };
  const ms = (value?: number | null) => value == null ? '—' : `${value} ms`;
  return <section>
    <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
      <h2 className="t-section-title">{t.dashboard.servicesTitle}<span className="text-sun2 tracking-normal">{available}/{shown.length}</span></h2>
      <button className="expert-link" type="button" disabled={refreshing} onClick={onRefresh}>
        <RefreshCw size={13} className={refreshing ? 'animate-spin' : ''}/>{t.dashboard.checkBtn}
      </button>
    </div>
    <div className="expert-services" data-count={shown.length}>
      {shown.map(id => {
        const Icon = icons[id];
        const probe = diagnostics[id];
        const state = probe?.status ?? 'checking';
        return <button key={id} type="button" className="expert-probe" aria-expanded={active === id}
          onClick={() => setExpanded(active === id ? null : id)}>
          <span className="flex min-w-0 items-center gap-2 text-xs text-ink2">
            <Icon size={14} className="shrink-0 text-ink3"/><span className="truncate">{names[id]}</span>
            <ChevronDown size={13} className={`ml-auto shrink-0 text-ink4 transition-transform ${active === id ? 'rotate-180' : ''}`}/>
          </span>
          <span className="expert-reading font-mono font-light leading-none">
            {probe?.latency_ms ?? '—'}{probe?.latency_ms != null && <span className="ml-1 text-[10px] text-ink4">ms</span>}
          </span>
          <span className={`flex items-center gap-1.5 text-[11px] ${colors[state]}`}>
            <span className="h-1.5 w-1.5 rounded-full bg-current"/>{probe ? words[state] : t.expert.noData}
          </span>
          {layout.charts && <Sparkline className="expert-chart" values={history[id] ?? []} width={180} height={24}/>}
        </button>;
      })}
    </div>
    {active && <div className="t-card mt-2 space-y-2 px-4 py-3 text-xs text-ink3">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
        <strong className="text-ink">{names[active]}</strong>
        {metric && metric.last_checked_epoch > 0 && <>
          <span>DNS · {ms(metric.dns_ms)}</span><span>TCP · {ms(metric.tcp_ms)}</span>
          <span>HTTP · {metric.http_status ?? '—'}</span>
          <span>{t.diagnostics.packetLoss} {metric.packet_loss_pct}%</span>
          <time className="ml-auto font-mono text-[10px]">{formatLogTime(metric.last_checked_epoch)}</time>
        </>}
      </div>
      <p className="select-text break-words">{metric?.message || (metric ? words[metric.status] : t.expert.noData)}</p>
    </div>}
  </section>;
}

function TransportPanel() {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  return <section>
    <button type="button" className="expert-link w-full py-1" aria-expanded={open} onClick={() => setOpen(!open)}>
      <FlaskConical size={14}/>{t.transports.title}<span className="mx-1 h-px flex-1 bg-line"/>
      <ChevronDown size={14} className={open ? 'rotate-180' : ''}/>
    </button>
    {open && <div className="mt-2"><TransportsSection/></div>}
  </section>;
}

export default function ExpertDashboard({ status, headline, strategy, strategyName, uptime, mode, watchdog,
  interval, logs, onToggle, onNavigate, diagnostics, history, onRefresh, refreshing }: ExpertProps) {
  const { t } = useI18n();
  const [layout, setLayout] = useState(readLayout);
  const { open: jump } = React.useContext(ExpertJump);
  const running = status.state === 'running';
  const busy = status.state === 'starting' || status.state === 'stopping';
  const action = busy ? t.dashboard.pleaseWait : running ? t.dashboard.stopBypass : t.dashboard.startBypass;
  const modeText = mode === 'game_mode' ? t.sidebar.modeGame : mode === 'strict' ? t.sidebar.modeStrict : t.sidebar.modeFull;
  const links = [
    ['presets', Layers, t.nav.presets], ['dns', Globe2, t.nav.dns], ['diagnostics', Activity, t.nav.diagnostics],
  ] as const;
  const blocks: Record<Section, React.ReactNode> = {
    services: <Services {...{ layout, diagnostics, history, onRefresh, refreshing }}/>,
    shortcuts: <nav aria-label={t.expert.shortcuts} className="expert-shortcuts">
      {links.map(([tab, Icon, label]) => <button key={tab} type="button" onClick={() => onNavigate(tab)}>
        <Icon size={16} className="shrink-0 text-sun2"/>{label}<ArrowUpRight size={14} className="ml-auto shrink-0 text-ink4"/>
      </button>)}
    </nav>,
    logs: <section className="expert-log">
      <button type="button" className="expert-link w-full" onClick={() => jump('diagnostics', 'expert-logs')}>
        <Terminal size={15} className="text-sun2"/><span className="t-section-title">{t.logs.title}</span>
        <span className="ml-auto font-mono text-[10px]">{logs.length}</span><ArrowUpRight size={14}/>
      </button>
      {!logs.length && <p className="mt-2 text-xs text-ink4">{t.logs.emptyTitle}</p>}
      <ul className="mt-1 select-text font-mono text-[10.5px] leading-5">
        {logs.slice(layout.compact ? -1 : -2).map((log, i) => <li key={log.id ?? i} className="flex gap-3">
          <time className="text-ink4">{formatLogTime(log.timestamp)}</time>
          <span className={`w-12 shrink-0 uppercase ${log.level === 'error' || log.level === 'stderr' ? 'text-rose-300' : log.level === 'warn' ? 'text-amber-300' : 'text-sun2'}`}>{log.level}</span>
          <span className="truncate text-ink2" title={log.message}>{log.message}</span>
        </li>)}
      </ul>
    </section>,
    telegram: <TelegramView variant="dashboard"/>,
    transports: <TransportPanel/>,
  };
  return <div className="expert-board" data-compact={layout.compact}>
    <header className="flex items-center justify-between gap-2">
      <h2 className="t-section-title"><Radio className="!text-sun2"/>{t.nav.expertView}</h2>
      <LayoutEditor layout={layout} onSave={setLayout}/>
    </header>
    <section className="expert-hero" data-running={running}>
      <div className="expert-scene">
        <svg className="expert-terrain" viewBox="0 0 800 160" aria-hidden preserveAspectRatio="none">
          {Array.from({ length: 19 }, (_, i) => (
            <path key={i} d={`M0 ${130+i*2} Q130 ${85+i*4} 270 ${128+i*2} T480 ${100+i*3} Q570 ${50+i*6} 650 ${96+i*4} T800 ${54+i*6}`}
              stroke="currentColor" strokeOpacity={0.32 - i * 0.014} strokeWidth="0.9" fill="none"/>
          ))}
        </svg>
        <div className="relative min-w-0">
          <h1 aria-live="polite">{status.state === 'error' ? t.status.error : headline}</h1>
          <button type="button" className="expert-strategy" title={t.dashboard.changeStrategy} onClick={() => onNavigate('presets')}>
            <Layers size={14} className="shrink-0 text-sun2"/><span className="truncate">{strategyName}</span><ArrowUpRight size={14} className="shrink-0 text-ink4"/>
          </button>
          <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1 font-mono text-[10px] text-ink3">
            <span>{t.status.uptime} · {running ? uptime : '—'}</span><span>PID · {running ? status.pid ?? '—' : '—'}</span>
          </div>
        </div>
        <div className="expert-power">
          <HeroOrb compact hideLabel state={running ? 'connected' : busy ? 'connecting' : 'idle'} onToggle={onToggle} disabled={busy} label={action}/>
          <span className="mt-3 text-center text-[11px] text-ink2">{action}</span>
        </div>
      </div>
      <div className="expert-stats">
        <div><Cpu/><span>{t.expert.engine}</span><strong>{strategy?.engine ?? '—'}</strong></div>
        <button type="button" title={t.presetsTab.changeMode} onClick={() => jump('presets', 'expert-mode')}><Waypoints/><span>{t.status.strategy}</span><strong>{modeText}</strong></button>
        <button type="button" title={t.settingsTab.watchdogTitle} onClick={() => jump('settings', 'expert-watchdog')}><Activity/><span>{t.expert.watchdog}</span>
          <strong>{watchdog ? `${interval} ${t.settingsTab.watchdogMinutes}` : t.settingsTab.watchdogOff}</strong>
        </button>
      </div>
      {status.split_tunnel_applied_mode && status.split_tunnel_applied_mode !== mode && <p className="px-4 pb-3 text-xs text-amber-300">{t.splitTunnel.restartHint}</p>}
    </section>
    {layout.order.filter(id => !layout.hidden.includes(id)).map(id => <React.Fragment key={id}>{blocks[id]}</React.Fragment>)}
  </div>;
}
