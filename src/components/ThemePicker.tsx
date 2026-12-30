import React from "react";
import { useI18n } from "../i18n";
import { THEMES, useTheme } from "../utils/theme";
import { ThemeSwatch } from "./ThemeSwatch";
import { invoke } from '@tauri-apps/api/core';
import { setSoftwarePreference, softwareAtLaunch, useSoftwarePreference } from '../utils/useReducedMotion';

/** Settings card with small sunrise landscapes. */
export const ThemePicker: React.FC<{ className?: string; style?: React.CSSProperties }> = ({
  className = "",
  style,
}) => {
  const { t } = useI18n();
  const { theme, setTheme } = useTheme();
  const [slate, setSlate] = React.useState(() => document.documentElement.dataset.design === "v2");
  const [saveFailed, setSaveFailed] = React.useState(false);
  const software = useSoftwarePreference();
  const [savingGpu, setSavingGpu] = React.useState(false);
  const [gpuError, setGpuError] = React.useState(false);
  async function toggleGpu() {
    setSavingGpu(true);
    setGpuError(false);
    try {
      const saved = await invoke<boolean>('set_software_rendering', { enable: !software });
      if (saved !== !software) throw new Error('Failed to save renderer');
      setSoftwarePreference(saved);
    } catch { setGpuError(true); }
    finally { setSavingGpu(false); }
  }
  function toggleDesign() {
    const design = slate ? "classic" : "v2";
    document.documentElement.dataset.design = design;
    setSlate(!slate);
    try {
      localStorage.setItem("zapret.design", design);
      const url = new URL(location.href);
      if (url.searchParams.has("design")) {
        url.searchParams.delete("design");
        history.replaceState(history.state, "", url);
      }
      setSaveFailed(false);
    } catch {
      setSaveFailed(true);
    }
  }
  const label = (k: string) => (t.theme as Record<string, string>)[k] ?? k;

  return (
    <div className={`theme-picker t-card p-4 ${className}`} style={style}>
      <div className="space-y-1">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="t-section-title">{t.theme.title}</h3>
          <button type="button" role="switch" aria-checked={slate} onClick={toggleDesign}
            className="flex cursor-pointer items-center gap-2 text-xs font-medium text-ink2 hover:text-ink">
            {t.settingsTab.designPreview}
            <span className={`w-8 rounded-full p-1 ${slate ? "bg-accent-fill" : "bg-ink5"}`}>
              <span className={`block h-3 w-3 rounded-full bg-white transition-transform ${slate ? "translate-x-3" : ""}`} />
            </span>
          </button>
        </div>
        {saveFailed && <p role="status" className="text-xs text-amber-300">{t.expert.storageError}</p>}
        <p className="text-xs text-ink3">{t.theme.desc}</p>
      </div>
      {(softwareAtLaunch != null || import.meta.env.MODE === 'demo') && (
        <div className="mt-3 border-t border-line pt-3 text-xs">
          <label className="flex items-center gap-2 font-medium text-ink2 cursor-pointer">
            <input type="checkbox" checked={software} disabled={savingGpu} onChange={toggleGpu}
              className="accent-accent" aria-describedby="gpu-mode-info"/>
            {t.settingsTab.lowGpu}
          </label>
          <p className="mt-1 text-ink3" id="gpu-mode-info">{t.settingsTab.lowGpuHint}</p>
          <p role="status" className="text-amber-300">{gpuError ? t.expert.storageError
            : software !== (softwareAtLaunch ?? false) ? t.settingsTab.lowGpuRestart : ''}</p>
        </div>
      )}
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
