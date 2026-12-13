import React, { useLayoutEffect, useRef, useState } from 'react';
import { useI18n } from '../i18n';
import type { NavTab } from './Sidebar';

export type ExpertDestination = 'expert-logs' | 'expert-watchdog' | 'expert-mode' | 'expert-lists' | 'expert-presets';
export const ExpertJump = React.createContext<{
  open: (tab: NavTab, target: ExpertDestination) => void;
  pending: React.MutableRefObject<ExpertDestination | null>;
}>({ open: () => {}, pending: { current: null } });

function jumpToSection(id: string, behavior: ScrollBehavior = 'auto') {
  const node = document.getElementById(id);
  if (!node) return;
  node.scrollIntoView({ block: 'start', behavior });
  node.focus({ preventScroll: true });
}

export function ExpertNav({ links }: { links: [string, string][] }) {
  const { t } = useI18n();
  const nav = useRef<HTMLElement>(null);
  const { pending } = React.useContext(ExpertJump);
  const [current, setCurrent] = useState(links[0][0]);
  const ids = links.map(([id]) => id).join(' ');
  useLayoutEffect(() => {
    const bar = nav.current;
    const main = bar?.closest('main');
    if (!bar || !main) return;
    const nodes = ids.split(' ').map(id => document.getElementById(id)).filter((node): node is HTMLElement => !!node);
    if (!nodes.length) return;
    if (pending.current) {
      jumpToSection(pending.current, 'instant');
      pending.current = null;
    }
    const update = () => {
      const edge = bar.getBoundingClientRect().bottom;
      const visible = nodes.filter(node => node.getBoundingClientRect().top <= edge + 48);
      const end = main.scrollTop > 0 && main.scrollHeight - main.clientHeight - main.scrollTop < 2;
      // Two short sections may share the same final scroll position.
      const focused = end && nodes.find(node => node === document.activeElement && node.getBoundingClientRect().top >= edge);
      setCurrent((focused || (end ? nodes[nodes.length - 1] : visible[visible.length - 1] ?? nodes[0])).id);
    };
    update();
    main.addEventListener('scroll', update, { passive: true });
    main.addEventListener('focusin', update);
    window.addEventListener('resize', update);
    return () => {
      main.removeEventListener('scroll', update);
      main.removeEventListener('focusin', update);
      window.removeEventListener('resize', update);
    };
  }, [ids, pending]);
  return <nav ref={nav} aria-label={t.expert.shortcuts} className="expert-nav">
    {links.map(([id, name]) => <button key={id} type="button" aria-current={current === id ? 'location' : undefined}
      onClick={() => jumpToSection(id)}>{name}</button>)}
  </nav>;
}
