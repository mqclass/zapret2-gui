import React, { useRef, useState } from 'react';
import { ArrowDown, ArrowUp, Check, RotateCcw, SlidersHorizontal, X } from 'lucide-react';
import { useI18n } from '../i18n';
import type { Translations } from '../i18n/types';

const sections = ['services', 'shortcuts', 'logs', 'telegram', 'transports'] as const;
export const targets = ['youtube', 'discord', 'discord_voice', 'telegram', 'twitter', 'cloudflare'] as const;
export type Target = typeof targets[number];
export type Section = typeof sections[number];
export type Layout = {
  order: Section[];
  hidden: Section[];
  services: Target[];
  compact: boolean;
  charts: boolean;
};

const key = 'zapret2.expert.layout.v1';
const defaults: Layout = {
  order: [...sections], hidden: [], services: targets.slice(0, 4), compact: false, charts: true,
};

export function serviceNames(t: Translations): Record<Target, string> {
  return { youtube: 'YouTube', discord: 'Discord', discord_voice: t.dashboard.svcVoice,
    telegram: 'Telegram', twitter: 'X (Twitter)', cloudflare: 'Cloudflare' };
}

export function readLayout(): Layout {
  try {
    const saved = JSON.parse(localStorage.getItem(key) ?? 'null');
    if (!saved) return defaults;
    const order = Array.isArray(saved.order) ? saved.order.filter((s: Section) => sections.includes(s)) : [];
    const services = targets.filter(s => Array.isArray(saved.services) && saved.services.includes(s));
    return {
      order: [...new Set<Section>([...order, ...sections])],
      hidden: sections.filter(s => Array.isArray(saved.hidden) && saved.hidden.includes(s)),
      services: services.length ? services : defaults.services,
      compact: saved.compact === true,
      charts: saved.charts !== false,
    };
  } catch { return defaults; }
}

function toggle<T>(items: T[], item: T) {
  return items.includes(item) ? items.filter(x => x !== item) : [...items, item];
}

export function LayoutEditor({ layout, onSave }: { layout: Layout; onSave: (value: Layout) => void }) {
  const { t } = useI18n();
  const dialog = useRef<HTMLDialogElement>(null);
  const [draft, setDraft] = useState(layout);
  const [failed, setFailed] = useState(false);
  const names = serviceNames(t);
  const labels: Record<Section, string> = {
    services: t.dashboard.servicesTitle, shortcuts: t.expert.shortcuts, logs: t.logs.title,
    telegram: t.telegram.title, transports: t.transports.title,
  };
  function move(i: number, offset: number) {
    const order = [...draft.order];
    order.splice(i + offset, 0, ...order.splice(i, 1));
    setDraft({ ...draft, order });
  }
  function save() {
    try { localStorage.setItem(key, JSON.stringify(draft)); }
    catch { setFailed(true); return; }
    onSave(draft);
    dialog.current?.close();
  }
  return <>
    <button type="button" aria-haspopup="dialog" className="expert-link" onClick={() => {
      setDraft(layout);
      setFailed(false);
      dialog.current?.showModal();
    }}><SlidersHorizontal size={14} />{t.expert.customize}</button>
    <dialog ref={dialog} aria-labelledby="expert-layout-title" onKeyDown={e => e.stopPropagation()}
      className="m-auto w-[450px] max-w-[92%] rounded-2xl border border-linestrong bg-raise p-5 text-xs text-ink shadow-pop backdrop:bg-black/65 backdrop:backdrop-blur-sm">
      <div className="mb-4 flex items-center justify-between">
        <h2 id="expert-layout-title" className="font-display text-lg">{t.expert.customize}</h2>
        <button type="button" className="expert-icon" aria-label={t.strategies.customGateCancel} onClick={() => dialog.current?.close()}><X size={17}/></button>
      </div>
      <div className="mb-5 flex flex-wrap gap-4">
        {(['compact', 'charts'] as const).map(id => <label key={id} className="flex cursor-pointer items-center gap-2">
          <input type="checkbox" checked={draft[id]} onChange={() => setDraft({ ...draft, [id]: !draft[id] })} />{t.expert[id]}
        </label>)}
      </div>
      <h3 className="t-section-title mb-2">{t.expert.blocks}</h3>
      <div className="overflow-hidden rounded-xl border border-line bg-app/40">
        {draft.order.map((id, i) => <div key={id} className="flex items-center gap-1 border-b border-line px-2 last:border-0">
          <label className="flex flex-1 cursor-pointer items-center gap-2.5 py-2.5 pl-1">
            <input type="checkbox" checked={!draft.hidden.includes(id)} onChange={() => setDraft({ ...draft, hidden: toggle(draft.hidden, id) })}/>
            <span className={draft.hidden.includes(id) ? 'text-ink4' : 'text-ink'}>{labels[id]}</span>
          </label>
          <button type="button" className="expert-icon" aria-label={`${t.expert.up} · ${labels[id]}`} disabled={!i} onClick={() => move(i, -1)}><ArrowUp size={14}/></button>
          <button type="button" className="expert-icon" aria-label={`${t.expert.down} · ${labels[id]}`} disabled={i === draft.order.length - 1} onClick={() => move(i, 1)}><ArrowDown size={14}/></button>
        </div>)}
      </div>
      <fieldset disabled={draft.hidden.includes('services')} className="mt-5 disabled:opacity-50">
        <legend className="t-section-title mb-2">{t.dashboard.servicesTitle}</legend>
        <div className="grid grid-cols-3 gap-1.5">
          {targets.map(id => {
            const selected = draft.services.includes(id);
            return <button type="button" key={id} aria-pressed={selected} disabled={selected && draft.services.length === 1}
              className="flex cursor-pointer items-center justify-center gap-1 rounded-lg border border-line py-2 text-[11px] text-ink3 aria-pressed:border-accent-line aria-pressed:bg-accent-wash aria-pressed:text-ink disabled:cursor-default"
              onClick={() => setDraft({ ...draft, services: toggle(draft.services, id) })}>
              {selected && <Check size={12} className="text-sun2"/>}{names[id]}
            </button>;
          })}
        </div>
      </fieldset>
      {failed && <p role="alert" className="mt-2 text-rose-300">{t.expert.storageError}</p>}
      <div className="mt-5 flex flex-wrap items-center gap-2 border-t border-line pt-4">
        <button type="button" className="expert-link mr-auto" onClick={() => setDraft(defaults)}><RotateCcw size={13}/>{t.expert.reset}</button>
        <button type="button" className="t-btn t-btn-ghost" onClick={() => dialog.current?.close()}>{t.strategies.customGateCancel}</button>
        <button type="button" className="t-btn t-btn-primary" onClick={save}>{t.telegram.saveSettings}</button>
      </div>
    </dialog>
  </>;
}
