import React, { useEffect, useRef, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { Power, Loader2, ShieldCheck } from "lucide-react";

export type OrbState = "idle" | "connecting" | "connected";

interface HeroOrbProps {
  state: OrbState;
  onToggle: () => void;
  disabled?: boolean;
  label: string;
  /** Smaller disc for dense layouts (simple-view hero); default size unchanged. */
  compact?: boolean;
  /** Hide the caption under the disc (the host shows its own). */
  hideLabel?: boolean;
}

/**
 * The sun: the app's primary control.
 *
 * Off = night (dark glass disc, faint warm rim, a slow ring as a sign of
 * life). Connecting = dawn (a bright ring chases around the rim).
 * On = sunrise (the disc crossfades into a radiant sun in the theme's
 * colors, a halo breathes, rays turn slowly, one shockwave on rise).
 * Every color comes from the theme's --sun-* tokens.
 */
export const HeroOrb: React.FC<HeroOrbProps> = React.memo(
  ({ state, onToggle, disabled, label, compact = false, hideLabel = false }) => {
    const [shockKey, setShockKey] = useState(0);
    const prevState = useRef<OrbState>(state);

    useEffect(() => {
      if (prevState.current !== "connected" && state === "connected") {
        setShockKey((k) => k + 1);
      }
      prevState.current = state;
    }, [state]);

    const on = state === "connected";
    const iconClass = compact ? "h-9 w-9" : "h-11 w-11";
    const icon =
      state === "connecting" ? (
        <Loader2 className={`${iconClass} animate-spin text-ink2`} strokeWidth={1.6} />
      ) : on ? (
        <ShieldCheck className={`${iconClass} text-black/70 drop-shadow-[0_1px_0_rgba(255,255,255,0.35)]`} strokeWidth={1.75} />
      ) : (
        <Power className={`${iconClass} text-ink2`} strokeWidth={1.6} />
      );

    return (
      <div className={`flex flex-col items-center ${compact ? "gap-3" : "gap-4"}`}>
        <motion.button
          type="button"
          onClick={() => onToggle()}
          disabled={disabled}
          whileTap={{ scale: 0.93 }}
          whileHover={{ scale: 1.035 }}
          transition={{ type: "spring", stiffness: 380, damping: 26, mass: 0.8 }}
          className={`sun ${on ? "sun-on" : ""} group relative ${
            compact ? "h-32 w-32" : "h-40 w-40 md:h-44 md:w-44"
          } disabled:cursor-not-allowed cursor-pointer`}
          aria-label={label}
          title={label}
        >
          <span className="sun-halo" />
          <span className="sun-rays" />
          {on && shockKey > 0 && <span key={shockKey} className="orb-shockwave" />}
          {state === "connecting" && <span className="sun-ring" />}
          {state === "idle" && <span className="sun-ring-idle" />}
          <span className="sun-disc">
            <span className="sun-disc-night" />
            <span className="sun-disc-day" />
            <span className="absolute inset-0 flex items-center justify-center">
              <AnimatePresence initial={false}>
                <motion.span
                  key={state}
                  initial={{ opacity: 0, scale: 0.55, rotate: -30 }}
                  animate={{ opacity: 1, scale: 1, rotate: 0 }}
                  exit={{ opacity: 0, scale: 0.55, rotate: 30 }}
                  transition={{ duration: 0.22, ease: [0.22, 1, 0.36, 1] }}
                  className="absolute inset-0 flex items-center justify-center"
                >
                  {icon}
                </motion.span>
              </AnimatePresence>
            </span>
          </span>
        </motion.button>
        {!hideLabel && (
          <span className="t-eyebrow !text-ink3 !tracking-[0.22em]">{label}</span>
        )}
      </div>
    );
  }
);
