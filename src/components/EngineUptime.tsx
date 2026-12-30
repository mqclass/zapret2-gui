import React, { useContext, useSyncExternalStore } from 'react';
import { useI18n } from '../i18n';
import { useSoftwarePreference } from '../utils/useReducedMotion';

// Only the clocks subscribe. Reuse the supervisor's measurements so there
// is no extra timer or extrapolated uptime after a service outage.
export function createEngineUptime() {
  let seconds = 0;
  const listeners = new Set<() => void>();
  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    read: () => seconds,
    publish(next: number) {
      if (next === seconds) return;
      seconds = next;
      listeners.forEach(listener => listener());
    },
  };
}

export const UptimeContext = React.createContext<ReturnType<typeof createEngineUptime> | null>(null);

function subscribeFocus(update: () => void) {
  window.addEventListener('focus', update);
  window.addEventListener('blur', update);
  return () => {
    window.removeEventListener('focus', update);
    window.removeEventListener('blur', update);
  };
}

// A clock change invalidates the sidebar and landscape on each heartbeat.
// Keep receiving status immediately; only redraw elapsed time once a minute
// in the background or in software mode. Focus restores the latest reading.
export function useUptime(clock: ReturnType<typeof createEngineUptime>) {
  const focused = useSyncExternalStore(subscribeFocus, () => document.hasFocus());
  const software = useSoftwarePreference();
  const coarse = software || !focused;
  const seconds = useSyncExternalStore(clock.subscribe, () => {
    const value = clock.read();
    if (!coarse || !value) return value;
    return Math.max(1, Math.floor(value / 60) * 60);
  });
  return { seconds, coarse };
}

export function uptimeText(seconds: number, coarse: boolean, units: { uptimeH: string; uptimeM: string; uptimeS: string }) {
  const h = Math.floor(seconds / 3600);
  const m = Math.floor(seconds / 60) % 60;
  if (coarse && seconds > 0 && seconds < 60) return `< 1${units.uptimeM}`;
  return [h && `${h}${units.uptimeH}`, (h || m) && `${m}${units.uptimeM}`,
    (!coarse || !seconds) && `${seconds % 60}${units.uptimeS}`].filter(Boolean).join(' ');
}

export function EngineUptime({ variant }: { variant: 'sidebar' | 'simple' | 'expert' }) {
  const clock = useContext(UptimeContext)!;
  const { seconds, coarse } = useUptime(clock);
  const { t } = useI18n();
  if (!seconds && variant !== 'expert') return null;
  const text = uptimeText(seconds, coarse, t.dashboard);
  if (variant === 'sidebar') {
    const h = Math.floor(seconds / 3600);
    const m = Math.floor(seconds / 60) % 60;
    const pad = (n: number) => String(n).padStart(2, '0');
    const time = coarse ? text : `${h > 0 ? `${h}:` : ''}${pad(m)}:${pad(seconds % 60)}`;
    return <><span>·</span><span className="text-ink4 normal-case">{time}</span></>;
  }
  return variant === 'simple' ? <span className="text-ink3 normal-case tracking-normal">{text}</span> : <>{text}</>;
}
