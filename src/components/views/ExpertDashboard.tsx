import React, { useState } from 'react';
import {
  Activity, ArrowUpRight, ChevronDown, Cpu, FlaskConical, Globe2, Layers,
  Radio, Terminal, Waypoints,
} from 'lucide-react';
import { ServiceCards } from '../ServiceCards';
import type { ProbeHistory } from '../../utils/probeHistory';
import { useI18n } from '../../i18n';
import type { DiagnosticsReport, EngineViewStatus, LuaStrategy, SplitTunnelMode } from '../../types';
import { useLogEntries } from '../../utils/useEngineLogs';
import { EngineUptime } from '../EngineUptime';
import { LayoutEditor, type Layout, type Section } from '../ExpertLayout';
import { HorizonScene } from '../HorizonScene';
import { ExpertJump } from '../ExpertNav';
import type { NavTab } from '../Sidebar';
import { TransportsSection } from '../TransportsSection';
import { TelegramView } from './TelegramView';
import { formatLogTime } from '../../utils/diagnosticLog';
import './expert.css';

interface ExpertProps {
  layout: Layout;
  onLayoutChange: (layout: Layout) => void;
  status: EngineViewStatus;
  headline: string;
  strategy: LuaStrategy | undefined;
  strategyName: string;
  mode: SplitTunnelMode;
  watchdog: boolean;
  interval: number;
  onToggle: () => void;
  busy: boolean;
  onNavigate: (tab: NavTab) => void;
  diagnostics: DiagnosticsReport;
  history: ProbeHistory;
  onRefresh: () => void;
  refreshing: boolean;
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

function RecentLogs({ compact }: { compact: boolean }) {
  const { t } = useI18n();
  const { open: jump } = React.useContext(ExpertJump);
  const logs = useLogEntries();
  return <section className="expert-log">
    <button type="button" className="expert-link w-full" onClick={() => jump('diagnostics', 'expert-logs')}>
      <Terminal size={15} className="text-sun2"/><span className="t-section-title">{t.logs.title}</span>
      <span className="ml-auto font-mono text-[10px]">{logs.length}</span><ArrowUpRight size={14}/>
    </button>
    {!logs.length && <p className="mt-2 text-xs text-ink4">{t.logs.emptyTitle}</p>}
    <ul className="mt-1 select-text font-mono text-[10.5px] leading-5">
      {logs.slice(compact ? -1 : -2).map((log, i) => <li key={log.id ?? i} className="flex gap-3">
        <time className="text-ink4">{formatLogTime(log.timestamp)}</time>
        <span className={`w-12 shrink-0 uppercase ${log.level === 'error' || log.level === 'stderr' ? 'text-rose-300' : log.level === 'warn' ? 'text-amber-300' : 'text-sun2'}`}>{log.level}</span>
        <span className="truncate text-ink2" title={log.message}>{log.message}</span>
      </li>)}
    </ul>
  </section>;
}

import { appliedTunnelMode } from '../../utils/engineActions';

export default function ExpertDashboard({ status, headline, strategy, strategyName, mode, watchdog,
  interval, onToggle, busy, onNavigate, diagnostics, history, onRefresh, refreshing, layout, onLayoutChange }: ExpertProps) {
  const { t } = useI18n();
  const openTelegram = React.useCallback(() => onNavigate('telegram'), [onNavigate]);
  const { open: jump } = React.useContext(ExpertJump);
  const running = status.state === 'running';
  const action = busy ? t.dashboard.pleaseWait : running ? t.dashboard.stopBypass : t.dashboard.startBypass;
  const applied = appliedTunnelMode(status);
  const modeText = applied === 'game_mode' ? t.sidebar.modeGame : applied === 'strict' ? t.sidebar.modeStrict : applied === 'full' ? t.sidebar.modeFull : '—';
  const links = [
    ['presets', Layers, t.nav.presets], ['dns', Globe2, t.nav.dns], ['diagnostics', Activity, t.nav.diagnostics],
  ] as const;
  const blocks: Record<Section, React.ReactNode> = {
    services: <ServiceCards diagnostics={diagnostics} shown={layout.services} history={layout.charts ? history : undefined}
      onRefresh={onRefresh} refreshing={refreshing}/>,
    shortcuts: <nav aria-label={t.expert.shortcuts} className="expert-shortcuts">
      {links.map(([tab, Icon, label]) => <button key={tab} type="button" onClick={() => onNavigate(tab)}>
        <Icon size={16} className="shrink-0 text-sun2"/>{label}<ArrowUpRight size={14} className="ml-auto shrink-0 text-ink4"/>
      </button>)}
    </nav>,
    logs: <RecentLogs compact={layout.compact}/>,
    telegram: <TelegramView variant="dashboard" onOpen={openTelegram}/>,
    transports: <TransportPanel/>,
  };
  return <div className="expert-board" data-compact={layout.compact}>
    <header className="flex items-center justify-between gap-2">
      <h2 className="t-section-title"><Radio className="!text-sun2"/>{t.nav.expertView}</h2>
      <LayoutEditor layout={layout} onSave={onLayoutChange}/>
    </header>
    <section className="expert-hero" data-running={running}>
      <div className="expert-scene">
        <HorizonScene on={running} busy={busy} label={action} onToggle={onToggle}/>
        <div className="relative min-w-0">
          <h1 aria-live="polite">{status.state === 'error' && status.last_engine_error !== 'service_unavailable' ? t.status.error : headline}</h1>
          <button type="button" className="expert-strategy" title={t.dashboard.changeStrategy} onClick={() => onNavigate('presets')}>
            <Layers size={14} className="shrink-0 text-sun2"/><span className="truncate">{strategyName}</span><ArrowUpRight size={14} className="shrink-0 text-ink4"/>
          </button>
          <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1 font-mono text-[10px] text-ink3">
            <span>{t.status.uptime} · {running ? <EngineUptime variant="expert" /> : '—'}</span><span>PID · {running ? status.pid ?? '—' : '—'}</span>
          </div>
        </div>
      </div>
      <div className="expert-stats">
        <div><Cpu/><span>{t.expert.engine}</span><strong>{strategy?.engine ?? '—'}</strong></div>
        <button type="button" title={t.presetsTab.changeMode} onClick={() => jump('presets', 'expert-mode')}><Waypoints/><span>{t.splitTunnel.applied}</span><strong>{modeText}</strong></button>
        <button type="button" title={t.settingsTab.watchdogTitle} onClick={() => jump('settings', 'expert-watchdog')}><Activity/><span>{t.expert.watchdog}</span>
          <strong>{watchdog ? `${interval} ${t.settingsTab.watchdogMinutes}` : t.settingsTab.watchdogOff}</strong>
        </button>
      </div>
      {applied && applied !== mode && <p className="px-4 pb-3 text-xs text-amber-300">{t.splitTunnel.restartHint}</p>}
    </section>
    {layout.order.filter(id => !layout.hidden.includes(id)).map(id => <React.Fragment key={id}>{blocks[id]}</React.Fragment>)}
  </div>;
}
