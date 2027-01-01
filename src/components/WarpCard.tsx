import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { openUrl } from '@tauri-apps/plugin-opener';
import { ExternalLink, Power, RefreshCw } from 'lucide-react';
import { useI18n } from '../i18n';
import { formatErrorMessage } from '../utils/error';
import { readNetwork, useNetwork } from '../utils/network';
import { ServiceIcon } from './ServiceIcon';

type WarpState = 'missing' | 'disconnected' | 'pending' | 'connected' | 'unverified' | 'dnsonly' | 'unknown' | 'conflict' | 'unchecked';

export function WarpCard() {
  const { t } = useI18n();
  const network = useNetwork();
  const [status, setStatus] = useState<WarpState>('unknown');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const running = useRef(false);
  const update = async (action: 'status' | 'connect' | 'disconnect') => {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError('');
    try {
      setStatus(await invoke<WarpState>('warp_client', { action }));
      void readNetwork().catch(() => {});
    } catch (e) {
      setStatus('unknown');
      setError(formatErrorMessage(e));
    } finally {
      setBusy(false);
      running.current = false;
    }
  };
  useEffect(() => {
    const refresh = () => { if (!document.hidden) void update('status'); };
    refresh();
    document.addEventListener('visibilitychange', refresh);
    return () => document.removeEventListener('visibilitychange', refresh);
  }, []);
  // The daemon may still be negotiating after the initial CLI command.
  const retries = useRef(0);
  useEffect(() => {
    if (busy || status !== 'pending' || document.hidden || retries.current >= 5) return;
    const timer = window.setTimeout(() => {
      if (document.hidden) return;
      retries.current++;
      void update('status');
    }, 2500);
    return () => window.clearTimeout(timer);
  }, [busy, status]);
  const off = status === 'disconnected';
  const canToggle = off || status === 'connected' || status === 'dnsonly' || status === 'unverified';
  return <div className="t-card p-5 space-y-3">
    <div className="flex items-center gap-3">
      <div className="rounded-xl p-2 bg-accent-wash border border-accent-line"><ServiceIcon id="cloudflare" size={22}/></div>
      <h3 className="text-sm font-semibold text-ink">Cloudflare WARP</h3>
      <span className="rounded-chip bg-accent-wash px-2 py-1 text-[10px] font-mono text-accent">BETA</span>
      <button type="button" aria-label={`WARP · ${t.appSplit.refresh}`} disabled={busy} className="p-2 ml-auto text-ink3 hover:text-accent" onClick={() => { retries.current = 0; void update('status'); }}><RefreshCw size={16} className={busy ? 'animate-spin' : ''}/></button>
    </div>
    <p className="text-[11px] text-ink4">{t.warp.description}</p>
    {status === 'missing' && network?.tunnel_route && <p className="text-xs text-amber-400">{t.warp.conflict}</p>}
    <div className="flex flex-wrap gap-3 items-center justify-between p-3 rounded-panel bg-cardin border border-line">
      <span role="status" className={`text-xs flex-1 min-w-[180px] ${status === 'connected' ? 'text-emerald-400' : 'text-ink2'}`}>{busy ? t.warp.pending : t.warp[status]}</span>
      {status === 'missing' ? <button className="flex items-center gap-2 text-xs text-accent" onClick={() => openUrl('https://one.one.one.one/').catch(e => setError(formatErrorMessage(e)))}>{t.warp.install}<ExternalLink size={14}/></button>
        : canToggle && <button disabled={busy} className="flex items-center gap-2 text-xs font-semibold text-accent border border-accent-line bg-accent-wash rounded-control px-3 py-2 disabled:opacity-50" onClick={() => update(off ? 'connect' : 'disconnect')}><Power size={14}/>{off ? t.warp.connect : t.warp.disconnect}</button>}
    </div>
    {error && <p role="alert" className="text-xs break-words text-rose-400">{error}</p>}
  </div>;
}
