import { useEffect, useState } from 'react';
import { Network, Loader2 } from 'lucide-react';
import { useI18n } from '../i18n';
import { readNetwork, saveNetworkPreferences, useNetwork } from '../utils/network';
import type { EconomyMode } from '../types';

export function NetworkSettings() {
  const { t, language } = useI18n();
  const text = t.network;
  const current = useNetwork();
  const [label, setLabel] = useState(current?.label ?? '');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  useEffect(() => { setLabel(current?.label ?? ''); }, [current?.id, current?.label]);
  const refresh = () => { setError(false); void readNetwork().catch(() => setError(true)); };
  useEffect(() => { void readNetwork().catch(() => setError(true)); }, []);

  async function save(mode: EconomyMode, forget = false, saveLabel = false) {
    if (!current || busy) return;
    setBusy(true); setError(false);
    try {
      await saveNetworkPreferences({
        mode, networkId: current.id, label: saveLabel ? label : null, forget,
      });
    } catch { setError(true); }
    finally { setBusy(false); }
  }

  return <section className="t-card p-4 space-y-3" aria-label={text.title}>
    <h3 className="t-section-title"><Network size={16} />{text.title}</h3>
    <p className="text-xs text-ink3">{text.description}</p>
    {current ? <>
      <p className="text-xs text-ink2">{text.connection}: {text[current.kind as 'wifi' | 'wired' | 'cellular' | 'unknown'] ?? text.unknown}
        {' · '}{current.metered === null ? text.costUnknown : current.metered ? text.metered : text.unrestricted}</p>
      <label className="flex flex-wrap items-center gap-2 text-xs text-ink2">
        {text.economy}
        <select value={current.economy_mode} disabled={busy} onChange={event => void save(event.target.value as EconomyMode)} className="rounded-control border border-line bg-cardin p-2">
          <option value="auto">{text.auto}</option><option value="on">{text.on}</option><option value="off">{text.off}</option>
        </select>
        <span className="text-ink4">{current.economy ? text.active : text.inactive}</span>
      </label>
      <p className="text-xs text-ink4">{text.economyHint}</p>
      {current.id && <div className="flex flex-wrap items-end gap-2">
        <label className="text-xs text-ink3 space-y-1 flex-1 min-w-40">{text.label}
          <input value={label} maxLength={48} placeholder={text.labelPlaceholder} onChange={event => setLabel(event.target.value)} disabled={busy} className="block w-full rounded-control border border-line bg-cardin p-2 text-ink" />
        </label>
        <button type="button" className="t-btn t-btn-ghost" disabled={busy} onClick={() => void save(current.economy_mode, false, true)}>{busy ? <Loader2 size={14} className="animate-spin" /> : text.save}</button>
        <button type="button" className="t-btn t-btn-ghost" disabled={busy} onClick={() => void save(current.economy_mode, true)}>{text.forget}</button>
      </div>}
      {current.tunnel_route ? <p className="text-xs text-amber-400">{text.tunnelPaused}</p>
        : <p className="text-xs text-ink3">{current.preferred_strategy || Object.keys(current.preferred_strategies ?? {}).length ? text.remembered : text.noStrategy}</p>}
      {current.preferred_strategy && <p className="text-xs text-ink3">{t.diagnostics.autoTuneGoalAll}: {current.preferred_strategy}</p>}
      {(['youtube', 'discord'] as const).map(goal => current.preferred_strategies?.[goal] && (
        <p key={goal} className="text-xs text-ink3">{goal === 'youtube' ? 'YouTube' : 'Discord'}: {current.preferred_strategies[goal]}</p>
      ))}
      {current.verified_at != null && <p className="text-xs text-ink4">{text.verified}: <time dateTime={new Date(current.verified_at * 1000).toISOString()}>{new Date(current.verified_at * 1000).toLocaleString(language)}</time></p>}
      <p className="text-xs text-ink4">{text.privacy}</p>
    </> : <p className="text-xs text-ink4">{text.unknown}</p>}
    {error && <div className="flex items-center gap-2"><p role="alert" className="text-xs text-danger-fill">{text.error}</p><button type="button" className="t-btn t-btn-ghost" disabled={busy} onClick={refresh}>{text.retry}</button></div>}
  </section>;
}
