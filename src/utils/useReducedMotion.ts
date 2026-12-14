import { useSyncExternalStore } from 'react';

// The Motion hook snapshots the setting at mount. Long-lived dashboard
// components also need changes made while the application is in the tray.
const media = window.matchMedia('(prefers-reduced-motion: reduce)');
const read = () => media.matches;
function subscribe(update: () => void) {
  media.addEventListener('change', update);
  return () => media.removeEventListener('change', update);
}

export function useReducedMotion() {
  return useSyncExternalStore(subscribe, read);
}
