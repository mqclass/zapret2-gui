import { TelegramView } from "./TelegramView";
import React from "react";
import { invoke } from "@tauri-apps/api/core";
import { motion, AnimatePresence, Variants } from "framer-motion";
import { AnimatedNumber } from "../AnimatedNumber";
import {
  Zap,
  Globe2,
  Tv,
  Wrench,
  Mic,
  ChevronRight,
  AlertTriangle,
  Loader2,
  Activity,
  RefreshCw,
  Sparkles,
  Eye,
  AppWindow,
  MessageCircle,
  Volume2,
  Send,
  Power,
} from "lucide-react";
import {
  SupervisorStatus,
  DiagnosticsReport,
  LuaStrategy,
  SplitTunnelMode,
  ProbeMetric,
  WindivertRepairResult,
} from "../../types";
import { useI18n } from "../../i18n";
import { HeroOrb, OrbState } from "../HeroOrb";
import { HorizonSun } from "../HorizonSun";
import { Sparkline } from "../Sparkline";
import { SpotlightCard } from "../SpotlightCard";
import { TransportsSection } from "../TransportsSection";
import { GoalPicker } from "../GoalPicker";
import { useAutoTune } from "../AutoTuneModal";
import { AppSplitModal } from "../AppSplitModal";
import { CustomConfigGateModal } from "../CustomConfigGateModal";
import { NavTab } from "../Sidebar";

interface DashboardViewProps {
  /** Shell view mode (redesign): false = Простой вид, true = Эксперт. */
  expertMode?: boolean;
  status: SupervisorStatus;
  diagnostics: DiagnosticsReport;
  strategies: LuaStrategy[];
  selectedStrategyId: string;
  splitTunnelMode: SplitTunnelMode;
  onStart: () => void;
  onStop: () => void;
  onSelectStrategy: (id: string) => void;
  onStartStrategy: (id: string) => void;
  onRefreshProbes: () => void;
  isRefreshingProbes: boolean;
  onNavigateTab: (tab: NavTab) => void;
  /** Strategy watchdog state, for the simple view's status-only row. */
  watchdogOn: boolean;
  watchdogIntervalMinutes: number;
  /** Switch the shell to expert mode (the «Свой конфиг» gate's button). */
  onExpertModeChange?: (expert: boolean) => void;
}

const listVariants: Variants = {
  hidden: {},
  show: { transition: { staggerChildren: 0.08, delayChildren: 0.05 } },
};
const itemVariants: Variants = {
  hidden: { opacity: 0, y: 18 },
  show: {
    opacity: 1,
    y: 0,
    transition: { duration: 0.5, ease: [0.22, 1, 0.36, 1] },
  },
};

export const DashboardView: React.FC<DashboardViewProps> = React.memo(
  ({
    expertMode = false,
    status,
    diagnostics,
    strategies,
    selectedStrategyId,
    splitTunnelMode,
    onStart,
    onStop,
    onSelectStrategy,
    onStartStrategy,
    onRefreshProbes,
    isRefreshingProbes,
    onNavigateTab,
    watchdogOn,
    watchdogIntervalMinutes,
    onExpertModeChange,
  }) => {
    const { t } = useI18n();

    // Rolling ping history for sparklines (real probe data, 40 samples).
    // Keyed by diagnostics.timestamp so re-renders without new probe data
    // don't push duplicates.
    const pingHist = React.useRef<{ ts: number; data: Record<string, (number | null)[]> }>({
      ts: -1,
      data: {},
    });
    if (pingHist.current.ts !== diagnostics.timestamp) {
      pingHist.current.ts = diagnostics.timestamp;
      for (const [key, v] of [
        ["yt", diagnostics.youtube.latency_ms],
        ["dc", diagnostics.discord.latency_ms],
        ["voice", diagnostics.discord_voice?.latency_ms ?? null],
        ["tg", diagnostics.telegram?.latency_ms ?? null],
      ] as const) {
        const h = pingHist.current.data[key] ?? [];
        // Sparkline memoizes by reference. Publish a new series for each probe.
        pingHist.current.data[key] = [...h.slice(-39), v];
      }
    }
    const ytHist = pingHist.current.data["yt"] ?? [];
    const dcHist = pingHist.current.data["dc"] ?? [];
    const voiceHist = pingHist.current.data["voice"] ?? [];
    const tgHist = pingHist.current.data["tg"] ?? [];

    const isRunning = status.state === "running";
    const isStarting = status.state === "starting";
    const isStopping = status.state === "stopping";
    const isTransitioning = isStarting || isStopping;
    const orbState: OrbState = isRunning
      ? "connected"
      : isTransitioning
      ? "connecting"
      : "idle";
    const orbLabel = isRunning
      ? t.dashboard.stopBypass
      : isTransitioning
      ? t.dashboard.pleaseWait
      : t.dashboard.startBypass;

    // Hero copy follows the transition: while starting/stopping the
    // headline must not claim the bypass is off (stage 7 follow-up).
    const heroHeadline = isRunning
      ? t.dashboard.bypassOnHeadline
      : isStarting
      ? t.dashboard.bypassStartingHeadline
      : isStopping
      ? t.dashboard.bypassStoppingHeadline
      : t.dashboard.bypassOffHeadline;
    const heroTransitionText = isStarting
      ? t.dashboard.bypassStartingText
      : isStopping
      ? t.dashboard.bypassStoppingText
      : null;

    const activeStrat = strategies.find((s) => s.id === status.active_strategy);
    const selectedStrat = strategies.find((s) => s.id === selectedStrategyId);

    // Tunnel mode status (redesign stage 3): the controls moved to
    // the presets tab — here the dashboard only shows which mode is
    // active, and whether the running engine still uses another one.
    const appliedMode = (status.split_tunnel_applied_mode ??
      null) as SplitTunnelMode | null;

    const formatUptime = (secs: number) => {
      const hrs = Math.floor(secs / 3600);
      const mins = Math.floor((secs % 3600) / 60);
      const s = secs % 60;
      const { uptimeH: h, uptimeM: m, uptimeS: sec } = t.dashboard;
      if (hrs > 0) return `${hrs}${h} ${mins}${m} ${s}${sec}`;
      if (mins > 0) return `${mins}${m} ${s}${sec}`;
      return `${s}${sec}`;
    };

    // --- Simple view: auto-tune, wizard custom goal, app-split summary ---

    // The very same auto-tune cycle + modal the diagnostics tab hosts;
    // pre-check errors land in a small line under the strategy row.
    const [autoTuneError, setAutoTuneError] = React.useState<string | null>(null);

    // WinDivert driver repair (exit 177 banner): one-click fix for a
    // disabled or stale driver service registration.
    const [repairingDriver, setRepairingDriver] = React.useState(false);
    const [driverRepair, setDriverRepair] =
      React.useState<WindivertRepairResult | null>(null);
    const handleRepairDriver = React.useCallback(async () => {
      setRepairingDriver(true);
      try {
        const result = await invoke<WindivertRepairResult>(
          "repair_windivert_driver"
        );
        setDriverRepair(result);
      } catch (e) {
        setDriverRepair({
          outcome: "failed",
          message: String(e),
        });
      } finally {
        setRepairingDriver(false);
      }
    }, []);
    // A new engine error invalidates the previous repair result: without
    // the reset, a stale "repaired" line would show under a fresh banner.
    React.useEffect(() => {
      setDriverRepair(null);
    }, [status.last_engine_error]);
    const { isAutoTuning, startAutoTune, autoTuneModal } = useAutoTune({
      onSelectAndStartStrategy: onStartStrategy,
      onNavigateTab,
      onError: setAutoTuneError,
    });

    const [isCustomGateOpen, setIsCustomGateOpen] = React.useState(false);
    const [isAppSplitOpen, setIsAppSplitOpen] = React.useState(false);

    // App-split one-liner: mode + selected-app count, read from the
    // same config the modal edits; refreshed on mount and after the
    // modal closes (its Apply path lives inside the modal).
    const [appSplitSummary, setAppSplitSummary] = React.useState<{
      mode: string;
      count: number;
    } | null>(null);
    const refreshAppSplitSummary = React.useCallback(async () => {
      try {
        const cfg = await invoke<{ mode: string; apps: string[] }>(
          "get_app_split_config"
        );
        setAppSplitSummary({ mode: cfg.mode, count: cfg.apps?.length ?? 0 });
      } catch {
        // Row falls back to the "off" text; the modal itself reports errors.
      }
    }, []);
    React.useEffect(() => {
      void refreshAppSplitSummary();
    }, [refreshAppSplitSummary]);

    const statusPill = (
      <span
        className={`inline-flex items-center gap-2 rounded-full border px-3 py-1 font-mono text-[10px] font-medium tracking-[0.14em] uppercase backdrop-blur-sm ${
          isRunning
            ? "hero-pill-running border-emerald-500/30 bg-emerald-500/10 text-emerald-400 shadow-[0_0_20px_rgba(52,211,153,0.22)]"
            : isTransitioning
            ? "border-amber-500/30 bg-amber-500/10 text-amber-400"
            : "border-linestrong bg-raise/60 text-ink4"
        }`}
      >
        <span
          className={`h-2 w-2 rounded-full ${
            isRunning
              ? "hero-pill-dot-running bg-emerald-400"
              : isTransitioning
              ? "bg-amber-400 animate-pulse"
              : "bg-ink5"
          }`}
        />
        {isRunning
          ? t.dashboard.active
          : isStarting
          ? t.dashboard.connecting
          : isStopping
          ? t.dashboard.stopping
          : t.dashboard.stopped}
      </span>
    );

    const banners = (
      <>
        {/* The update banner lives in App now (global, above every tab). */}
        {/* WinDivert conflict: the engine died with exit code 10 because the
            driver is held by another bypass tool. Shown until the next
            successful start clears it; hidden while running. */}
        {status.last_engine_error === "windivert_conflict" &&
          status.state !== "running" && (
            <div className="rounded-panel border border-amber-500/30 bg-amber-500/10 p-4 text-amber-200 backdrop-blur-md">
              <div className="flex items-start gap-2.5">
                <AlertTriangle className="mt-0.5 h-5 w-5 shrink-0 text-amber-400" />
                <div className="text-xs">
                  <div className="font-semibold text-amber-100">
                    {t.dashboard.windivertConflictTitle}
                  </div>
                  <div className="mt-0.5 leading-relaxed">
                    {t.dashboard.windivertConflictBody}
                  </div>
                </div>
              </div>
            </div>
          )}
        {/* WinDivert in use: the engine died with exit code 10 and the
            FWP_E_IN_USE signature - a running game's anti-cheat blocks
            the driver registration. No recovery restart was attempted;
            shown until the next successful start clears it. */}
        {status.last_engine_error === "windivert_in_use" &&
          status.state !== "running" && (
            <div className="rounded-panel border border-amber-500/30 bg-amber-500/10 p-4 text-amber-200 backdrop-blur-md">
              <div className="flex items-start gap-2.5">
                <AlertTriangle className="mt-0.5 h-5 w-5 shrink-0 text-amber-400" />
                <div className="text-xs">
                  <div className="font-semibold text-amber-100">
                    {t.dashboard.windivertInUseTitle}
                  </div>
                  <div className="mt-0.5 leading-relaxed">
                    {t.dashboard.windivertInUseBody}
                  </div>
                </div>
              </div>
            </div>
          )}
        {/* WinDivert driver broken: the engine died with exit code 177
            because the driver service is disabled or points at a deleted
            folder. One-click repair; the result line comes from the backend
            (Russian), the title/body/button from i18n. Shown until the next
            successful start clears it; hidden while running. */}
        {status.last_engine_error === "windivert_driver_broken" &&
          status.state !== "running" && (
            <div className="rounded-panel border border-amber-500/30 bg-amber-500/10 p-4 text-amber-200 backdrop-blur-md">
              <div className="flex items-start gap-2.5">
                <AlertTriangle className="mt-0.5 h-5 w-5 shrink-0 text-amber-400" />
                <div className="min-w-0 flex-1 text-xs">
                  <div className="font-semibold text-amber-100">
                    {driverRepair?.outcome === "repaired"
                      ? t.dashboard.windivertDriverFixedTitle
                      : t.dashboard.windivertDriverTitle}
                  </div>
                  <div className="mt-0.5 leading-relaxed">
                    {t.dashboard.windivertDriverBody}
                  </div>
                  {driverRepair && (
                    <div
                      className={`mt-2 leading-relaxed ${
                        driverRepair.outcome === "repaired"
                          ? "text-emerald-300"
                          : driverRepair.outcome === "failed"
                          ? "text-red-300"
                          : "text-amber-200"
                      }`}
                    >
                      {driverRepair.message}
                    </div>
                  )}
                  <button
                    type="button"
                    onClick={handleRepairDriver}
                    disabled={repairingDriver}
                    className="mt-3 flex items-center justify-center gap-2 rounded-control bg-amber-500 px-4 py-2 text-xs font-semibold text-slate-950 transition-all hover:bg-amber-400 active:scale-[0.98] cursor-pointer disabled:cursor-wait disabled:opacity-60"
                  >
                    <Wrench className="h-3.5 w-3.5" />
                    <span>
                      {repairingDriver
                        ? t.dashboard.windivertDriverRepairing
                        : t.dashboard.windivertDriverRepair}
                    </span>
                  </button>
                </div>
              </div>
            </div>
          )}
      </>
    );

    // ------------------------------------------------------------------
    // Простой вид: hero, wizard, service cards, one status card.
    // ------------------------------------------------------------------
    if (!expertMode) {
      const displayStratName = isRunning
        ? activeStrat?.name ?? status.active_strategy ?? t.dashboard.defaultStrategy
        : selectedStrat?.name ?? selectedStrategyId;

      const services: { name: string; metric: ProbeMetric | undefined; hist: (number | null)[] }[] = [
        { name: "YouTube", metric: diagnostics.youtube, hist: ytHist },
        { name: "Discord", metric: diagnostics.discord, hist: dcHist },
        { name: t.dashboard.svcVoice, metric: diagnostics.discord_voice, hist: voiceHist },
        { name: "Telegram", metric: diagnostics.telegram, hist: tgHist },
      ];

      const goals = [
        { key: "youtube", title: t.strategies.goalYoutube, presetId: "flowseal-alt" as string | null },
        { key: "discord", title: t.strategies.goalDiscord, presetId: "flowseal-fake-tls-auto" },
        { key: "all", title: t.strategies.goalAll, presetId: "flowseal-alt11" },
        { key: "custom", title: t.strategies.goalCustom, presetId: null },
      ];

      const appSplitText =
        appSplitSummary === null || appSplitSummary.mode === "disabled"
          ? t.dashboard.appsOff
          : appSplitSummary.mode === "allowlist"
          ? t.dashboard.appsOnly.replace("{n}", String(appSplitSummary.count))
          : t.dashboard.appsOutside.replace("{n}", String(appSplitSummary.count));

      const statusWord = isRunning
        ? t.dashboard.active
        : isStarting
        ? t.dashboard.connecting
        : isStopping
        ? t.dashboard.stopping
        : t.dashboard.stopped;

      return (
        <motion.div
          className="pb-2"
          initial="hidden"
          animate="show"
          variants={listVariants}
          data-on={isRunning}
          data-busy={isTransitioning}
        >
          {banners}

          {/* ── Hero: headline over a horizon; the sun is the switch ── */}
          <motion.section variants={itemVariants} className="relative dawn-panel">
            <div className="relative z-10 max-w-[30rem]">
              <div className="flex items-center gap-2.5 font-mono text-[10px] uppercase tracking-[0.16em]">
                <span
                  className={`h-[6px] w-[6px] rounded-full transition-colors duration-700 ${
                    isRunning ? "bg-sun2" : isTransitioning ? "bg-ink3 animate-pulse" : "bg-ink5"
                  }`}
                />
                <span className={isRunning ? "text-sun2" : "text-ink4"}>{statusWord}</span>
                {isRunning && status.uptime_secs > 0 && (
                  <span className="text-ink5 normal-case tracking-normal">{formatUptime(status.uptime_secs)}</span>
                )}
              </div>
              <h1 className="relative mt-4 overflow-hidden pb-[0.12em] text-[44px] leading-[1] text-ink">
                <AnimatePresence mode="popLayout" initial={false}>
                  <motion.span
                    key={heroHeadline}
                    className="block"
                    initial={{ y: "105%", opacity: 0 }}
                    animate={{ y: "0%", opacity: 1 }}
                    exit={{ y: "-105%", opacity: 0 }}
                    transition={{ duration: 0.55, ease: [0.22, 1, 0.36, 1] }}
                  >
                    {heroHeadline}
                  </motion.span>
                </AnimatePresence>
              </h1>
              <div className="relative mt-2 min-h-[3.2em] text-[13.5px] leading-[1.6] text-ink3">
                <AnimatePresence mode="wait" initial={false}>
                  <motion.p
                    key={isRunning ? "on" : heroTransitionText ? "busy" : "off"}
                    initial={{ opacity: 0, y: 6 }}
                    animate={{ opacity: 1, y: 0 }}
                    exit={{ opacity: 0, y: -4 }}
                    transition={{ duration: 0.3, ease: [0.22, 1, 0.36, 1] }}
                  >
                    {isRunning ? t.dashboard.simpleOnText : heroTransitionText ?? t.dashboard.simpleOffText}
                  </motion.p>
                </AnimatePresence>
              </div>
            </div>

            {/* The horizon: a full-bleed line; the sun sits on it at the
                right third and is drawn by HorizonSun (176px tall, the
                line at y=120). The water strip below holds the
                reflection and the strategy row. */}
            <div className="relative -mx-8 -mt-8 h-[176px]">
              <svg aria-hidden="true" viewBox="0 0 800 176" preserveAspectRatio="none" className="absolute inset-0 w-full h-full pointer-events-none">
                <defs>
                  <radialGradient id="sky-band" cx="74%" cy="100%" r="74%">
                    <stop stopColor="rgb(var(--sun-2))" stopOpacity=".43" />
                    <stop offset=".45" stopColor="rgb(var(--sun-3))" stopOpacity=".14" />
                    <stop offset="1" stopColor="rgb(var(--sun-3))" stopOpacity="0" />
                  </radialGradient>
                </defs>
                <rect width="800" height="120" fill="url(#sky-band)" />
                <g fill="rgb(var(--sun-1))" opacity=".56">
                  {[[55,50],[120,78],[191,28],[263,65],[358,46],[396,79],[465,28],[491,61],[688,49],[748,19],[775,63]].map(([x,y], i) => <circle key={x} cx={x} cy={y} r={i % 3 ? .8 : 1.3} />)}
                </g>
                <path d="M0 90 63 77 89 85 164 69 202 81 241 78 305 96 367 74 396 82 432 78 531 120H0Z M650 120 707 93 726 96 800 61V120Z" fill="rgb(var(--sun-2) / .14)" />
                <path d="M0 72 41 83 71 82 149 104 233 92 263 96 316 87 355 93 383 92 479 120H0Z M690 120 755 94 778 95 800 88V120Z" fill="rgb(var(--c-app) / .78)" />
                <path d="M0 96 36 91 122 110 174 106 217 113 258 109 291 114 354 110 419 120H0Z M739 120 800 104V120Z" fill="rgb(var(--c-app))" />
              </svg>
              <span
                className="absolute inset-x-0 top-[120px] h-px transition-[background] duration-1000"
                style={{
                  background: isRunning
                    ? "linear-gradient(90deg, rgb(var(--c-line) / 0.08), rgb(var(--sun-2) / 0.75) 74%, rgb(var(--c-line) / 0.08))"
                    : "rgb(var(--c-line) / 0.14)",
                }}
              />
              <div className="absolute top-0" style={{ left: "calc(74% - 150px)" }}>
                <HorizonSun
                  on={isRunning}
                  busy={isTransitioning}
                  disabled={isTransitioning}
                  label={orbLabel}
                  onToggle={isRunning ? onStop : onStart}
                />
              </div>
              <span
                className="absolute top-[132px] font-mono text-[9.5px] uppercase tracking-[0.2em] text-ink4 pointer-events-none -translate-x-1/2 whitespace-nowrap transition-opacity duration-500"
                style={{ left: "74%", opacity: isRunning ? 0 : 1 }}
              >
                {orbLabel}
              </span>
            </div>
            <div className="relative -mt-5 flex w-fit max-w-[62%] items-center max-lg:mt-0 max-lg:max-w-full">
              {/* Strategy: what runs, change it, or let the app pick */}
              <div className="flex items-center gap-1 text-[12.5px] min-w-0">
                <span className="text-ink5 mr-1.5">{t.dashboard.strategyLabel}</span>
                <button
                  type="button"
                  onClick={() => onNavigateTab("presets")}
                  title={t.dashboard.changeStrategy}
                  className="truncate max-w-[220px] text-ink underline decoration-ink5 underline-offset-[5px] hover:decoration-ink2 transition-colors cursor-pointer"
                >
                  {displayStratName}
                </button>
                <span className="text-ink5 mx-2">/</span>
                <button
                  type="button"
                  onClick={startAutoTune}
                  disabled={isAutoTuning || isTransitioning}
                  className="inline-flex shrink-0 items-center gap-1.5 text-ink3 hover:text-ink transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-wait"
                >
                  {isAutoTuning ? <Loader2 className="h-3 w-3 animate-spin" /> : <Sparkles className="h-3 w-3 text-sun2" />}
                  {isAutoTuning ? t.diagnostics.autoTuneRunning : t.dashboard.autoTuneBtn}
                </button>
              </div>
            </div>
            {autoTuneError && <p className="mt-2 text-[11px] text-rose-400">{autoTuneError}</p>}
          </motion.section>

          {/* ── What to unblock ── */}
          <motion.section variants={itemVariants} className="mt-4">
            <h2 className="t-section-title">{t.strategies.goalTitle}</h2>
            <div className="relative mt-3 grid grid-cols-4 border-t border-line">
              {(() => {
                const idx = goals.findIndex((g) => g.presetId !== null && selectedStrategyId === g.presetId);
                return (
                  <motion.span
                    aria-hidden
                    className="pointer-events-none absolute -top-px left-0 h-px w-1/4 bg-sun2"
                    initial={false}
                    animate={{ x: `${Math.max(idx, 0) * 100}%`, opacity: idx >= 0 ? 1 : 0 }}
                    transition={{ type: "spring", stiffness: 420, damping: 38 }}
                  />
                );
              })()}
              {goals.map((g, i) => {
                const isCurrent = g.presetId !== null && selectedStrategyId === g.presetId;
                const missing = g.presetId !== null && !strategies.some((s) => s.id === g.presetId);
                return (
                  <button
                    key={g.key}
                    aria-pressed={g.presetId ? isCurrent : undefined}
                    type="button"
                    disabled={isTransitioning || missing}
                    onClick={() => {
                      if (g.presetId) {
                        onSelectStrategy(g.presetId);
                        onStartStrategy(g.presetId);
                      } else {
                        setIsCustomGateOpen(true);
                      }
                    }}
                    className={`group relative flex items-center justify-between gap-2 py-3.5 pr-4 text-left text-[13px] transition-colors cursor-pointer disabled:cursor-not-allowed disabled:opacity-50 ${
                      i > 0 ? "pl-4 border-l border-line" : ""
                    } ${isCurrent ? "text-ink bg-gradient-to-b from-sun2/10 to-transparent" : "text-ink3 hover:text-ink hover:bg-white/[0.035]"}`}
                  >
                    <span className="truncate">{g.title}</span>
                    <span
                      className={`h-[7px] w-[7px] shrink-0 border transition-colors ${
                        isCurrent ? "bg-sun2 border-sun2" : "border-ink5 group-hover:border-ink3"
                      }`}
                    />
                  </button>
                );
              })}
            </div>
          </motion.section>

          {/* ── Services ── */}
          <motion.section variants={itemVariants} className="mt-4">
            <div className="flex items-center justify-between">
              <h2 className="t-section-title">{t.dashboard.servicesTitle}
                <span className="ml-2 font-mono text-ink3 tracking-normal">{services.filter(s => s.metric?.status === "operational" || s.metric?.status === "degraded").length}/{services.length}</span>
              </h2>
              <button
                type="button"
                onClick={onRefreshProbes}
                disabled={isRefreshingProbes}
                className="inline-flex items-center gap-1.5 text-[11.5px] text-ink4 hover:text-ink transition-colors cursor-pointer disabled:opacity-50"
              >
                <RefreshCw className={`h-3 w-3 ${isRefreshingProbes ? "animate-spin" : ""}`} />
                {t.dashboard.checkBtn}
              </button>
            </div>
            <div className="mt-3 grid grid-cols-4 gap-2">
              {services.map((s, i) => {
                const st = s.metric?.status ?? "checking";
                const word =
                  st === "operational"
                    ? t.dashboard.svcWorks
                    : st === "degraded"
                    ? t.dashboard.svcSlow
                    : st === "blocked"
                    ? t.dashboard.svcDown
                    : t.dashboard.svcChecking;
                const dot =
                  st === "operational"
                    ? "bg-emerald-400"
                    : st === "degraded"
                    ? "bg-amber-400"
                    : st === "blocked"
                    ? "bg-rose-400"
                    : "bg-ink4 animate-pulse";
                return (
                  <div key={s.name} className="min-w-0 rounded-xl border border-line bg-card px-3 py-3 transition-colors hover:border-linestrong">
                    <div className="flex items-center justify-between gap-1">
                      <span className="flex items-center gap-1.5 min-w-0 text-[12px] text-ink2">
                        {React.createElement([Tv, MessageCircle, Mic, Send][i], { size: 14, className: 'shrink-0 text-ink3', 'aria-hidden': true })}
                        <span className="truncate" title={s.name}>{s.name}</span>
                      </span>
                      <span className={`h-[5px] w-[5px] shrink-0 rounded-full ${dot}`} title={word} />
                    </div>
                    <div className="mt-2 font-mono text-[26px] font-light leading-none text-ink tabular-nums">
                      {s.metric?.latency_ms != null ? (
                        <>
                          <AnimatedNumber value={s.metric.latency_ms} />
                          <span className="ml-1 text-[10px] text-ink5">ms</span>
                        </>
                      ) : (
                        <span className="text-ink5">—</span>
                      )}
                    </div>
                    <div className={`mt-1.5 text-[11px] ${st === "operational" ? "text-emerald-300" : st === "blocked" ? "text-rose-300" : st === "degraded" ? "text-amber-300" : "text-ink3"}`}>{word}</div>
                    <div className="mt-2">
                      <Sparkline values={s.hist} width={200} height={18} className="w-full h-auto" />
                    </div>
                  </div>
                );
              })}
            </div>
          </motion.section>

          {/* ── Footer notes ── */}
          <motion.section
            variants={itemVariants}
            className="mt-2 flex items-center justify-between gap-6 text-[11.5px] text-ink4"
          >
            <span className="truncate">
              {watchdogOn
                ? `${t.dashboard.watchdogOnText} · ${t.dashboard.watchdogEvery.replace("{n}", String(watchdogIntervalMinutes))}`
                : t.dashboard.watchdogOffText}
            </span>
            <span className="flex shrink-0 items-center gap-3">
              <span>{appSplitText}</span>
              <button
                type="button"
                onClick={() => setIsAppSplitOpen(true)}
                className="text-ink2 underline decoration-ink5 underline-offset-4 hover:decoration-ink2 cursor-pointer"
              >
                {t.appSplit.configure}
              </button>
            </span>
          </motion.section>

          {autoTuneModal}
          <AppSplitModal
            isOpen={isAppSplitOpen}
            onClose={() => {
              setIsAppSplitOpen(false);
              void refreshAppSplitSummary();
            }}
          />
          <motion.div className="mt-2" variants={itemVariants}><TelegramView variant="dashboard" /></motion.div>
          <CustomConfigGateModal
            isOpen={isCustomGateOpen}
            onClose={() => setIsCustomGateOpen(false)}
            onGoExpert={() => {
              setIsCustomGateOpen(false);
              onExpertModeChange?.(true);
              onNavigateTab("presets");
            }}
          />
        </motion.div>
      );
    }

    // ------------------------------------------------------------------
    // Эксперт: the full pre-redesign dashboard, nothing removed —
    // hero with the tunnel-mode bar, raw probe matrix, transports,
    // quick hub links.
    // ------------------------------------------------------------------
    return (
      <motion.div
        className="space-y-4 pb-4"
        initial="hidden"
        animate="show"
        variants={listVariants}
      >
        {banners}
        {/* Hero Control Card */}
        <motion.div
          variants={itemVariants}
          data-on={isRunning}
          className="t-card relative overflow-hidden p-6 md:p-8"
        >
          <span aria-hidden className="hero-sky">
            <span className="hero-sky-base" />
          </span>
          <div className="relative flex flex-col md:flex-row md:items-center justify-between gap-8">
            {/* Status and Active Info */}
            <div className="space-y-4 max-w-xl">
              {statusPill}

              <h1
                className={`text-3xl md:text-[2.4rem] font-semibold tracking-[-0.035em] leading-[1.05] ${
                  isRunning ? "hero-title-running bg-clip-text text-transparent" : "text-ink"
                }`}
              >
                {heroHeadline}
              </h1>
              <p className="text-sm text-ink3 leading-relaxed">
                {isRunning ? (
                  <>
                    {t.dashboard.activePreset}{" "}
                    <span className="font-semibold text-ink">
                      {activeStrat ? activeStrat.name : status.active_strategy || t.dashboard.defaultStrategy}
                    </span>
                    .{" "}{t.dashboard.filteringNote}
                  </>
                ) : (
                  heroTransitionText ?? t.dashboard.hint
                )}
              </p>
              {isRunning && (status.uptime_secs > 0 || status.pid) && (
                <div className="flex items-center gap-3 text-xs font-mono text-ink4">
                  {status.uptime_secs > 0 && (
                    <span>{t.dashboard.uptime} {formatUptime(status.uptime_secs)}</span>
                  )}
                  {status.pid && <span className="text-ink5">{t.status.pid}: {status.pid}</span>}
                </div>
              )}
            </div>

            {/* Hero Power Orb */}
            <div className="flex items-center justify-center md:pr-8 shrink-0">
              <HeroOrb
                state={orbState}
                onToggle={isRunning ? onStop : onStart}
                disabled={isTransitioning}
                label={orbLabel}
              />
            </div>
          </div>

          {/* Tunnel mode: status only — the controls live on the
              presets tab now (redesign stage 3). */}
          <div className="relative mt-5 pt-4 border-t border-line flex items-center justify-between gap-3">
            <div className="text-xs text-ink3 min-w-0">
              <span className="font-semibold text-ink">
                {t.presetsTab.tunnelModeLine}:{" "}
              </span>
              {splitTunnelMode === "game_mode"
                ? t.sidebar.modeGame
                : splitTunnelMode === "strict"
                ? t.sidebar.modeStrict
                : t.sidebar.modeFull}
              {appliedMode !== null && appliedMode !== splitTunnelMode && (
                <span className="text-amber-400/90">
                  {" "}
                  · {t.splitTunnel.restartHint}
                </span>
              )}
            </div>
            <button
              type="button"
              onClick={() => onNavigateTab("presets")}
              className="shrink-0 rounded-control border border-line bg-raise hover:bg-hovert px-2.5 py-1.5 text-xs font-medium text-ink3 transition-colors cursor-pointer"
            >
              {t.presetsTab.changeMode}
            </button>
          </div>
        </motion.div>

        {/* Live Service Diagnostics Quick Matrix */}
        <motion.div
          variants={itemVariants}
          className="grid grid-cols-1 md:grid-cols-2 gap-4"
        >
          {/* YouTube Probe Card */}
          <div className="t-card p-4 flex items-center justify-between hover-lift">
            <div className="flex items-center gap-3.5">
              <div className="flex h-5 w-5 shrink-0 items-center justify-center text-ink4">
                <Tv className="h-5 w-5" />
              </div>
              <div>
                <div className="flex items-center gap-2">
                  <h4 className="text-xs font-semibold text-ink">YouTube & GoogleVideo</h4>
                  <span
                    className={`h-2 w-2 rounded-full ${
                      diagnostics.youtube.status === "operational"
                        ? "bg-emerald-400"
                        : diagnostics.youtube.status === "checking"
                        ? "bg-amber-400 animate-pulse"
                        : "bg-rose-400"
                    }`}
                  />
                </div>
                <p className="text-[11px] text-ink4 mt-0.5">
                  {diagnostics.youtube.message || t.dashboard.checkingConnection}
                </p>
              </div>
            </div>
            <div className="text-right flex flex-col items-end gap-1">
              {diagnostics.youtube.latency_ms !== null ? (
                <span className="text-xs font-mono font-semibold text-emerald-400">
                  {diagnostics.youtube.latency_ms} ms
                </span>
              ) : (
                <span className="text-xs font-mono text-ink5">—</span>
              )}
              <Sparkline values={ytHist} width={110} height={30} />
            </div>
          </div>

          {/* Discord Voice & Gateway Probe Card */}
          <div className="t-card p-4 flex items-center justify-between hover-lift">
            <div className="flex items-center gap-3.5">
              <div className="flex h-5 w-5 shrink-0 items-center justify-center text-ink4">
                <Mic className="h-5 w-5" />
              </div>
              <div>
                <div className="flex items-center gap-2">
                  <h4 className="text-xs font-semibold text-ink">Discord Voice & Gateway</h4>
                  <span
                    className={`h-2 w-2 rounded-full ${
                      diagnostics.discord.status === "operational"
                        ? "bg-emerald-400"
                        : diagnostics.discord.status === "checking"
                        ? "bg-amber-400 animate-pulse"
                        : "bg-rose-400"
                    }`}
                  />
                </div>
                <p className="text-[11px] text-ink4 mt-0.5">
                  {diagnostics.discord.message || t.dashboard.checkingConnection}
                </p>
              </div>
            </div>
            <div className="text-right flex flex-col items-end gap-1">
              {diagnostics.discord.latency_ms !== null ? (
                <span className="text-xs font-mono font-semibold text-emerald-400">
                  {diagnostics.discord.latency_ms} ms
                </span>
              ) : (
                <span className="text-xs font-mono text-ink5">—</span>
              )}
              <Sparkline values={dcHist} width={110} height={30} />
            </div>
          </div>
        </motion.div>

        {/* Camouflage transports (self-contained section) */}
        <motion.div variants={itemVariants}>
          <TransportsSection />
        </motion.div>

        {/* Quick Hub Navigation Cards */}
        <motion.div
          variants={itemVariants}
          className="grid grid-cols-1 md:grid-cols-3 gap-3"
        >
          {/* Card 1: Strategies */}
          <div
            role="button"
            tabIndex={0}
            onClick={() => onNavigateTab("presets")}
            onKeyDown={(e) => e.key === "Enter" && onNavigateTab("presets")}
            className="group cursor-pointer t-card p-4 hover-lift"
          >
            <div className="flex items-center justify-between mb-2">
              <div className="flex items-center gap-2 text-accent">
                <Zap className="h-4 w-4" />
                <span className="text-xs font-semibold">{t.dashboard.hubPresets}</span>
              </div>
              <ChevronRight className="h-4 w-4 text-ink5 group-hover:text-accent group-hover:translate-x-0.5 transition-all" />
            </div>
            <p className="text-[11px] text-ink4 leading-relaxed">
              {t.dashboard.hubPresetsDesc}
            </p>
          </div>

          {/* Card 2: DNS & Speedtest */}
          <div
            role="button"
            tabIndex={0}
            onClick={() => onNavigateTab("dns")}
            onKeyDown={(e) => e.key === "Enter" && onNavigateTab("dns")}
            className="group cursor-pointer t-card p-4 hover-lift"
          >
            <div className="flex items-center justify-between mb-2">
              <div className="flex items-center gap-2 text-accent">
                <Globe2 className="h-4 w-4" />
                <span className="text-xs font-semibold">{t.dashboard.hubDns}</span>
              </div>
              <ChevronRight className="h-4 w-4 text-ink5 group-hover:text-accent group-hover:translate-x-0.5 transition-all" />
            </div>
            <p className="text-[11px] text-ink4 leading-relaxed">
              {t.dashboard.hubDnsDesc}
            </p>
          </div>

          {/* Card 3: Auto-Doctor & Diagnostics */}
          <div
            role="button"
            tabIndex={0}
            onClick={() => onNavigateTab("diagnostics")}
            onKeyDown={(e) => e.key === "Enter" && onNavigateTab("diagnostics")}
            className="group cursor-pointer t-card p-4 hover-lift"
          >
            <div className="flex items-center justify-between mb-2">
              <div className="flex items-center gap-2 text-amber-400">
                <Wrench className="h-4 w-4" />
                <span className="text-xs font-semibold">{t.dashboard.hubDoctor}</span>
              </div>
              <ChevronRight className="h-4 w-4 text-ink5 group-hover:text-amber-400 group-hover:translate-x-0.5 transition-all" />
            </div>
            <p className="text-[11px] text-ink4 leading-relaxed">
              {t.dashboard.hubDoctorDesc}
            </p>
          </div>
        </motion.div>
        <motion.div variants={itemVariants}><TelegramView variant="dashboard" /></motion.div>
      </motion.div>
    );
  }
);
