import { useEffect, useState } from "react";

/** The design size: the default window (tauri window config 1050×760). */
const BASE_W = 1050;
const BASE_H = 760;
const MIN_SCALE = 1;
const MAX_SCALE = 1.75;

function computeScale(): number {
  const s = Math.min(window.innerWidth / BASE_W, window.innerHeight / BASE_H);
  // Snap to 1/100 so tiny resize jitter does not re-layout every frame.
  return Math.round(Math.min(MAX_SCALE, Math.max(MIN_SCALE, s)) * 100) / 100;
}

/**
 * The whole interface is drawn in px at 1050×760. When the window grows
 * (resize or maximize), the UI scales up proportionally instead of
 * staying small in a sea of empty space. Below the base size it stays
 * at 1 and the layout's own fluid widths take over.
 */
export function useUiScale(): number {
  const [scale, setScale] = useState(computeScale);
  useEffect(() => {
    let raf = 0;
    const onResize = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => setScale(computeScale()));
    };
    window.addEventListener("resize", onResize);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("resize", onResize);
    };
  }, []);
  return scale;
}

/** Inline style for the app root: zoom, with the box shrunk to match. */
export function uiScaleStyle(scale: number): React.CSSProperties {
  if (scale === 1) return {};
  return {
    zoom: scale,
    width: `${100 / scale}vw`,
    height: `${100 / scale}vh`,
  } as React.CSSProperties;
}
