import { TelegramView } from "./TelegramView";
import { ServiceCards } from '../ServiceCards';
import type { ProbeHistory } from '../../utils/probeHistory';
import type { Layout } from '../ExpertLayout';
import React from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Wrench,
  AlertTriangle,
  Loader2,
  ArrowUpRight, Check, ChevronDown, Gamepad2, Layers, PlaySquare, SlidersHorizontal,
  Sparkles,
} from "lucide-react";
import {
  EngineViewStatus,
  StartStrategy,
  DiagnosticsReport,
  LuaStrategy,
  SplitTunnelMode,
  WindivertRepairResult,
} from "../../types";
import { useI18n } from "../../i18n";
import { HorizonScene } from '../HorizonScene';
import { ProfileComparison } from '../ProfileComparison';
import { EngineUptime } from '../EngineUptime';
import './dashboard.css';
import { AUTO_TUNE_DEFAULT_GOAL, AutoTuneGoalSelect, useAutoTune, type AutoTuneGoal } from "../AutoTuneModal";
import { NavTab } from "../Sidebar";

const ExpertDashboard = React.lazy(() => import('./ExpertDashboard'));
const AppSplitModal = React.lazy(() => import('../AppSplitModal').then(m => ({ default: m.AppSplitModal })));
const CustomConfigGateModal = React.lazy(() => import('../CustomConfigGateModal').then(m => ({ default: m.CustomConfigGateModal })));

interface DashboardViewProps {
  isTransitioning: boolean;
  expertLayout?: Layout;
  onLayoutChange: (layout: Layout) => void;
  status: EngineViewStatus;
  diagnostics: DiagnosticsReport;
  history: ProbeHistory;
  strategies: LuaStrategy[];
  selectedStrategyId: string;
  splitTunnelMode: SplitTunnelMode;
  onStart: () => void;
  onStop: () => void;
  onStartStrategy: StartStrategy;
  onRefreshProbes: () => void;
  isRefreshingProbes: boolean;
  onNavigateTab: (tab: NavTab) => void;
  /** Strategy watchdog state, for the simple view's status-only row. */
  watchdogOn: boolean;
  watchdogIntervalMinutes: number;
  /** Switch the shell to expert mode (the «Свой конфиг» gate's button). */
  onExpertModeChange?: (expert: boolean) => void;
}

export const DashboardView: React.FC<DashboardViewProps> = React.memo(
  ({
    isTransitioning,
    expertLayout,
    onLayoutChange,
    status,
    diagnostics,
    history,
    strategies,
    selectedStrategyId,
    splitTunnelMode,
    onStart,
    onStop,
    onStartStrategy,
    onRefreshProbes,
    isRefreshingProbes,
    onNavigateTab,
    watchdogOn,
    watchdogIntervalMinutes,
    onExpertModeChange,
  }) => {
    const { t } = useI18n();

    const isRunning = status.state === "running";
    const isStarting = status.state === "starting";
    const isStopping = status.state === "stopping";
    const orbLabel = isTransitioning
      ? t.dashboard.pleaseWait
      : isRunning ? t.dashboard.stopBypass : t.dashboard.startBypass;

    // Hero copy follows the transition: while starting/stopping the
    // headline must not claim the bypass is off (stage 7 follow-up).
    const disconnected = status.state === 'error' && status.last_engine_error === 'service_unavailable';
    const heroHeadline = disconnected ? t.dashboard.serviceLostHeadline : isRunning
      ? t.dashboard.bypassOnHeadline
      : isStarting
      ? t.dashboard.bypassStartingHeadline
      : isStopping
      ? t.dashboard.bypassStoppingHeadline
      : t.dashboard.bypassOffHeadline;
    const heroTransitionText = disconnected ? t.dashboard.serviceLostText : isStarting
      ? t.dashboard.bypassStartingText
      : isStopping
      ? t.dashboard.bypassStoppingText
      : null;

    const activeStrat = strategies.find((s) => s.id === status.active_strategy);
    const selectedStrat = strategies.find((s) => s.id === selectedStrategyId);

    // --- Simple view: auto-tune, wizard custom goal, app-split summary ---

    const [autoTuneGoal, setAutoTuneGoal] = React.useState<AutoTuneGoal>(AUTO_TUNE_DEFAULT_GOAL);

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
      goal: autoTuneGoal,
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
    const expertMode = !!expertLayout;
    React.useEffect(() => {
      if (!expertMode) void refreshAppSplitSummary();
    }, [expertMode, refreshAppSplitSummary]);
    const openTelegram = React.useCallback(() => onNavigateTab('telegram'), [onNavigateTab]);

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
        {status.last_engine_error === 'engine_dll_init_failed' && status.state !== 'running' && (
          <div role="alert" className="flex gap-2 rounded-panel border border-warnline bg-warnwash p-4 text-xs text-ink2">
            <AlertTriangle size={16} className="shrink-0"/>{t.controls.dllInitFailed}
          </div>
        )}
        {status.last_engine_error === 'windivert_open_failed' && status.state !== 'running' && (
          <div role="alert" className="flex gap-2 rounded-panel border border-warnline bg-warnwash p-4 text-xs text-ink2">
            <AlertTriangle size={16} className="shrink-0"/>{t.dashboard.windivertOpenFailed}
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
    const currentId = isRunning && status.active_strategy ? status.active_strategy : selectedStrategyId;
    const current = isRunning && status.active_strategy ? activeStrat : selectedStrat;
    const displayStratName = isRunning && status.active_custom_args
      ? t.strategies.goalCustom
      : current?.name || currentId || t.dashboard.defaultStrategy;
    if (!expertLayout) {

      const goals = [
        { key: "youtube", icon: PlaySquare, title: t.strategies.goalYoutube, presetId: "flowseal-alt" },
        { key: "discord", icon: Gamepad2, title: t.strategies.goalDiscord, presetId: "flowseal-fake-tls-auto" },
        { key: "all", icon: Layers, title: t.strategies.goalAll, presetId: "flowseal-alt11" },
        { key: "custom", icon: SlidersHorizontal, title: t.strategies.goalCustom, presetId: null },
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
        <div className="dashboard-board">
          {banners}

          {/* ── Hero: headline over a horizon; the sun is the switch ── */}
          <section className="dawn-panel" data-on={isRunning}>
            <HorizonScene on={isRunning} busy={isTransitioning} label={orbLabel} onToggle={isRunning ? onStop : onStart}/>
            <div className="dawn-copy">
              <div className="dawn-status font-mono">
                <span className={isTransitioning ? 'animate-pulse' : ''}/>
                {disconnected ? t.status.unknown : status.state === 'error' ? t.status.error : statusWord}
                {isRunning && <EngineUptime variant="simple" />}
              </div>
              <h1 aria-live="polite"><span key={heroHeadline}>{heroHeadline}</span></h1>
              <p>{isRunning ? t.dashboard.simpleOnText : heroTransitionText ?? t.dashboard.simpleOffText}</p>
            </div>
            <div className="dawn-controls">
              {/* Strategy: what runs, change it, or let the app pick */}
              <div className="flex items-center gap-1 text-[12.5px] min-w-0">
                <span className="text-ink3 mr-1.5">{t.dashboard.strategyLabel}</span>
                <button
                  type="button"
                  onClick={() => onNavigateTab("presets")}
                  title={`${t.dashboard.changeStrategy} · ${displayStratName}`}
                  className="flex min-w-0 items-center gap-1.5 font-medium text-ink hover:text-sun1 cursor-pointer"
                >
                  <span className="truncate">{displayStratName}</span><ChevronDown size={13} className="shrink-0 text-sun2"/>
                </button>
                <span className="h-4 w-px shrink-0 bg-linestrong mx-2"/>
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
          </section>
          {autoTuneError && <p role="alert" className="text-xs text-rose-300">{autoTuneError}</p>}
          <div className="flex flex-wrap items-center justify-end gap-2">
            <AutoTuneGoalSelect value={autoTuneGoal} onChange={setAutoTuneGoal} disabled={isAutoTuning || isTransitioning} />
            <ProfileComparison disabled={isAutoTuning || isTransitioning} apply={onStartStrategy}/>
          </div>

          {/* ── What to unblock ── */}
          <section>
            <h2 className="t-section-title">{t.strategies.goalTitle}</h2>
            <div className="dashboard-goals">
              {goals.map(g => {
                const isCurrent = g.presetId !== null && !(isRunning && status.active_custom_args) && currentId === g.presetId;
                const missing = g.presetId !== null && !strategies.some((s) => s.id === g.presetId);
                return (
                  <button
                    key={g.key}
                    aria-haspopup={g.presetId ? undefined : 'dialog'}
                    aria-pressed={g.presetId ? isCurrent : undefined}
                    type="button"
                    disabled={isTransitioning || missing}
                    onClick={() => {
                      if (g.presetId) {
                        onStartStrategy(g.presetId);
                      } else {
                        setIsCustomGateOpen(true);
                      }
                    }}
                    className="disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    <g.icon aria-hidden size={16}/>{g.title}
                    {isCurrent && <Check aria-hidden size={14} className="ml-auto"/>}
                    {!g.presetId && <ArrowUpRight aria-hidden size={14} className="ml-auto"/>}
                  </button>
                );
              })}
            </div>
          </section>

          <ServiceCards diagnostics={diagnostics} history={history} onRefresh={onRefreshProbes} refreshing={isRefreshingProbes}/>

          {/* ── Footer notes ── */}
          <section className="dashboard-notes">
            <span>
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
          </section>

          {autoTuneModal}
          {isAppSplitOpen && <React.Suspense fallback={null}>
          <AppSplitModal
            isOpen
            onClose={() => {
              setIsAppSplitOpen(false);
              void refreshAppSplitSummary();
            }}
          />
          </React.Suspense>}
          <TelegramView variant="dashboard" onOpen={openTelegram} />
          {isCustomGateOpen && <React.Suspense fallback={null}>
          <CustomConfigGateModal
            isOpen
            onClose={() => setIsCustomGateOpen(false)}
            onGoExpert={() => {
              setIsCustomGateOpen(false);
              onExpertModeChange?.(true);
              onNavigateTab("presets");
            }}
          />
          </React.Suspense>}
        </div>
      );
    }

    return <>
      {banners}
      <ExpertDashboard
        busy={isTransitioning}
        layout={expertLayout}
        onLayoutChange={onLayoutChange}
        status={status}
        headline={heroHeadline}
        strategy={current}
        strategyName={displayStratName}
        mode={splitTunnelMode}
        watchdog={watchdogOn}
        interval={watchdogIntervalMinutes}
        onToggle={isRunning ? onStop : onStart}
        onNavigate={onNavigateTab}
        diagnostics={diagnostics}
        history={history}
        onRefresh={onRefreshProbes}
        refreshing={isRefreshingProbes}
      />
      {autoTuneModal}
    </>;
  }
);
