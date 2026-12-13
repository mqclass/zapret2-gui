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
    <div className={`t-card p-5 ${className}`} style={style}>
      <div className="space-y-1">
        <h3 className="t-section-title">{t.theme.title}</h3>
        <p className="text-[11px] text-ink4">{t.theme.desc}</p>
      </div>
      <div className="mt-4 grid grid-cols-3 lg:grid-cols-6 gap-3">
        {THEMES.map((def) => {
          const sel = def.id === theme;
          return (
            <button
              key={def.id}
              type="button"
              onClick={() => setTheme(def.id)}
              aria-pressed={sel}
              className="group min-w-0 text-left cursor-pointer"
            >
              <ThemeSwatch
                def={def}
                risen={sel}
                className={`h-16 w-full rounded-[5px] transition-all ${
                  sel ? "outline outline-1 outline-offset-2 outline-ink3" : "opacity-70 group-hover:opacity-100"
                }`}
              />
              <div className={`mt-2.5 text-[12.5px] ${sel ? "text-ink" : "text-ink3 group-hover:text-ink2"}`}>
                {label(def.id)}
              </div>
              <div className="text-[10.5px] text-ink5 truncate">{label(`${def.id}Desc`)}</div>
            </button>
          );
        })}
      </div>
    </div>
  );
};
