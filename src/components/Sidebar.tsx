import React from "react";
import { motion } from "framer-motion";
import { House, Layers, Globe2, Activity, Settings } from "lucide-react";
import { handleTitleMouseDown } from "../utils/windowDrag";
import { useI18n } from "../i18n";
import { SupervisorState, SplitTunnelMode } from "../types";

export type NavTab =
  | "dashboard"
  | "presets"
  | "dns"
  | "diagnostics"
  | "settings";

export const NAV_ORDER: NavTab[] = ["dashboard", "presets", "dns", "diagnostics", "settings"];

interface SidebarProps {
  activeTab: NavTab;
  onTabChange: (tab: NavTab) => void;
  state: SupervisorState;
  splitTunnelMode: SplitTunnelMode;
  isElevated: boolean;
  expertMode: boolean;
  onExpertModeChange: (expert: boolean) => void;
  uptimeSecs?: number;
}

function formatClock(secs: number): string {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

/**
 * Sidebar: a quiet column of words. No icons, no tiles, no cards:
 * the active screen is the bright word with a thin sun-colored mark.
 * The status at the bottom answers the only question that matters.
 */
export const Sidebar: React.FC<SidebarProps> = React.memo(
  ({ activeTab, onTabChange, state, splitTunnelMode, expertMode, onExpertModeChange, uptimeSecs = 0 }) => {
    const { t } = useI18n();
    const isRunning = state === "running";
    const isBusy = state === "starting" || state === "stopping";

    const navItems: { id: NavTab; label: string; icon: typeof House }[] = [
      { id: "dashboard", label: t.nav.dashboard, icon: House },
      { id: "presets", label: t.nav.presets, icon: Layers },
      { id: "dns", label: t.nav.dns, icon: Globe2 },
      { id: "diagnostics", label: t.nav.diagnostics, icon: Activity },
      { id: "settings", label: t.nav.settings, icon: Settings },
    ];

    const modeText =
      splitTunnelMode === "game_mode"
        ? t.sidebar.modeGame
        : splitTunnelMode === "strict"
        ? t.sidebar.modeStrict
        : t.sidebar.modeFull;

    return (
      <aside className="w-[212px] shrink-0 flex flex-col border-r border-line bg-sidebar/60 select-none">
        {/* Wordmark (drag handle), aligned with the top bar height */}
        <div
          onMouseDown={handleTitleMouseDown}
          className="h-[56px] shrink-0 flex items-center px-6 cursor-default"
        >
          <span className="font-brand text-[15px] font-medium tracking-[-0.04em] text-ink">
            zapret
            <span className="text-sun2">2</span>
          </span>
        </div>

        <nav className="flex-1 px-3 pt-4 space-y-1 overflow-y-auto no-scrollbar">
          {navItems.map(({ id, label, icon: Icon }, i) => {
            const isActive = activeTab === id;
            return (
              <button
                key={id}
                aria-current={isActive ? "page" : undefined}
                onClick={() => onTabChange(id)}
                title={`Ctrl+${i + 1}`}
                className={`group relative flex w-full items-center justify-between rounded-[5px] px-3 py-[9px] text-left text-[13px] transition-colors duration-200 cursor-pointer ${
                  isActive ? "text-ink bg-sun2/10" : "text-ink3 hover:text-ink hover:bg-white/[0.04]"
                }`}
              >
                {isActive && (
                  <motion.span
                    layoutId="nav-mark"
                    className="absolute left-0 top-1/2 -mt-[7px] h-[14px] w-[2px] bg-sun2"
                    transition={{ type: "spring", stiffness: 500, damping: 38 }}
                  />
                )}
                <span
                  className={`flex items-center gap-2.5 transition-transform duration-300 ease-[cubic-bezier(0.22,1,0.36,1)] ${
                    isActive ? "font-medium" : "group-hover:translate-x-[3px]"
                  }`}
                >
                  <Icon aria-hidden size={16} strokeWidth={1.7} className={`shrink-0 ${isActive ? "text-sun2" : "text-ink4"}`} />
                  {label}
                </span>
                {id === "dashboard" && (
                  <span
                    className={`h-[5px] w-[5px] rounded-full ${
                      isRunning ? "bg-sun2" : isBusy ? "bg-ink3 animate-pulse" : "bg-transparent"
                    }`}
                  />
                )}
              </button>
            );
          })}
        </nav>

        <div className="px-6 pb-5 pt-4 border-t border-line space-y-4">
          {/* Status */}
          <button
            type="button"
            onClick={() => onTabChange("dashboard")}
            className="block w-full text-left cursor-pointer group"
          >
            <div className="flex items-center gap-2">
              <span className="relative flex h-[6px] w-[6px]">
                {isRunning && (
                  <span className="absolute inset-0 rounded-full bg-sun2 opacity-60 animate-[status-ping_2.4s_cubic-bezier(0,0,0.2,1)_infinite]" />
                )}
                <span
                  className={`relative h-[6px] w-[6px] rounded-full transition-colors duration-700 ${
                    isRunning ? "bg-sun2" : isBusy ? "bg-ink3 animate-pulse" : "bg-ink5"
                  }`}
                />
              </span>
              <span className="text-[12px] text-ink2 group-hover:text-ink transition-colors">
                {isRunning ? t.theme.statusOn : isBusy ? t.theme.statusBusy : t.theme.statusOff}
              </span>
            </div>
            <div className="mt-1.5 pl-[14px] flex items-center gap-2 font-mono text-[9.5px] uppercase tracking-[0.1em] text-ink5">
              <span>{modeText}</span>
              {isRunning && uptimeSecs > 0 && (
                <>
                  <span>·</span>
                  <span className="text-ink4 normal-case">{formatClock(uptimeSecs)}</span>
                </>
              )}
            </div>
          </button>

          {/* Expert switch */}
          <button
            type="button"
            onClick={() => onExpertModeChange(!expertMode)}
            className="flex w-full items-center justify-between text-[12px] text-ink4 hover:text-ink2 transition-colors cursor-pointer"
            aria-pressed={expertMode}
          >
            <span>{t.nav.expertView}</span>
            <span
              className={`relative h-[14px] w-[24px] rounded-full border transition-colors ${
                expertMode ? "border-ink2 bg-ink2" : "border-ink5"
              }`}
            >
              <motion.span
                layout
                transition={{ type: "spring", stiffness: 700, damping: 40 }}
                className={`absolute top-[2px] h-[8px] w-[8px] rounded-full ${
                  expertMode ? "right-[2px] bg-app" : "left-[2px] bg-ink4"
                }`}
              />
            </span>
          </button>
        </div>
      </aside>
    );
  }
);
