import React, { useState, useRef, useEffect, useCallback } from "react";
import { ShieldAlert, RefreshCw, Check, Search, Minus, Square, X, Eraser } from "lucide-react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { invoke } from "@tauri-apps/api/core";
import { motion, AnimatePresence } from "framer-motion";
import { useI18n } from "../i18n";
import { Language } from "../i18n/types";
import { NavTab } from "./Sidebar";
import { handleTitleMouseDown, toggleMaximizeWindow } from "../utils/windowDrag";
import { THEMES, useTheme } from "../utils/theme";

interface TopBarProps {
  activeTab: NavTab;
  isElevated: boolean;
  onRelaunchElevated: () => void;
  isAutostart: boolean;
  onToggleAutostart: () => void;
  isTogglingAutostart: boolean;
  onKillStray: () => void;
  isStrayCleaning: boolean;
  onNavigateTab?: (tab: NavTab) => void;
  onOpenPalette?: () => void;
}

function useDismiss(open: boolean, close: () => void) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open, close]);
  return ref;
}

const pop = {
  initial: { opacity: 0, y: -4 },
  animate: { opacity: 1, y: 0 },
  exit: { opacity: 0, y: -4 },
  transition: { duration: 0.16, ease: [0.22, 1, 0.36, 1] as const },
};

/** Small on/off switch used inline in the bar. */
const Switch: React.FC<{ on: boolean }> = ({ on }) => (
  <span
    className={`relative h-[14px] w-[24px] rounded-full border transition-colors ${
      on ? "border-sun2 bg-sun2" : "border-ink5"
    }`}
  >
    <motion.span
      layout
      transition={{ type: "spring", stiffness: 700, damping: 40 }}
      className={`absolute top-[2px] h-[8px] w-[8px] rounded-full ${on ? "right-[2px] bg-app" : "left-[2px] bg-ink4"}`}
    />
  </span>
);

export const TopBar: React.FC<TopBarProps> = React.memo(
  ({
    activeTab,
    isElevated,
    onRelaunchElevated,
    isAutostart,
    onToggleAutostart,
    isTogglingAutostart,
    onKillStray,
    isStrayCleaning,
    onOpenPalette,
  }) => {
    const { language, setLanguage, t } = useI18n();
    const { theme, setTheme } = useTheme();
    const [langOpen, setLangOpen] = useState(false);
    const [themeOpen, setThemeOpen] = useState(false);
    const closeLang = useCallback(() => setLangOpen(false), []);
    const closeTheme = useCallback(() => setThemeOpen(false), []);
    const langRef = useDismiss(langOpen, closeLang);
    const themeRef = useDismiss(themeOpen, closeTheme);

    const titles: Record<NavTab, string> = {
      dashboard: t.tabMeta.dashboardTitle,
      presets: t.tabMeta.presetsTitle,
      diagnostics: t.tabMeta.diagnosticsTitle,
      dns: t.tabMeta.dnsTitle,
      telegram: "Telegram",
      settings: t.tabMeta.settingsTitle,
    };
    const tabTitle = titles[activeTab] ?? t.tabMeta.dashboardTitle;

    const languages: { code: Language; label: string; full: string }[] = [
      { code: "ru", label: "RU", full: t.header.langRu },
      { code: "en", label: "EN", full: t.header.langEn },
      { code: "uk", label: "UK", full: t.header.langUk },
    ];
    const currentLang = languages.find((l) => l.code === language) || languages[0];
    const themeLabel = (id: string) => (t.theme as Record<string, string>)[id] ?? id;
    const activeTheme = THEMES.find((d) => d.id === theme) ?? THEMES[0];

    const handleMinimize = useCallback(() => {
      getCurrentWindow().minimize().catch(() => {
        invoke("window_minimize").catch((e) => console.error("Minimize error:", e));
      });
    }, []);
    const handleToggleMaximize = useCallback(() => toggleMaximizeWindow(), []);
    const handleClose = useCallback(() => {
      getCurrentWindow().hide().catch(() => {
        invoke("window_close").catch((e) => console.error("Close error:", e));
      });
    }, []);

    const sunDot = (d: (typeof THEMES)[number], size = 10) => (
      <span
        className="inline-block shrink-0 rounded-full"
        style={{
          width: size,
          height: size,
          background: `radial-gradient(circle at 50% 35%, ${d.preview.sun[0]}, ${d.preview.sun[1]} 55%, ${d.preview.sun[2]})`,
        }}
      />
    );

    return (
      <header
        onMouseDown={handleTitleMouseDown}
        className="relative z-50 shrink-0 flex items-center justify-between gap-4 select-none h-[56px] pl-8 pr-1.5 border-b border-line"
      >
        <div className="min-w-0 flex-1">
          <h2
            title={tabTitle}
            className="text-[13px] font-normal text-ink3 truncate"
          >
            {tabTitle}
          </h2>
        </div>

        <div className="flex items-center gap-0.5">
          {!isElevated && (
            <button
              onClick={onRelaunchElevated}
              className="t-link !text-amber-300 hover:!bg-amber-500/10"
              title={t.header.adminRequiredTooltip}
            >
              <ShieldAlert className="h-3.5 w-3.5" />
              <span>{t.header.adminRequiredShort}</span>
            </button>
          )}

          <button
            onClick={onToggleAutostart}
            disabled={isTogglingAutostart}
            className={`t-link ${isAutostart ? "t-link-on" : ""}`}
            title={isAutostart ? t.header.autostartEnabledTooltip : t.header.autostartDisabledTooltip}
          >
            <span>{t.header.autostart}</span>
            {isTogglingAutostart ? <RefreshCw className="h-3 w-3 animate-spin" /> : <Switch on={isAutostart} />}
          </button>

          <span className="mx-2 h-4 w-px bg-line" />

          {onOpenPalette && (
            <button
              type="button"
              onClick={onOpenPalette}
              className="t-link"
              title={`${t.palette.placeholder} (Ctrl+K)`}
              aria-label={t.palette.commands}
            >
              <Search className="h-3.5 w-3.5" />
            </button>
          )}

          <button
            onClick={onKillStray}
            disabled={isStrayCleaning}
            className="t-link hover:!text-rose-300"
            title={`${t.header.cleanProcesses}. ${t.header.cleanProcessesTooltip}`}
            aria-label={t.header.cleanProcesses}
          >
            {isStrayCleaning ? <RefreshCw className="h-3.5 w-3.5 animate-spin" /> : <Eraser className="h-3.5 w-3.5" />}
          </button>

          {/* Theme */}
          <div data-no-drag className="relative z-[60]" ref={themeRef}>
            <button
              type="button"
              onClick={() => {
                setThemeOpen((v) => !v);
                setLangOpen(false);
              }}
              className={`t-link ${themeOpen ? "t-link-on" : ""}`}
              title={t.theme.pick}
              aria-label={t.theme.pick}
            >
              {sunDot(activeTheme)}
            </button>
            <AnimatePresence>
              {themeOpen && (
                <motion.div
                  {...pop}
                  className="absolute right-0 top-full mt-2 w-52 rounded-[8px] border border-linestrong bg-raise shadow-pop py-1.5 z-[100]"
                >
                  <div className="px-3 pt-1 pb-2 t-eyebrow">{t.theme.title}</div>
                  {THEMES.map((def) => {
                    const sel = def.id === theme;
                    return (
                      <button
                        key={def.id}
                        type="button"
                        onClick={() => setTheme(def.id)}
                        className={`flex w-full items-center gap-3 px-3 py-2 text-left text-[12.5px] transition-colors cursor-pointer ${
                          sel ? "text-ink" : "text-ink3 hover:text-ink hover:bg-white/[0.03]"
                        }`}
                      >
                        {sunDot(def, 12)}
                        <span className="flex-1">{themeLabel(def.id)}</span>
                        {sel && <Check className="h-3.5 w-3.5 text-ink3" />}
                      </button>
                    );
                  })}
                </motion.div>
              )}
            </AnimatePresence>
          </div>

          {/* Language */}
          <div data-no-drag className="relative z-[60]" ref={langRef}>
            <button
              type="button"
              onClick={() => {
                setLangOpen((v) => !v);
                setThemeOpen(false);
              }}
              className={`t-link font-mono !text-[10px] tracking-[0.08em] ${langOpen ? "t-link-on" : ""}`}
              title={t.header.changeLanguage}
            >
              {currentLang.label}
            </button>
            <AnimatePresence>
              {langOpen && (
                <motion.div
                  {...pop}
                  className="absolute right-0 top-full mt-2 w-44 rounded-[8px] border border-linestrong bg-raise shadow-pop py-1.5 z-[100]"
                >
                  {languages.map((l) => {
                    const sel = language === l.code;
                    return (
                      <button
                        key={l.code}
                        type="button"
                        onClick={() => {
                          setLanguage(l.code);
                          setLangOpen(false);
                        }}
                        className={`flex w-full items-center justify-between px-3 py-2 text-[12.5px] transition-colors cursor-pointer ${
                          sel ? "text-ink" : "text-ink3 hover:text-ink hover:bg-white/[0.03]"
                        }`}
                      >
                        <span>{l.full}</span>
                        {sel && <Check className="h-3.5 w-3.5 text-ink3" />}
                      </button>
                    );
                  })}
                </motion.div>
              )}
            </AnimatePresence>
          </div>

          <span className="mx-2 h-4 w-px bg-line" />

          {[
            { fn: handleMinimize, title: t.header.minimizeTitle, icon: <Minus className="h-3.5 w-3.5" />, danger: false },
            { fn: handleToggleMaximize, title: t.header.maximizeTitle, icon: <Square className="h-2.5 w-2.5" />, danger: false },
            { fn: handleClose, title: t.header.closeTitle, icon: <X className="h-3.5 w-3.5" />, danger: true },
          ].map((b) => (
            <button
              key={b.title}
              type="button"
              onClick={b.fn}
              title={b.title}
              aria-label={b.title}
              className={`flex h-8 w-9 items-center justify-center rounded-[5px] text-ink4 transition-colors cursor-pointer ${
                b.danger ? "hover:bg-rose-600 hover:text-white" : "hover:bg-white/[0.05] hover:text-ink"
              }`}
            >
              {b.icon}
            </button>
          ))}
        </div>
      </header>
    );
  }
);
