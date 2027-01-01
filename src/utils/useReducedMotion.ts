import { useSyncExternalStore } from 'react';

// The Motion hook snapshots the setting at mount. Long-lived dashboard
// components also need changes made while the application is in the tray.
const media = window.matchMedia('(prefers-reduced-motion: reduce)');
declare global {
  interface Window { __Z2_SOFTWARE_RENDERING__?: boolean }
}

// WebView2 reads its GPU flags only once, but we can reduce visual work immediately.
export const softwareAtLaunch = window.__Z2_SOFTWARE_RENDERING__;
let requested = softwareAtLaunch ?? false;
const listeners = new Set<() => void>();
const readSoftware = () => requested;
const read = () => requested || media.matches;
export function setSoftwarePreference(value: boolean) {
  if (value === requested) return;
  requested = value;
  document.documentElement.toggleAttribute('data-low-gpu', value);
  listeners.forEach(update => update());
}
if (requested) document.documentElement.toggleAttribute('data-low-gpu', true);

function subscribe(update: () => void) {
  listeners.add(update);
  media.addEventListener('change', update);
  return () => {
    listeners.delete(update);
    media.removeEventListener('change', update);
  };
}

export function useSoftwarePreference() {
  return useSyncExternalStore(subscribe, readSoftware);
}

export function useReducedMotion() {
  return useSyncExternalStore(subscribe, read);
}
