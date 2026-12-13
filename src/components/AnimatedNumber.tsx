import React, { useEffect, useRef } from "react";
import { animate, useReducedMotion } from "framer-motion";

/**
 * A number that rolls to its new value instead of jumping
 * (ping readings, counters). Renders a plain span; formatting is integer.
 */
export const AnimatedNumber: React.FC<{ value: number; duration?: number; className?: string }> = ({
  value,
  duration = 0.8,
  className,
}) => {
  const ref = useRef<HTMLSpanElement>(null);
  // Start from 0 so readings roll up when the screen first appears.
  const from = useRef(0);
  const reduce = useReducedMotion();

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (reduce) {
      el.textContent = String(Math.round(value));
      from.current = value;
      return;
    }
    const controls = animate(from.current, value, {
      duration,
      ease: [0.22, 1, 0.36, 1],
      onUpdate: (v) => {
        el.textContent = String(Math.round(v));
      },
    });
    from.current = value;
    return () => controls.stop();
  }, [value, duration, reduce]);

  return (
    <span ref={ref} className={className}>
      {Math.round(from.current)}
    </span>
  );
};
