import React from "react";
import { motion } from "framer-motion";
import { House, Layers, Globe2, Activity, Settings, SlidersHorizontal, Send } from "lucide-react";
import { handleTitleMouseDown } from "../utils/windowDrag";
import { useI18n } from "../i18n";
import { SupervisorState, SplitTunnelMode } from "../types";
import { EngineUptime } from './EngineUptime';
import { SupportButton } from './SupportButton';

export const NAV_ORDER = ["dashboard", "presets", "dns", "telegram", "diagnostics", "settings"] as const;
export type NavTab = typeof NAV_ORDER[number];

interface SidebarProps {
  activeTab: NavTab;
  onTabChange: (tab: NavTab) => void;
  state: SupervisorState;
  serviceUnavailable: boolean;
  splitTunnelMode: SplitTunnelMode | null;
  isElevated: boolean;
  expertMode: boolean;
  onExpertModeChange: (expert: boolean) => void;
}

export const Sidebar: React.FC<SidebarProps> = React.memo(
  ({ activeTab, onTabChange, state, serviceUnavailable, splitTunnelMode, expertMode, onExpertModeChange }) => {
    const { t } = useI18n();
    const isRunning = state === "running";
    const isBusy = state === "starting" || state === "stopping";

    const navItems: { id: NavTab; label: string; icon: typeof House }[] = [
      { id: "dashboard", label: t.nav.dashboard, icon: House },
      { id: "presets", label: t.nav.presets, icon: Layers },
      { id: "dns", label: t.nav.dns, icon: Globe2 },
      { id: "telegram", label: "Telegram", icon: Send },
      { id: "diagnostics", label: t.nav.diagnostics, icon: Activity },
      { id: "settings", label: t.nav.settings, icon: Settings },
    ];

    const modeText =
      splitTunnelMode === "game_mode"
        ? t.sidebar.modeGame
        : splitTunnelMode === "strict"
        ? t.sidebar.modeStrict
        : splitTunnelMode === 'full' ? t.sidebar.modeFull : null;

    return (
      <aside className="w-[212px] max-[850px]:w-[184px] shrink-0 flex flex-col border-r border-line bg-sidebar select-none">
        {/* Wordmark (drag handle), aligned with the top bar height */}
        <div
          onMouseDown={handleTitleMouseDown}
          title={t.header.dragHint}
          className="h-[56px] shrink-0 flex items-center gap-2.5 px-6 cursor-grab active:cursor-grabbing border-b border-line"
        >
          <svg aria-hidden="true" width="27" height="24" viewBox="0 0 28 24" className="text-sun2" fill="currentColor">
            <path d="M5 15a9 9 0 0 1 18 0z"/>
            <path d="M1 15a13 13 0 0 1 26 0" fill="none" stroke="currentColor" opacity=".57"/>
            <path d="M1 17.5h26M7 20h14M11 22.5h6" stroke="currentColor" strokeLinecap="round"/>
          </svg>
          <span className="font-brand text-[16px] font-medium tracking-[-0.04em] text-ink">
            zapret
            <span className="text-sun2">2</span>
          </span>
        </div>

        <nav className="flex-1 px-3 max-[850px]:px-1.5 pt-5 space-y-1.5 overflow-y-auto no-scrollbar">
          {navItems.map(({ id, label, icon: Icon }, i) => {
            const isActive = activeTab === id;
            return (
              <button
                key={id}
                aria-current={isActive ? "page" : undefined}
                aria-keyshortcuts={`Control+${i + 1}`}
                onClick={() => onTabChange(id)}
                title={`Ctrl+${i + 1}`}
                className={`group relative flex w-full items-center justify-between rounded-control px-3 max-[850px]:px-2 py-[11px] text-left text-[13px] max-[850px]:text-xs transition-colors duration-150 cursor-pointer ${
                  isActive ? "text-ink bg-sun2/10" : "text-ink2 hover:text-ink hover:bg-white/[0.04]"
                }`}
              >
                {isActive && (
                  <motion.span
                    layoutId="nav-mark"
                    className="absolute left-0 top-1/2 -mt-[9px] h-[18px] w-[3px] rounded-full bg-sun2"
                    transition={{ type: "spring", stiffness: 500, damping: 38 }}
                  />
                )}
                <span
                  className={`flex items-center gap-2.5 ${isActive ? 'font-medium' : ''}`}
                >
                  <Icon aria-hidden size={17} strokeWidth={1.75} className={`shrink-0 ${isActive ? "text-sun2" : "text-ink4 group-hover:text-sun2"}`} />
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

        <SupportButton className="mx-3 mb-3 flex items-center gap-2.5 rounded-control px-3 py-2.5 text-[13px] text-ink2 hover:bg-sun2/10 hover:text-ink transition-colors max-[850px]:mx-1.5 max-[850px]:px-2 max-[850px]:text-xs" />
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
                  <span className="absolute -inset-1 rounded-full bg-sun2 opacity-20" />
                )}
                <span
                  className={`relative h-[6px] w-[6px] rounded-full transition-colors duration-700 ${
                    isRunning ? "bg-sun2" : isBusy ? "bg-ink3 animate-pulse" : "bg-ink5"
                  }`}
                />
              </span>
              <span className="text-[12px] text-ink2 group-hover:text-ink transition-colors">
                {serviceUnavailable ? t.status.unknown : isRunning ? t.theme.statusOn : isBusy ? t.theme.statusBusy : t.theme.statusOff}
              </span>
            </div>
            <div className="mt-1.5 pl-[14px] flex items-center gap-2 font-mono text-[10px] uppercase tracking-[0.06em] text-ink4">
              {modeText && <span>{modeText}</span>}
              {isRunning && <EngineUptime variant="sidebar" />}
            </div>
          </button>

          {/* Expert switch */}
          <button
            type="button"
            onClick={() => onExpertModeChange(!expertMode)}
            className="flex w-full items-center justify-between py-1 text-[13px] text-ink2 hover:text-ink transition-colors cursor-pointer aria-pressed:text-sun2"
            aria-pressed={expertMode}
          >
            <span className="flex items-center gap-2"><SlidersHorizontal size={14} aria-hidden/>{t.nav.expertView}</span>
            <span
              className={`relative h-[14px] w-[24px] rounded-full border transition-colors ${
                expertMode ? "border-sun2 bg-sun2" : "border-ink5"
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
