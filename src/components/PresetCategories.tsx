import { useContext, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { ArrowDown, ArrowUp, Eye, EyeOff, Layers, ListFilter, RotateCcw, SlidersHorizontal, Waypoints, X } from 'lucide-react';
import { useI18n } from '../i18n';
import { ExpertJump } from './ExpertNav';
import { ServiceIcon } from './ServiceIcon';

const ids = ['expert-presets', 'expert-controls', 'expert-mode', 'expert-lists', 'expert-warp'] as const;
type Id = typeof ids[number];
type Item = { id: Id; label: string; hidden: boolean };
const key = 'zapret2.presetCategories.v1';
const icons = { 'expert-presets': Layers, 'expert-controls': SlidersHorizontal, 'expert-mode': Waypoints, 'expert-lists': ListFilter, 'expert-warp': null };
const defaults = (): Item[] => ids.map(id => ({ id, label: '', hidden: false }));

function readCategories() {
  try {
    const saved: Item[] = JSON.parse(localStorage.getItem(key) ?? '[]');
    if (!Array.isArray(saved)) return defaults();
    const list: Item[] = [];
    for (const item of [...saved, ...defaults()]) {
      if (ids.includes(item?.id) && !list.some(i => i.id === item.id)) {
        list.push({ id: item.id, label: typeof item.label === 'string' ? item.label.slice(0, 26) : '', hidden: item.hidden === true });
      }
    }
    return list.some(i => !i.hidden) ? list : defaults();
  } catch { return defaults(); }
}

export function PresetCategories({ panels }: { panels: Record<Id, ReactNode> }) {
  const { t } = useI18n();
  const { pending } = useContext(ExpertJump);
  const [items, setItems] = useState(readCategories);
  const [current, setCurrent] = useState<Id>(() => items.find(i => !i.hidden)!.id);
  const [visited, setVisited] = useState<Id[]>([current]);
  const [error, setError] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null);
  const bar = useRef<HTMLElement>(null);
  const names = { 'expert-presets': t.dashboard.hubPresets, 'expert-controls': t.controls.advanced,
    'expert-mode': t.presetsTab.tunnelModeLine, 'expert-lists': t.presetsTab.listsTitle, 'expert-warp': 'WARP β' };

  function select(id: Id) {
    setVisited(prev => prev.includes(id) ? prev : [...prev, id]);
    setCurrent(id);
    bar.current?.closest('main')?.scrollTo({ top: 0, behavior: 'instant' });
  }
  useLayoutEffect(() => {
    const target = pending.current;
    if (target === 'expert-mode' || target === 'expert-lists' || target === 'expert-presets') {
      pending.current = null;
      select(target);
    }
  }, [pending]);
  function save(next: Item[]) {
    setItems(next);
    if (next.find(i => i.id === current)?.hidden) select(next.find(i => !i.hidden)!.id);
    try { localStorage.setItem(key, JSON.stringify(next)); setError(false); }
    catch { setError(true); }
  }
  function move(index: number, direction: number) {
    const next = items.slice();
    next.splice(index + direction, 0, ...next.splice(index, 1));
    save(next);
  }
  const visible = items.filter(i => !i.hidden || i.id === current);
  return <div className="expert-page">
    <nav ref={bar} className="expert-nav flex-wrap" aria-label={t.expert.categories}>
      {visible.map(({ id, label }) => {
        const Icon = icons[id];
        return <button type="button" className="inline-flex items-center gap-1.5 whitespace-nowrap" key={id} aria-current={id === current ? 'page' : undefined}
          onClick={() => select(id)} title={names[id]}>
          {Icon ? <Icon size={14}/> : <ServiceIcon id="cloudflare"/>}{label.trim() || names[id]}
        </button>;
      })}
      <button type="button" className="ml-auto shrink-0" aria-label={t.expert.categories} title={t.expert.categories} onClick={() => dialog.current?.showModal()}><SlidersHorizontal size={16}/></button>
    </nav>
    <dialog ref={dialog} className="m-auto rounded-2xl border border-line bg-card text-ink w-[min(520px,94vw)] shadow-2xl backdrop:bg-black/60" aria-labelledby="category-heading"
      onClick={e => { if (e.target === e.currentTarget) e.currentTarget.close(); }}>
      <div className="p-5 space-y-3">
        <div className="flex items-center justify-between"><h2 id="category-heading" className="font-semibold text-sm">{t.expert.categories}</h2>
          <button aria-label={t.dns.closeBtn} onClick={() => dialog.current?.close()}><X size={18}/></button></div>
        {items.map(({ id, label, hidden }, index) => <div key={id} className="flex gap-2 items-center text-xs rounded-xl border border-line bg-cardin p-2">
          <button className="p-2 text-accent disabled:opacity-30" aria-pressed={!hidden} aria-label={names[id]} disabled={!hidden && items.filter(i => !i.hidden).length === 1}
            onClick={() => save(items.map(i => i.id === id ? { ...i, hidden: !hidden } : i))}>{hidden ? <EyeOff size={16}/> : <Eye size={16}/>}</button>
          <input aria-label={names[id]} className="bg-transparent flex-1 min-w-0 p-2 text-ink placeholder:text-ink3" maxLength={26} value={label} placeholder={names[id]}
            onChange={e => save(items.map(i => i.id === id ? { ...i, label: e.target.value } : i))}/>
          <button className="p-2 disabled:opacity-25" aria-label={`${names[id]} · ${t.expert.up}`} disabled={!index} onClick={() => move(index,-1)}><ArrowUp size={15}/></button>
          <button className="p-2 disabled:opacity-25" aria-label={`${names[id]} · ${t.expert.down}`} disabled={index === items.length - 1} onClick={() => move(index,1)}><ArrowDown size={15}/></button>
        </div>)}
        {error && <p role="alert" className="text-xs text-rose-400">{t.expert.storageError}</p>}
        <div className="flex items-center justify-between gap-2 text-xs">
          <button className="flex gap-2 items-center text-ink3" onClick={() => save(defaults())}><RotateCcw size={14}/>{t.expert.reset}</button>
          <button className="rounded-control bg-accent-fill text-accent-contrast px-4 py-2" onClick={() => dialog.current?.close()}>{t.dns.closeBtn}</button>
        </div>
      </div>
    </dialog>
    {visited.map(id => <section key={id} id={id} aria-label={names[id]} hidden={current !== id}>
      {(id !== 'expert-warp' || current === id) && panels[id]}
    </section>)}
  </div>;
}
