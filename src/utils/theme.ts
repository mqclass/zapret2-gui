/**
 * Theme system.
 *
 * A theme owns the whole palette: surfaces, ink, accent family, the dawn
 * glows and the sun disc gradient. It lives on <html data-theme="…"> and
 * every token in index.css is scoped by it. The accent picker (accent.ts)
 * still layers inline overrides on top; picking a theme clears them so
 * the theme shows as designed.
 *
 * Stored in localStorage only (like the expert-mode flag): it is a pure
 * frontend preference and needs no backend contract change.
 */
import { createContext, useContext } from "react";

export type ThemeId = "dawn" | "dusk" | "aurora" | "ocean" | "sakura" | "graphite" | "mist" | "daylight";

export interface ThemeDef {
  id: ThemeId;
  /** Accent fill as #RRGGBB: what the accent picker treats as "default". */
  fill: string;
  /** Preview swatch: background, two sky stops and the sun gradient. */
  preview: { bg: string; sky: string; sun: [string, string, string] };
}

export const THEMES: ThemeDef[] = [
  { id: "dawn", fill: "#EA580C", preview: { bg: "#050403", sky: "#3a1406", sun: ["#fde68a", "#f97316", "#e2342a"] } },
  { id: "dusk", fill: "#A855F7", preview: { bg: "#07050b", sky: "#2a0f3a", sun: ["#fbcfe8", "#c084fc", "#7c3aed"] } },
  { id: "aurora", fill: "#10B981", preview: { bg: "#03070a", sky: "#062a26", sun: ["#d9f99d", "#34d399", "#0891b2"] } },
  { id: "ocean", fill: "#0EA5E9", preview: { bg: "#03060b", sky: "#0a2140", sun: ["#e0f2fe", "#38bdf8", "#2563eb"] } },
  { id: "sakura", fill: "#EC4899", preview: { bg: "#080507", sky: "#3a0f24", sun: ["#ffe4e6", "#f9a8d4", "#db2777"] } },
  { id: "graphite", fill: "#E5E5E5", preview: { bg: "#050505", sky: "#1c1c1c", sun: ["#ffffff", "#d4d4d4", "#737373"] } },
  { id: "mist", fill: "#245577", preview: { bg: "#d9e1e8", sky: "#aec9da", sun: ["#fff7d1", "#ffb761", "#dc693e"] } },
  { id: "daylight", fill: "#9D3D0B", preview: { bg: "#fbf7ef", sky: "#f6cdaa", sun: ["#fff6aa", "#ff9b35", "#dd4a21"] } },
];

export const DEFAULT_THEME: ThemeId = "dawn";
const THEME_STORAGE_KEY = "zapret2.theme";

export function isThemeId(v: unknown): v is ThemeId {
  return typeof v === "string" && THEMES.some((t) => t.id === v);
}

export function readStoredTheme(): ThemeId {
  try {
    const v = localStorage.getItem(THEME_STORAGE_KEY);
    return isThemeId(v) ? v : DEFAULT_THEME;
  } catch {
    return DEFAULT_THEME;
  }
}

let themeFrame = 0;

// Commit the palette in one paint. Animating every descendant's colors
// kept the whole WebView repainting for 650ms on every theme change.
export function applyTheme(id: ThemeId, animate = false): void {
  const root = document.documentElement;
  if (animate && root.dataset.theme !== id) {
    root.classList.add('theme-switch');
    cancelAnimationFrame(themeFrame);
    themeFrame = requestAnimationFrame(() => {
      themeFrame = requestAnimationFrame(() => root.classList.remove('theme-switch'));
    });
  }
  root.dataset.theme = id;
  try {
    localStorage.setItem(THEME_STORAGE_KEY, id);
  } catch {
    /* storage unavailable: theme only lasts this session */
  }
}

/** Accent fill of the theme currently on <html>. */
export function currentThemeFill(): string {
  const id = document.documentElement.dataset.theme;
  return (THEMES.find((t) => t.id === id) ?? THEMES[0]).fill;
}

export interface ThemeContextValue {
  theme: ThemeId;
  setTheme: (id: ThemeId) => void;
}

export const ThemeContext = createContext<ThemeContextValue>({
  theme: DEFAULT_THEME,
  setTheme: () => {},
});

export const useTheme = () => useContext(ThemeContext);
