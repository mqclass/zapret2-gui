import type { Target } from './ExpertLayout';

const marks = {
  youtube: <><rect x="2" y="5" width="20" height="14" rx="4"/><path fill="currentColor" stroke="none" d="M10 8.5v7l6-3.5z"/></>,
  discord: <><path d="M9 6 8 4.5 5 5.6C3 9 2 13 2 16.7l4.5 2.6 1.8-2.4m6.7-11 1-1.4 3 1.1c2 3.4 3 7.4 3 11.1l-4.5 2.6-1.8-2.4M7 6.8a16 16 0 0 1 10 0M6 16q6 3 12 0"/><path d="M8.5 11.5v1m7-1v1" strokeWidth="3"/></>,
  discord_voice: <><rect x="3" y="4" width="18" height="16" rx="3"/><circle cx="8" cy="9" r="1.5"/><path d="m4 18 5-5 3 3 5-6 4 5"/></>,
  telegram: <path d="m2 11 19-8-3 18-7-5-3 3v-5l9-7-10 6z"/>,
  twitter: <path d="M3 3h5l13 18h-5zM4 21l6.8-8M14 10l6-7"/>,
  cloudflare: <path d="M2 17h19a4 4 0 0 0-4.6-5.5A6.5 6.5 0 0 0 4 10m-2 3h11m-5 7h10"/>,
};

export function ServiceIcon({ id, size = 16 }: { id: Target; size?: number }) {
  return <svg aria-hidden="true" viewBox="0 0 24 24" width={size} height={size} fill="none"
    stroke="currentColor" strokeLinejoin="round" strokeLinecap="round" strokeWidth={1.8}
    className="shrink-0 text-sun2">{marks[id]}</svg>;
}
