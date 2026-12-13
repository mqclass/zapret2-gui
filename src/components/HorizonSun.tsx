import React, { useEffect, useRef, useState } from "react";
import { motion, AnimatePresence, useReducedMotion } from "framer-motion";

interface HorizonSunProps {
  on: boolean;
  busy: boolean;
  disabled?: boolean;
  label: string;
  onToggle: () => void;
}

/**
 * The main switch drawn like a print: a crisp disc cut clean by the
 * horizon, thin arcs above it, its reflection as broken lines on the
 * water below. Off = a dim disc at the horizon. On = risen,
 * and alive: the arcs breathe, the outer arc turns, the water shimmers.
 * The moment it rises a single ring rolls out across the sky.
 * All colors come from the theme's --sun-* tokens.
 */
const W = 300;
const H = 176;
const HY = 120; // horizon y inside the drawing
const CX = W / 2;
const R = 52;

const sun = (a = 1) => `rgb(var(--sun-2) / ${a})`;

export const HorizonSun: React.FC<HorizonSunProps> = ({ on, busy, disabled, label, onToggle }) => {
  const cy = on ? HY - 34 : busy ? HY - 18 : HY - 6;
  const reduced = useReducedMotion();
  const [visible, setVisible] = useState(() => !document.hidden);
  useEffect(() => {
    const sync = () => setVisible(!document.hidden);
    document.addEventListener('visibilitychange', sync);
    return () => document.removeEventListener('visibilitychange', sync);
  }, []);
  const animateSky = visible && !reduced;
  const spring = { type: "spring" as const, stiffness: 70, damping: 16, mass: 1 };

  // A ring rolls out once each time the sun rises (not on first paint).
  const [pulse, setPulse] = useState(0);
  const wasOn = useRef(on);
  useEffect(() => {
    if (on && !wasOn.current && animateSky) setPulse((p) => p + 1);
    if (!animateSky || !on) setPulse(0);
    wasOn.current = on;
  }, [on, animateSky]);

  const reflections = [
    { y: HY + 9, w: 118, dash: [18, 4] },
    { y: HY + 17, w: 90, dash: [10, 5] },
    { y: HY + 25, w: 64, dash: [18, 4] },
    { y: HY + 33, w: 36, dash: [10, 5] },
    { y: HY + 41, w: 20, dash: [18, 4] },
  ];

  return (
    <motion.button
      type="button"
      onClick={onToggle}
      disabled={disabled}
      aria-label={label}
      title={label}
      whileHover={disabled ? undefined : { scale: 1.015 }}
      whileTap={disabled ? undefined : { scale: 0.975 }}
      transition={{ type: "spring", stiffness: 400, damping: 25 }}
      className="group relative block rounded-full cursor-pointer disabled:cursor-wait"
      style={{ width: W, height: H, transformOrigin: `50% ${(HY / H) * 100}%` }}
    >
      <svg width={W} height={H} viewBox={`0 0 ${W} ${H}`} className="overflow-visible">
        <defs>
          <linearGradient id="sun-fill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" style={{ stopColor: "rgb(var(--sun-1))" }} />
            <stop offset="70%" style={{ stopColor: "rgb(var(--sun-2))" }} />
            <stop offset="100%" style={{ stopColor: "rgb(var(--sun-3))" }} />
          </linearGradient>
          <clipPath id="sky-clip">
            <rect x="-400" y="-400" width={W + 800} height={HY + 400} />
          </clipPath>
        </defs>

        <g clipPath="url(#sky-clip)">
          <defs>
            <radialGradient id="sun-halo">
              <stop stopColor={sun()} stopOpacity="0.28" />
              <stop offset="1" stopColor={sun()} stopOpacity="0" />
            </radialGradient>
          </defs>
          <ellipse cx={CX} cy={HY} rx="170" ry="130" fill="url(#sun-halo)" opacity={on ? 1 : 0.65} />
          {/* sunrise ring: rolls out once */}
          <AnimatePresence>
            {pulse > 0 && (
              <motion.circle
                key={pulse}
                cx={CX}
                cy={HY - 16}
                fill="none"
                strokeWidth={1}
                style={{ stroke: sun(1) }}
                initial={{ r: R, opacity: 0.7 }}
                animate={{ r: R + 220, opacity: 0 }}
                transition={{ duration: 2.2, ease: [0.16, 1, 0.3, 1] }}
                onAnimationComplete={() => setPulse(0)}
              />
            )}
          </AnimatePresence>

          {/* arcs above the sun */}
          {[R + 12, R + 26, R + 44].map((r, i) => (
            <motion.circle
              key={r}
              cx={CX}
              fill="none"
              strokeWidth={1}
              strokeDasharray={i === 2 ? "2 6" : undefined}
              initial={false}
              animate={{
                cy,
                r: on && animateSky ? [r, r + 2.5, r] : r,
                opacity: on ? 0.55 - i * 0.15 : busy && animateSky ? [0.1, 0.35, 0.1] : 0.25 - i * 0.07,
                strokeDashoffset: on && animateSky && i === 2 ? [0, -64] : 0,
              }}
              transition={{
                cy: spring,
                r: on && animateSky ? { duration: 4.5, repeat: Infinity, ease: "easeInOut", delay: i * 0.6 } : { duration: 0.6 },
                opacity: busy && animateSky
                  ? { duration: 1.4, repeat: Infinity, delay: i * 0.2 }
                  : { duration: 0.8, delay: on ? 0.4 + i * 0.12 : 0 },
                strokeDashoffset: on && animateSky && i === 2 ? { duration: 6, repeat: Infinity, ease: "linear" } : { duration: 0 },
              }}
              style={{ stroke: sun(1) }}
            />
          ))}

          {/* outline (the set sun) */}
          <motion.circle
            cx={CX}
            r={R - 0.5}
            fill="none"
            strokeWidth={1}
            initial={false}
            animate={{ cy, opacity: on ? 0 : 1 }}
            transition={{ cy: spring, opacity: { duration: 0.6 } }}
            className="transition-[stroke] duration-300"
            style={{ stroke: "rgb(var(--sun-2) / 0.75)" }}
          />
          {/* filled disc (the risen sun) */}
          <motion.circle
            cx={CX}
            r={R}
            fill="url(#sun-fill)"
            initial={false}
            animate={{ cy, opacity: on ? 1 : busy ? 0.45 : 0.14 }}
            transition={{ cy: spring, opacity: { duration: 0.9 } }}
          />
          <motion.g initial={false} animate={{ y: on ? HY - 42 : HY - 25 }} transition={spring}
            stroke={on ? 'rgb(var(--c-app))' : 'rgb(var(--sun-1))'} strokeWidth="2.3" fill="none" strokeLinecap="round">
            <path d="M150 -13 V-1 M143 -8 A11 11 0 1 0 157 -8" />
          </motion.g>
        </g>

        {/* reflection on the water: lines unroll, then keep shimmering */}
        {reflections.map((l, i) => {
          const period = l.dash[0] + l.dash[1];
          return (
            <motion.line
              key={l.y}
              y1={l.y}
              y2={l.y}
              initial={false}
              animate={{
                x1: CX - l.w / 2,
                x2: CX + l.w / 2,
                opacity: on ? 0.75 - i * 0.13 : 0,
                strokeDashoffset: on && animateSky ? (i % 2 ? [0, period * 2] : [0, -period * 2]) : 0,
              }}
              transition={{
                x1: { duration: 0.9, delay: on ? 0.5 + i * 0.08 : 0, ease: [0.22, 1, 0.36, 1] },
                x2: { duration: 0.9, delay: on ? 0.5 + i * 0.08 : 0, ease: [0.22, 1, 0.36, 1] },
                opacity: { duration: 0.9, delay: on ? 0.5 + i * 0.08 : 0 },
                strokeDashoffset: on && animateSky ? { duration: 3 + i * 0.7, repeat: Infinity, ease: "linear" } : { duration: 0 },
              }}
              strokeWidth={2}
              strokeDasharray={l.dash.join(" ")}
              style={{ stroke: sun(1) }}
            />
          );
        })}
      </svg>
    </motion.button>
  );
};
