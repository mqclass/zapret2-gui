import { useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Columns2, Loader2, X } from 'lucide-react';
import type { EngineSnapshot, LuaStrategy, StartStrategy } from '../types';
import { useI18n } from '../i18n';
import { profileCheckError } from '../utils/error';
import { readNetwork, useNetwork } from '../utils/network';
import { liveStatus, runningPreset, setComparisonOpen } from '../utils/watchdog';
import { checkNames, compareProfiles, comparisonBusy, comparisonSummary, comparisonText, outcome, qualifies, sampleOutcome, verifyComparison, videoNotes,
  type Check, type ComparisonProgress, type ComparisonReport } from '../utils/profileComparison';
import { PUBLIC_PRESETS } from './AutoTuneModal';
import { ReportCopy } from './ReportCopy';

type Props = {
  disabled?: boolean;
  apply?: StartStrategy;
};

export function ProfileComparison({ disabled, apply }: Props) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  return <>
    <button type="button" aria-haspopup="dialog" disabled={disabled} onClick={() => setOpen(true)}
      className="inline-flex items-center gap-1.5 rounded-control border border-line bg-cardin px-2.5 py-1 text-xs text-ink2 hover:bg-raise disabled:opacity-50">
      <Columns2 size={13} className="text-sun2"/>{t.diagnostics.comparison.title}
    </button>
    {open && <ComparisonDialog apply={apply} close={() => setOpen(false)} />}
  </>;
}

function ComparisonDialog({ apply, close }: Props & { close: () => void }) {
  const { t } = useI18n();
  const text = t.diagnostics.comparison;
  const network = useNetwork();
  const title = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const controller = useRef<AbortController | null>(null);
  const [initial, setInitial] = useState<EngineSnapshot>();
  const [profiles, setProfiles] = useState<LuaStrategy[]>([]);
  const [selected, setSelected] = useState<string[]>([]);
  const [required, setRequired] = useState<Check[]>(['web', 'video', 'gateway', 'cdn']);
  const [progress, setProgress] = useState<ComparisonProgress | { phase: 'starting' } | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [report, setReport] = useState<ComparisonReport | null>(null);
  const [error, setError] = useState('');
  const [applying, setApplying] = useState(false);
  const active = initial && runningPreset(initial) ? initial.active_strategy : null;
  const checks = checkNames(t);
  const name = (id: string) => profiles.find(profile => profile.id === id)?.name ?? id;
  const labelError = (e: unknown) => profileCheckError(e, t);

  useEffect(() => {
    const panel = dialog.current!;
    panel.showModal();
    setComparisonOpen(true);
    void readNetwork().catch(() => {});
    let disposed = false;
    Promise.all([liveStatus(), invoke<LuaStrategy[]>('list_strategies')]).then(([snapshot, list]) => {
      if (disposed) return;
      if (comparisonBusy()) return setError(t.diagnostics.autoTuneBusy);
      if (snapshot.active_custom_args) return setError(t.diagnostics.autoTuneCustom);
      const current = runningPreset(snapshot) ? snapshot.active_strategy : null;
      if (!current && snapshot.state !== 'stopped') return setError(text.changed);
      if (current && !list.some(profile => profile.id === current)) return setError(text.changed);
      setInitial(snapshot);
      setSelected(current ? [current] : []);
      setProfiles([...list].sort((a, b) => Number(b.id === current) - Number(a.id === current)
        || Number(b.category === 'custom') - Number(a.category === 'custom')));
    }).catch(e => { if (!disposed) setError(profileCheckError(e, t)); });
    return () => { disposed = true; controller.current?.abort(); setComparisonOpen(false); panel.close(); };
  }, [t, text]);

  const dismiss = () => {
    if (applying || cancelling) return;
    if (!controller.current) return close();
    controller.current.abort();
    setCancelling(true);
  };
  const run = async () => {
    if (!initial || controller.current) return;
    const abort = new AbortController();
    controller.current = abort;
    setProgress({ phase: 'starting' });
    setError('');
    try {
      const result = await compareProfiles(initial, selected, required.includes('video'), abort.signal, setProgress);
      if (!result) { close(); return; }
      setInitial(result.restored);
      setReport(result);
    } catch (e) { setError(labelError(e)); }
    finally { controller.current = null; setProgress(null); setCancelling(false); }
  };
  const choose = async (id: string) => {
    if (!report || !apply || applying) return;
    setApplying(true);
    try {
      await verifyComparison(report);
      await apply(id, { expected: report.restored });
      close();
    } catch (e) { setError(labelError(e)); setApplying(false); }
  };
  const elapsedSeconds = Math.round((report?.elapsedMs ?? 0) / 1000);
  return <dialog ref={dialog} aria-labelledby={title} onKeyDown={e => e.stopPropagation()}
    onCancel={e => { e.preventDefault(); dismiss(); }}
    className="m-auto max-h-[92vh] w-[min(650px,94vw)] overflow-y-auto rounded-card border border-linestrong bg-card p-5 text-xs text-ink shadow-pop backdrop:bg-overlay modal-panel-enter">
    <header className="mb-4 flex items-center gap-2">
      <Columns2 size={17} className="text-sun2"/><h2 className="text-sm font-semibold" id={title}>{text.title}</h2>
      <button type="button" disabled={cancelling || applying} aria-label={progress ? t.diagnostics.autoTuneCancel : t.speedtest.closeBtn} className="ml-auto p-1 disabled:opacity-50" onClick={dismiss}><X size={17}/></button>
    </header>
    {(report?.tunnelRoute ?? network?.tunnel_route) && <p className="mb-3 text-amber-400">{t.network.tunnel}</p>}
    {error && <p className="mb-3 text-rose-400" role="alert">{error}</p>}
    {progress || (!initial && !error) ? <div className="flex items-center gap-3 py-5" role="status">
      <Loader2 className="shrink-0 animate-spin text-accent" size={17}/>
      <span className="min-w-0 break-words">{progress?.phase === 'restoring' ? text.restoring
        : cancelling ? t.diagnostics.autoTuneCancelling : progress?.phase === 'measuring'
          ? `${progress.index}/${progress.total} · ${name(progress.id)} · ${text.round} ${progress.round}/2`
          : t.diagnostics.checking}</span>
    </div> : report ? <>
      {applying ? <p role="status" className="mb-3 flex items-center gap-2 text-ink2"><Loader2 className="animate-spin" size={15}/>{text.applying}</p>
        : !error && <p role="status" className="mb-3 text-ink2">{text.restored} {comparisonSummary(report, required, t)}{' '}
        <span className="whitespace-nowrap text-ink3">{t.diagnostics.autoTuneTime}: {Math.floor(elapsedSeconds / 60)}:{String(elapsedSeconds % 60).padStart(2, '0')}</span></p>}
      <div className="overflow-x-auto">
        <table className="w-full text-left text-[11px] max-[540px]:[&_th]:px-1 max-[540px]:[&_td]:px-1">
          <thead><tr><th className="p-2">{t.dashboard.strategyLabel}</th>{required.map(key => <th className="p-2" key={key}>{checks[key]}</th>)}</tr></thead>
          <tbody>{report.rows.map((row, i) => <tr key={row.id} className="border-t border-line">
            <th className="p-2 font-medium"><span className="text-ink3">#{i + 1} </span><span className="break-words">{name(row.id)}</span>
              {row.id === active && <div className="text-sun2">{text.current}</div>}
              {row.samples.map(sample => sample.error).filter(Boolean).slice(0, 1).map(e => <div key={e} className="text-rose-400">{labelError(e)}</div>)}
              {row.id !== active && qualifies(row, required) && apply && report.networkId && <button type="button" disabled={applying || !!error}
                aria-label={`${t.strategies.cardStart}: ${name(row.id)}`}
                onClick={() => void choose(row.id)} className="mt-1 block font-semibold text-accent hover:underline disabled:opacity-50">{t.strategies.cardStart}</button>}
            </th>
            {required.map(key => {
              const value = outcome(row, key);
              const notes = key === 'video' && value !== 'pass' ? videoNotes(row, t) : [];
              return <td key={key} className={`p-2 ${value === 'pass' ? 'text-emerald-400' : value === 'fail' ? 'text-amber-400' : 'text-ink4'}`}>
                {value === 'pass' ? <span className="whitespace-nowrap">{text.pass} 2/2</span> : [0, 1].map(index => {
                  const sample = row.samples[index];
                  const result = sample && sampleOutcome(sample, key);
                  return <div key={index} className={result === 'pass' ? 'text-emerald-400' : result === 'fail' ? 'text-amber-400' : 'text-ink3'}>
                    <span className="sr-only">{text.round} </span>{index + 1}. {result ? text[result] : text.skipped}
                    {notes[index] && <div className="max-w-36 text-[10px] text-ink3">{notes[index]}</div>}
                  </div>;
                })}
              </td>;
            })}
          </tr>)}</tbody>
        </table>
      </div>
      <ReportCopy report={comparisonText(report, required, t, PUBLIC_PRESETS, __BUILD_COMMIT__)} privacy={text.privacy}/>
    </> : initial && <>
      <fieldset><legend className="font-semibold">{text.required}</legend>
        <div className="mt-2 flex flex-wrap gap-2">{(Object.keys(checks) as Check[]).map(key => <label key={key}
          className={`flex cursor-pointer items-center gap-2 rounded-control border px-2 py-1.5 ${required.includes(key) ? 'border-accent-line bg-accent-wash' : 'border-line text-ink3'}`}>
          <input type="checkbox" checked={required.includes(key)} className="accent-accent" onChange={event => {
            const enabled = event.target.checked;
            setRequired((Object.keys(checks) as Check[]).filter(k => k === key ? enabled : required.includes(k)));
          }}/>{checks[key]}</label>)}</div>
      </fieldset>
      <p className="mb-2 mt-4 font-semibold">{text.profiles} · {selected.length}/4</p>
      <div className="max-h-[34vh] overflow-auto rounded-panel border border-line bg-cardin p-1">
        {profiles.map(profile => <label key={profile.id} className="flex items-center gap-2 rounded-control p-2 hover:bg-raise">
          <input type="checkbox" checked={selected.includes(profile.id)} className="accent-accent"
            disabled={profile.id === active || (selected.length === 4 && !selected.includes(profile.id))}
            onChange={event => setSelected(event.target.checked ? [...selected, profile.id] : selected.filter(id => id !== profile.id))}/>
          <span className="min-w-0 break-words">{profile.name}</span>
          <span className="ml-auto shrink-0 text-[10px] text-sun2">{profile.id === active ? text.current : profile.category === 'custom' ? t.strategies.tabCustom : profile.engine}</span>
        </label>)}
      </div>
      <p className="mt-3 text-[11px] leading-relaxed text-ink3">{text.hint}</p>
    </>}
    <footer className="mt-4 flex flex-wrap justify-end gap-2">
      <button type="button" className="t-btn t-btn-ghost" disabled={cancelling || applying} onClick={dismiss}>{progress ? t.diagnostics.autoTuneCancel : t.speedtest.closeBtn}</button>
      {!progress && initial && !error && (report
        ? <button type="button" className="t-btn t-btn-primary" disabled={applying} onClick={() => setReport(null)}>{text.edit}</button>
        : <button type="button" className="t-btn t-btn-primary" disabled={selected.length < 2 || !required.length} onClick={run}>{text.start}</button>)}
    </footer>
  </dialog>;
}
