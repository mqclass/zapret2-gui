import React from "react";
import { useI18n } from "../i18n";
import { THEMES, useTheme } from "../utils/theme";
import { ThemeSwatch } from "./ThemeSwatch";

/** Settings card: the six themes as small sunrise landscapes. */
export const ThemePicker: React.FC<{ className?: string; style?: React.CSSProperties }> = ({
  className = "",
  style,
}) => {
  const { t } = useI18n();
  const { theme, setTheme } = useTheme();
  const label = (k: string) => (t.theme as Record<string, string>)[k] ?? k;

  return (
    <div className={`theme-picker t-card p-4 ${className}`} style={style}>
      <div className="space-y-1">
        <h3 className="t-section-title">{t.theme.title}</h3>
        <p className="text-xs text-ink3">{t.theme.desc}</p>
      </div>
      <div className="theme-options mt-4 grid gap-3" role="group" aria-label={t.theme.title}>
        {THEMES.map((def) => {
          const sel = def.id === theme;
          return (
            <button
              key={def.id}
              type="button"
              onClick={() => setTheme(def.id)}
              aria-pressed={sel}
              className="group flex min-w-0 flex-col items-start text-left cursor-pointer"
            >
              <ThemeSwatch
                def={def}
                risen={sel}
                className={`aspect-[1.95] w-full rounded-panel transition-opacity ${
                  sel ? "outline outline-2 outline-offset-2 outline-sun2" : "opacity-80 group-hover:opacity-100"
                }`}
              />
              <span className={`mt-2.5 text-[12.5px] font-medium ${sel ? "text-sun2" : "text-ink2 group-hover:text-ink"}`}>
                {label(def.id)}
              </span>
              <span className="text-[11px] leading-snug text-ink4">{label(`${def.id}Desc`)}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
};
