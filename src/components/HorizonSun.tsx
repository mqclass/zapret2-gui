import React, { useEffect, useRef, useState } from "react";
import { useReducedMotion } from '../utils/useReducedMotion';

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
 * and lit. Motion ends after the transition to avoid idle SVG repaints.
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
  const cy = HY - 34;
  const reduced = useReducedMotion();
  const [visible, setVisible] = useState(() => !document.hidden);
  useEffect(() => {
    const sync = () => setVisible(!document.hidden);
    document.addEventListener('visibilitychange', sync);
    return () => document.removeEventListener('visibilitychange', sync);
  }, []);
  const animateSky = visible && !reduced;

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
    <button
      type="button"
      onClick={onToggle}
      disabled={disabled}
      aria-label={label}
      title={label}
      aria-busy={busy}
      data-motion={animateSky}
      className="sun-switch relative block cursor-pointer disabled:cursor-wait"
      style={{ width: 174, height: H, transformOrigin: `50% ${(HY / H) * 100}%` }}
    >
      <svg aria-hidden width={W} height={H} viewBox={`0 0 ${W} ${H}`} className="absolute top-0 left-1/2 -translate-x-1/2 max-w-none overflow-visible pointer-events-none">
        <defs>
          <linearGradient id="sun-fill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" style={{ stopColor: "rgb(var(--disc-1, var(--sun-1)))" }} />
            <stop offset="70%" style={{ stopColor: "rgb(var(--disc-2, var(--sun-2)))" }} />
            <stop offset="100%" style={{ stopColor: "rgb(var(--sun-3))" }} />
          </linearGradient>
          <clipPath id="sky-clip">
            <rect x="-124" y="-170" width={W + 248} height={HY + 170} />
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
          {pulse > 0 && animateSky && (
            <circle key={pulse} className="sun-wave" cx={CX} cy={HY - 16} r={R} fill="none"
              stroke={sun()} vectorEffect="non-scaling-stroke" onAnimationEnd={() => setPulse(0)} />
          )}

          {/* Move one group instead of redrawing five separate SVG paths per frame. */}
          <g className="sun-disc" style={{ transform: `translateY(${on ? 0 : busy ? 16 : 28}px)` }}>
            {[R + 12, R + 26, R + 44].map((r, i) => (
              <circle key={r} className="sun-arc" cx={CX} cy={cy} r={on ? r + 2 : r}
                fill="none" stroke={sun()} strokeDasharray={i === 2 ? '2 6' : undefined}
                strokeDashoffset={on && i === 2 ? -16 : 0}
                opacity={on ? .55 - i * .15 : .25 - i * .07}
                style={{ animationDelay: `${i * .2}s` }} />
            ))}
            <circle cx={CX} cy={cy} r={R - .5} fill="none" stroke={sun(.75)} opacity={on ? 0 : 1} />
            <circle cx={CX} cy={cy} r={R} fill="url(#sun-fill)" opacity={on ? 1 : busy ? .5 : .24} />
          </g>
          <path className="sun-power" style={{ transform: `translateY(${on ? HY - 42 : HY - 25}px)` }}
            stroke={on ? 'rgb(var(--c-app))' : 'rgb(var(--sun-1))'} strokeWidth="2.3" fill="none"
            strokeLinecap="round" d="M150 -13 V-1 M143 -8 A11 11 0 1 0 157 -8" />
        </g>

        {/* Reflection settles after the sun has risen. */}
        {reflections.map((l, i) => {
          const period = l.dash[0] + l.dash[1];
          return (
            <line
              key={l.y}
              y1={l.y}
              y2={l.y}
              x1={CX - l.w / 2}
              x2={CX + l.w / 2}
              opacity={on ? .75 - i * .13 : 0}
              strokeDashoffset={on ? (i % 2 ? period : -period) : 0}
              strokeWidth={2}
              strokeDasharray={l.dash.join(" ")}
              style={{ stroke: sun(), transitionDelay: on ? `${.18 + i * .055}s, 0s` : '0s' }}
            />
          );
        })}
      </svg>
    </button>
  );
};
