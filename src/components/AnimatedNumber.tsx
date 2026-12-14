import React, { useEffect, useRef } from "react";
import { animate } from "framer-motion";
import { useReducedMotion } from '../utils/useReducedMotion';

/**
 * A number that rolls to its new value instead of jumping
 * (ping readings, counters). Renders a plain span; formatting is integer.
 */
export const AnimatedNumber: React.FC<{ value: number; duration?: number; className?: string }> = ({
  value,
  duration = 0.25,
  className,
}) => {
  const ref = useRef<HTMLSpanElement>(null);
  const from = useRef(value);
  const reduce = useReducedMotion();

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (from.current === value) return;
    if (reduce || document.hidden) {
      el.textContent = String(Math.round(value));
      from.current = value;
      return;
    }
    const controls = animate(from.current, value, {
      duration,
      ease: [0.22, 1, 0.36, 1],
      onUpdate: (v) => {
        from.current = v;
        const text = String(Math.round(v));
        if (el.textContent !== text) el.textContent = text;
      },
    });
    return () => controls.stop();
  }, [value, duration, reduce]);

  return (
    <span ref={ref} className={className}>
      {Math.round(from.current)}
    </span>
  );
};
