import React, { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Loader2, Server, Trash2 } from 'lucide-react';
import { useI18n } from '../i18n';
import type { DnsProtocol, ResolverReport, ResolverSample } from '../types';
import { ports, resolverLabel, resolverRequest, type ResolverDraft } from '../utils/resolver';

const storageKey = 'zapret2.resolverChecks';
const initial: ResolverDraft = { protocol: 'udp', server: '', port: '', domain: 'example.com', bootstrap: '', ipv6: false, compare: false };
const labels = { udp: 'UDP', tcp: 'TCP', doh: 'DoH', dot: 'DoT', doq: 'DoQ' };
const demo = document.documentElement.dataset.preview === 'true';
const validAnswer = (sample: ResolverSample) => !sample.code || sample.code === 'nxdomain' || sample.code === 'nodata';

function readProfiles(): ResolverDraft[] {
  try {
    const profiles: unknown = JSON.parse(localStorage.getItem(storageKey) ?? '[]');
    if (!Array.isArray(profiles)) return [];
    return profiles.slice(0, 20).filter(p => p && typeof p.protocol === 'string' && Object.prototype.hasOwnProperty.call(ports, p.protocol) &&
      ['server', 'domain', 'port', 'bootstrap'].every(k => typeof p[k] === 'string') && typeof p.ipv6 === 'boolean' &&
      resolverRequest(p)).map(p => ({ ...p, compare: false }));
  } catch { return []; }
}

export function ResolverCheck({ onAdd }: { onAdd: (address: string) => void }) {
  const { t } = useI18n();
  const text = t.resolver;
  const [draft, setDraft] = useState(initial);
  const [profiles, setProfiles] = useState(readProfiles);
  const [report, setReport] = useState<ResolverReport>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<'storage' | 'invalid' | 'network'>();
  const active = useRef<string | null>(null);
  const request = resolverRequest(draft);
  const https = draft.protocol === 'doh';
  const available = (demo || navigator.userAgent.includes('Windows')) && request?.protocol === 'udp' &&
    request.port === 53 && /^[0-9.]+$/.test(request.server);
  const checked = !!report && validAnswer(report.custom);

  function change(update: Partial<ResolverDraft>) {
    setReport(undefined);
    setError(undefined);
    setDraft(prev => ({ ...prev, ...update }));
  }
  function persist(next: ResolverDraft[]) {
    try {
      if (next.length > 20) throw new Error();
      localStorage.setItem(storageKey, JSON.stringify(next));
      setProfiles(next);
      setError(undefined);
    } catch { setError('storage'); }
  }
  function cancel() {
    const id = active.current;
    active.current = null;
    if (id) void invoke('cancel_resolver_check', { id }).catch(() => {});
  }
  useEffect(() => cancel, []);

  async function check(event: React.FormEvent) {
    event.preventDefault();
    if (active.current) return;
    if (!request) { setError('invalid'); return; }
    const id = crypto.randomUUID();
    active.current = id;
    setError(undefined);
    setReport(undefined);
    setBusy(true);
    try {
      const result = await invoke<ResolverReport>('check_resolver', { id, request });
      if (active.current === id) setReport(result);
    } catch (err) {
      if (active.current === id) setError(err === 'invalid' ? 'invalid' : 'network');
    } finally {
      if (active.current === id) { active.current = null; setBusy(false); }
    }
  }

  function result(label: string, sample: ResolverSample) {
    const code = sample.code as keyof typeof text.errors | null;
    return <div className="t-card-in p-3 min-w-0">
      <div className="flex justify-between gap-2 font-medium"><span className="break-all">{label}</span>
        <span className="font-mono shrink-0">{sample.elapsed_ms} {t.diagnostics.ms}</span></div>
      <div className={`mt-1 break-all select-text ${validAnswer(sample) ? 'text-ink2' : 'text-rose-300'}`}>
        {code ? text.errors[code] ?? text.errors.dns : sample.addresses.join(' · ')}
      </div>
    </div>;
  }

  return <section id="expert-resolver" tabIndex={-1} className="t-card col-span-full min-w-0 p-5 text-xs space-y-3">
    <h3 className="flex items-center gap-2 font-semibold"><Server size={16} className="text-sun2"/>{text.title}</h3>
    <p className="text-ink3 leading-relaxed">{text.hint}</p>
    <form onSubmit={check} autoComplete="off" className="space-y-3">
      <fieldset disabled={busy} className="grid grid-cols-[90px_minmax(0,1fr)_88px] gap-3 text-ink2 min-w-0">
        <label>{text.protocol}<select className="t-input mt-1" value={draft.protocol} onChange={e => {
          const protocol = e.target.value as DnsProtocol;
          change({ protocol, port: '', ...(https || protocol === 'doh' ? { server: '' } : {}) });
        }}>{Object.entries(labels).map(([key, label]) => <option key={key} value={key}>{label}</option>)}</select></label>
        <label className={https ? 'col-span-2' : ''}>{https ? 'HTTPS URL' : text.server}
          <input className="t-input mt-1" name="server" maxLength={2048} spellCheck={false} value={draft.server}
            placeholder={https ? 'https://dns.example.com/dns-query' : 'dns.example.com:5353'} onChange={e => change({ server: e.target.value })}/></label>
        {!https && <label>{text.port}<input className="t-input mt-1" name="port" inputMode="numeric" maxLength={6}
          placeholder={String(request?.port ?? ports[draft.protocol])} value={draft.port} onChange={e => change({ port: e.target.value })}/></label>}
        <label className="col-span-2">{text.domain}<input name="domain" className="t-input mt-1" spellCheck={false} maxLength={254} value={draft.domain} onChange={e => change({ domain: e.target.value })}/></label>
        <label>IP<select className="t-input mt-1" value={draft.ipv6 ? 'AAAA' : 'A'} onChange={e => change({ ipv6: e.target.value === 'AAAA' })}><option>A</option><option>AAAA</option></select></label>
        <details className="col-span-full" open={draft.bootstrap ? true : undefined}><summary className="cursor-pointer text-ink3">{text.bootstrap}</summary>
          <input className="t-input mt-2" aria-label={text.bootstrap} name="bootstrap" spellCheck={false} maxLength={45} placeholder="192.0.2.1" value={draft.bootstrap} onChange={e => change({ bootstrap: e.target.value })}/></details>
        <label className="col-span-full flex gap-2 items-center"><input type="checkbox" checked={draft.compare} onChange={e => change({ compare: e.target.checked })}/>{text.compare}</label>
      </fieldset>
      <div className="flex items-center flex-wrap gap-2">
        <button type="submit" className="t-btn t-btn-primary" disabled={busy || !draft.server.trim()}>{busy && <Loader2 size={14} className="animate-spin"/>}{busy ? text.pending : text.run}</button>
        {busy && <button type="button" className="t-btn t-btn-ghost" onClick={() => { cancel(); setBusy(false); }}>{t.appSplit.cancel}</button>}
        {request && <span className="break-all font-mono text-[11px] text-ink3">{resolverLabel(request)} → {request.domain} · {request.ipv6 ? 'AAAA' : 'A'}</span>}
      </div>
    </form>
    {error && <p role="alert" className="text-rose-300">{error === 'storage' ? text.storage : text.errors[error]}</p>}
    {request && report && <div role="status" className="space-y-2">
      {demo && <strong className="text-amber-300">{text.demo}</strong>}
      <div className="grid grid-cols-[repeat(auto-fit,minmax(210px,1fr))] gap-2">
        {result(resolverLabel(request), report.custom)}{report.system && result(text.system, report.system)}
      </div>
      {checked && <div className="flex flex-wrap gap-2 items-center">
        <button type="button" className="t-btn t-btn-ghost" onClick={() => persist([{ ...draft, compare: false }, ...profiles.filter(p => {
          const other = resolverRequest(p)!;
          return other.server !== request.server || other.protocol !== request.protocol || other.port !== request.port || other.bootstrap !== request.bootstrap;
        })])}>{text.save}</button>
        {available ? <button type="button" className="t-btn t-btn-ghost" onClick={() => onAdd(request.server)}>{text.available}</button> : <span className="text-ink3">{text.testOnly}</span>}
      </div>}
    </div>}
    {profiles.length > 0 && <div className="border-t border-line pt-3 space-y-1">
      <h4 className="font-medium text-ink2">{text.saved}</h4>
      {profiles.map((p, i) => <div key={i} className="flex items-center gap-2">
        <button type="button" disabled={busy} className="flex-1 text-left py-1 break-all text-sun2 cursor-pointer" onClick={() => change(p)}>{resolverLabel(resolverRequest(p)!)} · {p.domain}</button>
        <button type="button" className="p-2 text-ink3 hover:text-rose-300 cursor-pointer" aria-label={`${t.dnsSplit.remove} ${i+1}`} onClick={() => persist(profiles.filter((_, j) => j !== i))}><Trash2 size={14}/></button>
      </div>)}
    </div>}
  </section>;
}
