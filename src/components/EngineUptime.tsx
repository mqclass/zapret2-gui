import React, { useContext, useSyncExternalStore } from 'react';
import { useI18n } from '../i18n';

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

export function EngineUptime({ variant }: { variant: 'sidebar' | 'simple' | 'expert' }) {
  const clock = useContext(UptimeContext)!;
  const seconds = useSyncExternalStore(clock.subscribe, clock.read);
  const { t } = useI18n();
  if (!seconds && variant !== 'expert') return null;
  const h = Math.floor(seconds / 3600);
  const m = Math.floor(seconds / 60) % 60;
  const s = seconds % 60;
  if (variant === 'sidebar') {
    const pad = (n: number) => String(n).padStart(2, '0');
    return <><span>·</span><span className="text-ink4 normal-case">{h > 0 && `${h}:`}{pad(m)}:{pad(s)}</span></>;
  }
  const { uptimeH, uptimeM, uptimeS } = t.dashboard;
  const text = `${h ? `${h}${uptimeH} ` : ''}${h || m ? `${m}${uptimeM} ` : ''}${s}${uptimeS}`;
  return variant === 'simple' ? <span className="text-ink3 normal-case tracking-normal">{text}</span> : <>{text}</>;
}
