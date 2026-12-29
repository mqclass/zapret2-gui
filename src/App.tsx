import React, { useState, useEffect, useRef, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { AnimatePresence, motion } from "framer-motion";
import {
  SupervisorStatus,
  EngineViewStatus,
  EngineSnapshot,
  ClassifierSession,
  DiagnosticsReport,
  LuaStrategy,
  SupervisorStatusResponse,
  ConflictItem,
  SplitTunnelMode,
  AppSettings,
  AutostartStatus,
  SupervisorState,
  UpdateInfo,
  UpdateProgress,
  UpdatePrefs,
  SidecarStatusView,
} from "./types";
import { Sidebar, NavTab, NAV_ORDER } from "./components/Sidebar";
import { createEngineUptime, UptimeContext } from './components/EngineUptime';
import { ThemeContext, ThemeId, applyTheme, readStoredTheme } from "./utils/theme";
import { useUiScale, uiScaleStyle } from "./utils/uiScale";
import { acceptReport, defaultTargets, initialProbes, targets, type Target } from './utils/probeHistory';
import { TopBar } from "./components/TopBar";
import { useAutoTune } from "./components/AutoTuneModal";
import { ConflictBanner } from "./components/ConflictBanner";
import { UpdateBanner } from "./components/UpdateBanner";
import type { UpdatePhase } from "./components/UpdateDialog";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { DashboardView } from "./components/views/DashboardView";
import { FeedbackEngine } from './components/ServiceFeedback';
import { TelegramView } from "./components/views/TelegramView";
import { ExpertJump, type ExpertDestination } from './components/ExpertNav';
import { readLayout } from './components/ExpertLayout';
import { AlertCircle, CheckCircle2, ShieldAlert, X } from "lucide-react";
import { useI18n } from "./i18n";
import { formatErrorMessage, profileCheckError } from "./utils/error";
import { notifyUser, setNotificationsEnabled } from "./utils/notify";
import {
  applyAccent,
  clearDraftAccent,
  clearDraftAccentIf,
  currentAccentFill,
  mirrorAccentToStorage,
  readDraftAccent,
} from "./utils/accent";
import { useWatchdog } from "./utils/useWatchdog";
import { appliedTunnelMode, captureUpdateRun, displayEngine, installDownloadedUpdate, restartAfterSetting, saveTunnelMode, startAndConfirm, stopAndConfirm, UpdateInstallError } from './utils/engineActions';
import { setSoftwarePreference, useReducedMotion } from './utils/useReducedMotion';
import { networkSnapshot, readNetwork, useNetwork } from './utils/network';
import { EngineLogContext, useEngineLogs } from './utils/useEngineLogs';
import { isProbeCycleRunning, liveStatus, onProbeCycleEnd, runningPreset } from "./utils/watchdog";
import { save } from "@tauri-apps/plugin-dialog";

const CommandPalette = React.lazy(() => import('./components/CommandPalette').then(m => ({ default: m.CommandPalette })));
const UpdateDialog = React.lazy(() => import('./components/UpdateDialog').then(m => ({ default: m.UpdateDialog })));
const PresetsView = React.lazy(() => import("./components/views/PresetsView").then(m => ({ default: m.PresetsView })));
const DnsView = React.lazy(() => import("./components/views/DnsView").then(m => ({ default: m.DnsView })));
const DiagnosticsLogsView = React.lazy(() => import("./components/views/DiagnosticsLogsView").then(m => ({ default: m.DiagnosticsLogsView })));
const SettingsView = React.lazy(() => import("./components/views/SettingsView").then(m => ({ default: m.SettingsView })));

const EXPERT_MODE_STORAGE_KEY = "zapret2.expert_mode";

const EASE_OUT = [0.22, 1, 0.36, 1] as const;
const pageVariants = {
  enter: (dir: number) => ({ opacity: 0, y: dir * 7 }),
  center: { opacity: 1, y: 0, transition: { duration: 0.2, ease: EASE_OUT } },
  exit: { opacity: 0, transition: { duration: 0.075 } },
};

export const App: React.FC = () => {
  const reducedMotion = useReducedMotion();
  const network = useNetwork();
  useEffect(() => {
    const refresh = () => { if (!document.hidden) void readNetwork().catch(() => {}); };
    refresh();
    const timer = window.setInterval(refresh, 30_000);
    document.addEventListener('visibilitychange', refresh);
    return () => { window.clearInterval(timer); document.removeEventListener('visibilitychange', refresh); };
  }, []);
  const { t } = useI18n();

  const [activeTab, setActiveTab] = useState<NavTab>("dashboard");
  const pendingJump = useRef<ExpertDestination | null>(null);
  const openSection = useCallback((tab: NavTab, target: ExpertDestination) => {
    pendingJump.current = target;
    setActiveTab(tab);
  }, []);
  const expertJump = React.useMemo(() => ({ open: openSection, pending: pendingJump }), [openSection]);
  // Page transitions slide the way the sidebar moves: down the list →
  // the new page comes from below, up the list → from above.
  const lastTabRef = useRef<NavTab>(activeTab);
  const tabDirRef = useRef(1);
  if (lastTabRef.current !== activeTab) {
    tabDirRef.current = NAV_ORDER.indexOf(activeTab) >= NAV_ORDER.indexOf(lastTabRef.current) ? 1 : -1;
    lastTabRef.current = activeTab;
  }
  const tabDir = tabDirRef.current;
  // Shell view mode (Простой вид / Эксперт). Stage 1 of the redesign:
  // the flag only lives in the shell and is handed to the views; what it
  // shows/hides inside each view lands in later stages. Persisted in
  // localStorage next to the other frontend UI preferences (the accent
  // mirror, the selected host list) — a backend setting would need an
  // IPC/settings change, which the redesign stages deliberately avoid.
  const [expertMode, setExpertMode] = useState<boolean>(() => {
    try {
      return localStorage.getItem(EXPERT_MODE_STORAGE_KEY) === "1";
    } catch {
      return false;
    }
  });
  const [expertLayout, setExpertLayout] = useState(readLayout);
  const handleExpertModeChange = useCallback((expert: boolean) => {
    setExpertMode(expert);
    try {
      localStorage.setItem(EXPERT_MODE_STORAGE_KEY, expert ? "1" : "0");
    } catch {
      /* storage unavailable — the mode just won't persist */
    }
  }, []);

  // Command palette (Ctrl/Cmd+K, Solaris port). Its auto-tune
  // instance lives below, next to handleStartStrategy, which it
  // depends on.
  const [isPaletteOpen, setPaletteOpen] = useState(false);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // e.code, not e.key: on the Russian layout the K key reports
      // "л", and the shortcut would silently die for the main audience.
      if ((e.ctrlKey || e.metaKey) && e.code === "KeyK") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }
      const m = /^Digit([1-9])$/.exec(e.code);
      const tab = m && NAV_ORDER[Number(m[1]) - 1];
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && tab) {
        e.preventDefault();
        setActiveTab(tab);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  const [isElevated, setIsElevated] = useState<boolean>(true);
  // Whether the admin-gate flow applies on this platform (false on
  // Linux, where the GUI is unprivileged by design and the engine runs
  // in zapret2-svc). Defaults to true so the gate behaves as before
  // until the first status poll answers.
  const [adminGateApplicable, setAdminGateApplicable] = useState<boolean>(true);
  const [uptime] = useState(createEngineUptime);
  const statusRevision = useRef(0);
  // Optimistic UI updates and state-only events can still carry the last run's preset.
  const [engineConfirmed, setEngineConfirmed] = useState(false);
  const [status, setStatus] = useState<EngineViewStatus>({
    state: "stopped",
    pid: null,
    active_strategy: null,
    last_engine_error: null,
  });

  const [{ diagnostics, history }, setDiagnostics] = React.useReducer(acceptReport, initialProbes);

  const [strategies, setStrategies] = useState<LuaStrategy[]>([]);
  // Recovery runs once per process and may finish after the user leaves
  // Diagnostics. Keep the result here across tab, view and language changes.
  const recoveryRequested = useRef(false);
  const [recovery, setRecovery] = useState<Pick<ClassifierSession, 'strategy_id'> | null>(null);
  useEffect(() => {
    if (activeTab !== 'diagnostics' || recoveryRequested.current) return;
    recoveryRequested.current = true;
    invoke<ClassifierSession | null>('take_classifier_restored').then(session => {
      if (session?.was_engine_running) setRecovery({ strategy_id: session.strategy_id });
    }).catch(() => { recoveryRequested.current = false; });
  }, [activeTab]);
  const dismissRecovery = useCallback(() => setRecovery(null), []);
  const [selectedStrategyId, setSelectedStrategyId] = useState<string>("flowseal-alt");
  const [conflicts, setConflicts] = useState<ConflictItem[]>([]);
  const conflictRevision = useRef(0);
  const [isResolvingConflicts, setIsResolvingConflicts] = useState<boolean>(false);
  const [isStrayCleaning, setIsStrayCleaning] = useState<boolean>(false);
  const [errorAlert, setErrorAlert] = useState<string | null>(null);
  const [successAlert, setSuccessAlert] = useState<string | null>(null);
  const [isRefreshingProbes, setIsRefreshingProbes] = useState<boolean>(false);
  const [autostart, setAutostart] = useState<AutostartStatus | null>(null);
  const [isTogglingAutostart, setIsTogglingAutostart] = useState(true);
  const [notificationsOn, setNotificationsOn] = useState<boolean>(true);
  const [isTogglingNotifications, setIsTogglingNotifications] = useState<boolean>(false);
  // Wait for the saved preference before arming the first watchdog tick.
  const [watchdogOn, setWatchdogOn] = useState<boolean>(false);
  const [isTogglingWatchdog, setIsTogglingWatchdog] = useState<boolean>(false);
  const [autoHostlistOn, setAutoHostlistOn] = useState<boolean>(true);
  const [isTogglingAutoHostlist, setIsTogglingAutoHostlist] = useState<boolean>(false);
// Engine debug logging (--debug=1). Diagnostics only; off by default.
  const [engineDebug, setEngineDebug] = useState<boolean>(false);
  const [isTogglingEngineDebug, setIsTogglingEngineDebug] = useState<boolean>(false);
  const [monkeyDriverOn, setMonkeyDriverOn] = useState<boolean>(false);
  const [isTogglingMonkeyDriver, setIsTogglingMonkeyDriver] = useState<boolean>(false);
  const [quicToTcpOn, setQuicToTcpOn] = useState<boolean>(false);
  const [isTogglingQuicToTcp, setIsTogglingQuicToTcp] = useState<boolean>(false);
  const [watchdogInterval, setWatchdogInterval] = useState<number>(15);
  // Accent override ("#RRGGBB"); null means the built-in sunrise.
  const [accentColor, setAccentColor] = useState<string | null>(null);
  const [isExportingDiag, setIsExportingDiag] = useState<boolean>(false);
  const [splitTunnelMode, setSplitTunnelMode] = useState<SplitTunnelMode>("full");
  // Admin gate: shown when the app runs without Administrator privileges.
  const [showAdminGate, setShowAdminGate] = useState<boolean>(false);
  // Self-update state.
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [dismissedUpdateVersion, setDismissedUpdateVersion] = useState<string | null>(null);
  const [autoUpdateOn, setAutoUpdateOn] = useState<boolean>(true);
  const [isTogglingAutoUpdate, setIsTogglingAutoUpdate] = useState<boolean>(false);
  const [isCheckingUpdates, setIsCheckingUpdates] = useState<boolean>(false);
  const [dialogUpdate, setDialogUpdate] = useState<UpdateInfo | null>(null);
  const [updatePhase, setUpdatePhase] = useState<UpdatePhase>("confirm");
  const [updateProgress, setUpdateProgress] = useState<UpdateProgress | null>(null);
  const updateAttempt = useRef<'idle' | 'download' | 'cancelled' | 'install'>('idle');
  const [updateError, setUpdateError] = useState<string | null>(null);
  // Tracks the last version we already toasted about, so the 6h schedule
  // does not re-notify for the same release.
  const notifiedUpdateVersionRef = useRef<string | null>(null);

  // Surface the admin gate once the real elevation state is known.
  // Only where the flow applies: on Linux the GUI is never elevated
  // (by design), so opening the gate there would nag on every launch
  // with a relaunch button that cannot work.
  useEffect(() => {
    if (!isElevated && adminGateApplicable) {
      setShowAdminGate(true);
    }
  }, [isElevated, adminGateApplicable]);

  const readAutostart = useCallback(async () => {
    try {
      setAutostart(await invoke<AutostartStatus>('get_autostart_status'));
      return true;
    } catch {
      setAutostart(null);
      return false;
    } finally {
      setIsTogglingAutostart(false);
    }
  }, []);
  useEffect(() => { void readAutostart(); }, [readAutostart]);

  const handleRetryAutostart = useCallback(async () => {
    if (isTogglingAutostart) return;
    setIsTogglingAutostart(true);
    setErrorAlert(null);
    setSuccessAlert(null);
    if (!await readAutostart()) setErrorAlert(t.header.autostartUnverified);
  }, [isTogglingAutostart, readAutostart, t]);

  const handleToggleAutostart = useCallback(async () => {
    if (!autostart || (!autostart.launcher_available && !autostart.enabled)) {
      return handleRetryAutostart();
    }
    if (isTogglingAutostart) return;
    setIsTogglingAutostart(true);
    setErrorAlert(null);
    setSuccessAlert(null);
    try {
      const nextState = !autostart.enabled;
      const res = await invoke<boolean>("set_autostart_status", { enable: nextState });
      setAutostart({ ...autostart, enabled: res });
      setSuccessAlert(
        res ? [t.header.autostartSuccessEnabled, autostart.requires_confirmation && t.header.autostartPrompt].filter(Boolean).join(' ')
          : t.header.autostartSuccessDisabled
      );
    } catch (err: any) {
      const message = formatErrorMessage(err);
      if (message === 'AUTOSTART_OTHER_ACCOUNT') setErrorAlert(t.header.autostartOtherAccount);
      else if (message === 'AUTOSTART_LAUNCHER_MISSING') setErrorAlert(t.header.autostartMissing);
      else if (message === 'AUTOSTART_SESSION_UNKNOWN' || message === 'AUTOSTART_NOT_VERIFIED') {
        setErrorAlert(t.header.autostartUnverified);
      } else setErrorAlert(message);
      await readAutostart();
    } finally {
      setIsTogglingAutostart(false);
    }
  }, [autostart, handleRetryAutostart, isTogglingAutostart, readAutostart, t]);

  const handleToggleNotifications = useCallback(async () => {
    setIsTogglingNotifications(true);
    try {
      const res = await invoke<boolean>("set_notifications_enabled", {
        enable: !notificationsOn,
      });
      setNotificationsOn(res);
      setNotificationsEnabled(res);
    } catch (err: any) {
      console.error("Failed to toggle notifications:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsTogglingNotifications(false);
    }
  }, [notificationsOn]);

  const handleToggleWatchdog = useCallback(async () => {
    setIsTogglingWatchdog(true);
    try {
      const res = await invoke<boolean>("set_watchdog_enabled", {
        enable: !watchdogOn,
      });
      setWatchdogOn(res);
    } catch (err: any) {
      console.error("Failed to toggle watchdog:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsTogglingWatchdog(false);
    }
  }, [watchdogOn]);

  const handleWatchdogInterval = useCallback(async (minutes: number) => {
    try {
      const res = await invoke<number>("set_watchdog_interval", { minutes });
      setWatchdogInterval(res);
    } catch (err: any) {
      console.error("Failed to set watchdog interval:", err);
      setErrorAlert(formatErrorMessage(err));
    }
  }, []);

  // Accent saves are chained in click order: a preset click followed
  // by a custom drag (or vice versa) must reach the backend in the
  // order the user acted, and the UI must apply responses in that
  // same order. Without the chain, two concurrent set_accent_color
  // invokes could resolve out of order and leave the UI showing a
  // color the backend never saved (or vice versa). The chain itself
  // never swallows errors, so callers that revert on failure (the
  // custom picker's flush) still see the rejection.
  const accentSaveChainRef = useRef<Promise<void>>(Promise.resolve());

  const handleAccentChange = useCallback(async (color: string | null) => {
    const run = accentSaveChainRef.current.then(async () => {
      try {
        const res = await invoke<string | null>("set_accent_color", { color });
        setAccentColor(res);
        applyAccent(res);
        // Mirror for the pre-render application on the next launch.
        mirrorAccentToStorage(res);
      } catch (err: any) {
        console.error("Failed to set accent color:", err);
        setErrorAlert(formatErrorMessage(err));
        throw err;
      }
    });
    // Keep the chain alive for later saves even when this one fails.
    accentSaveChainRef.current = run.catch(() => {});
    return run;
  }, []);

  // ---- Theme ------------------------------------------------------------
  // Picking a theme clears a custom accent override so the theme shows
  // as designed; the accent picker in settings can re-tint it after.
  const [theme, setThemeState] = useState<ThemeId>(() => readStoredTheme());
  const accentColorRef = useRef(accentColor);
  accentColorRef.current = accentColor;
  const handleThemeChange = useCallback(
    (id: ThemeId) => {
      applyTheme(id, true);
      setThemeState(id);
      if (accentColorRef.current !== null) {
        void handleAccentChange(null).catch(() => {});
      }
    },
    [handleAccentChange]
  );
  const themeCtx = React.useMemo(
    () => ({ theme, setTheme: handleThemeChange }),
    [theme, handleThemeChange]
  );
  const uiScale = useUiScale();

  // ---- Self-update ----------------------------------------------------

  /**
   * Runs a release check against GitHub.
   *
   * `manual=true` (the "Check for updates" button) surfaces errors and results
   * in the UI. `manual=false` (the 6h schedule) is quiet by design: a blocked
   * GitHub or missing network only logs to the console and retries on the
   * next tick — no error spam.
   */
  const runUpdateCheck = useCallback(
    async (manual: boolean) => {
      if (manual) setIsCheckingUpdates(true);
      try {
        const info = await invoke<UpdateInfo>("check_for_updates");
        setUpdateInfo(info);
        if (info.update_available) {
          // A newer release than the dismissed one re-arms the banner.
          if (notifiedUpdateVersionRef.current !== info.latest_version) {
            notifiedUpdateVersionRef.current = info.latest_version;
            notifyUser(
              t.update.notifyAvailableTitle,
              t.update.notifyAvailableBody.replace("{v}", info.latest_version)
            );
          }
          if (manual) setSuccessAlert(t.update.availableTitle.replace("{v}", info.latest_version));
        } else if (manual) {
          setSuccessAlert(t.update.upToDate);
        }
      } catch (err: any) {
        if (manual) {
          const reason = formatErrorMessage(err);
          if (reason === 'UPDATE_PACKAGE_INCOMPLETE') {
            setUpdateInfo(null);
            setErrorAlert(t.update.incomplete);
          } else setErrorAlert(reason.startsWith('NETWORK:') ? t.update.networkFailed : `${t.update.checkFailed}: ${reason}`);
        } else {
          // Quiet scheduled failure (GitHub blocked / offline): retry later.
          console.debug("Scheduled update check failed (will retry):", err);
        }
      } finally {
        if (manual) setIsCheckingUpdates(false);
      }
    },
    [t]
  );

  const handleCheckUpdates = useCallback(() => {
    setDismissedUpdateVersion(null);
    void runUpdateCheck(true);
  }, [runUpdateCheck]);

  const handleToggleAutoUpdate = useCallback(async () => {
    setIsTogglingAutoUpdate(true);
    try {
      const res = await invoke<boolean>("set_auto_update_enabled", {
        enable: !autoUpdateOn,
      });
      setAutoUpdateOn(res);
    } catch (err: any) {
      console.error("Failed to toggle auto-update:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsTogglingAutoUpdate(false);
    }
  }, [autoUpdateOn]);

  const handleOpenUpdateDialog = useCallback(() => {
    if (!updateInfo?.update_available || updateAttempt.current !== 'idle') return;
    setUpdatePhase("confirm");
    setUpdateProgress(null);
    setUpdateError(null);
    setDialogUpdate(updateInfo);
  }, [updateInfo]);

  const handleDismissUpdate = useCallback(() => {
    setDismissedUpdateVersion(updateInfo?.latest_version ?? null);
  }, [updateInfo]);

  /**
   * Confirmed update flow: download (with progress + SHA256 verification,
   * cancellable), then stop the engine — only now, with the user's explicit
   * consent from the dialog and the verified payload on disk — then atomic
   * install and restart. On success the backend spawns the new version and
   * terminates this process, so this function never returns.
   */
  const handleConfirmUpdate = useCallback(async () => {
    if (!dialogUpdate || updateAttempt.current !== 'idle') return;
    updateAttempt.current = 'download';
    const cancelled = () => updateAttempt.current === 'cancelled';
    const checkCancelled = () => {
      if (cancelled()) throw new Error('DOWNLOAD_CANCELLED');
    };
    setUpdateError(null);
    setUpdateProgress(null);
    setUpdatePhase("downloading");

    let unlisten: (() => void) | undefined;
    let stage: "download" | "install" = "download";
    try {
      const initialRun = await captureUpdateRun();
      checkCancelled();
      unlisten = await listen<UpdateProgress>("update-download-progress", (e) => {
        if (updateAttempt.current === 'download') setUpdateProgress(e.payload);
      });

      checkCancelled();
      await invoke<string>("download_update", { confirmed: dialogUpdate });
      checkCancelled();

      // Check install prerequisites before interrupting an active connection.
      const sidecars = await invoke<SidecarStatusView[]>("get_sidecar_statuses");
      checkCancelled();
      const activeSidecars = sidecars.filter((s) => s.active);
      if (activeSidecars.length > 0) {
        throw new Error(
          `SIDECAR_RUNNING: ${activeSidecars.map((s) => s.name).join(", ")}`
        );
      }

      updateAttempt.current = 'install';
      stage = "install";
      setUpdatePhase("installing");
      await installDownloadedUpdate(initialRun);
    } catch (err: any) {
      const raw = formatErrorMessage(err);
      // User-cancelled download: back to the confirmation step, no error.
      if (/^DOWNLOAD_CANCELLED\b/.test(raw) || cancelled()) {
        setUpdateProgress(null);
        setUpdateError(null);
        setUpdatePhase("confirm");
        return;
      }
      let msg: string;
      if (/sha256 mismatch|STAGED_TAMPERED|checksum mismatch/i.test(raw)) {
        msg = t.update.hashMismatch;
      } else if (/ENGINE_CHANGED/.test(raw)) {
        msg = t.update.runChanged;
      } else if (/PROBE_BUSY|STOP_UNCONFIRMED|SVC_UNREACHABLE/.test(raw)) {
        msg = profileCheckError(raw, t);
      } else if (/UPDATE_NOT_APPLIED/.test(raw)) {
        msg = t.update.installFailed;
      } else if (/UPDATE_PACKAGE_INCOMPLETE/.test(raw)) {
        msg = t.update.incomplete;
      } else if (/UPDATE_BACKUP_CONFLICT/.test(raw)) {
        msg = t.update.backupConflict;
      } else if (/ENGINE_RUNNING/.test(raw)) {
        msg = t.update.engineRunning;
      } else if (/SIDECAR_RUNNING/.test(raw)) {
        const name = raw.split("SIDECAR_RUNNING:")[1]?.trim() || "?";
        msg = t.update.sidecarRunning.replace("{name}", name);
      } else if (/RELEASE_CHANGED/.test(raw)) {
        setUpdateInfo(info => info === dialogUpdate ? null : info);
        msg = t.update.releaseChanged;
      } else if (/NETWORK:/.test(raw)) {
        msg = t.update.networkFailed;
      } else {
        msg =
          stage === "install"
            ? `${t.update.installFailed}: ${raw}`
            : `${t.update.downloadFailed}: ${raw}`;
      }
      if (err instanceof UpdateInstallError) {
        const note = err.recovery === 'restored' ? t.update.restored
          : err.recovery === 'failed' ? t.update.restoreFailed : t.update.runChanged;
        if (note !== msg) msg += ` ${note}`;
      }
      setUpdateError(msg);
      setUpdatePhase("error");
    } finally {
      updateAttempt.current = 'idle';
      if (unlisten) unlisten();
    }
  }, [dialogUpdate, t]);

  /** Aborts an in-flight update download; the backend cleans up temp files. */
  const handleCancelUpdateDownload = useCallback(async () => {
    if (updateAttempt.current !== 'download') return;
    updateAttempt.current = 'cancelled';
    try {
      await invoke("cancel_update_download");
    } catch (err) {
      console.error("Failed to cancel update download:", err);
    }
  }, []);

  // Scheduled update checks: first run ~90s after startup (network settles),
  // then every 30 minutes — each tick only checks when the backend reports
  // the last *successful* check is older than 6h and the toggle is on.
  useEffect(() => {
    let cancelled = false;
    const UPDATE_CHECK_INTERVAL_MS = 6 * 3600 * 1000;

    const maybeScheduledCheck = async () => {
      try {
        const prefs = await invoke<UpdatePrefs>("get_update_prefs");
        if (cancelled) return;
        setAutoUpdateOn(prefs.auto_check_enabled);
        const stale =
          prefs.auto_check_enabled &&
          Date.now() / 1000 - prefs.last_check_epoch >= UPDATE_CHECK_INTERVAL_MS / 1000;
        if (stale) await runUpdateCheck(false);
      } catch (err) {
        if (!cancelled) console.debug("Scheduled update check skipped:", err);
      }
    };

    const timeoutId = window.setTimeout(maybeScheduledCheck, 90_000);
    const intervalId = window.setInterval(maybeScheduledCheck, 30 * 60_000);
    return () => {
      cancelled = true;
      window.clearTimeout(timeoutId);
      window.clearInterval(intervalId);
    };
  }, [runUpdateCheck]);

  // Smart hosts: best-effort daily refresh of community hosts lists.
  // The backend only acts when 24h passed since the last refresh.
  useEffect(() => {
    let cancelled = false;
    const maybeRefreshHosts = async () => {
      try {
        if ((await readNetwork()).economy) return;
        await invoke("maybe_refresh_smart_hosts");
      } catch (err) {
        if (!cancelled) console.debug("Smart hosts refresh skipped:", err);
      }
    };
    const timeoutId = window.setTimeout(maybeRefreshHosts, 120_000);
    const intervalId = window.setInterval(maybeRefreshHosts, 6 * 3600_000);
    return () => {
      cancelled = true;
      window.clearTimeout(timeoutId);
      window.clearInterval(intervalId);
    };
  }, []);

  const handleExportDiagnostics = useCallback(async () => {
    setIsExportingDiag(true);
    try {
      const stamp = new Date()
        .toISOString()
        .slice(0, 19)
        .replace(/[:T]/g, "-");
      const filePath = await save({
        defaultPath: `zapret2-diagnostics-${stamp}.txt`,
        filters: [{ name: "Text", extensions: ["txt"] }],
      });
      if (!filePath) return; // user cancelled the dialog
      await invoke<string>("export_diagnostics_bundle", { path: filePath });
      setSuccessAlert(t.settingsTab.exportDiagSuccess);
      notifyUser(t.settingsTab.exportDiagTitle, t.settingsTab.exportDiagSuccess);
    } catch (err: any) {
      console.error("Failed to export diagnostics:", err);
      setErrorAlert(`${t.settingsTab.exportDiagError}: ${formatErrorMessage(err)}`);
    } finally {
      setIsExportingDiag(false);
    }
  }, [t]);

  const lastMetrics = useRef<Partial<Record<Target, number>>>({});
  const metricsRevision = useRef(0);
  const refreshPending = useRef<number>();
  const refreshTimer = useRef<number>();
  const scheduleMetrics = useRef<() => void>();
  const handleRefreshProbes = useCallback(async () => {
    const revision = metricsRevision.current;
    if (refreshPending.current === revision || isProbeCycleRunning()) return;
    window.clearTimeout(refreshTimer.current);
    refreshTimer.current = undefined;
    refreshPending.current = revision;
    setIsRefreshingProbes(true);
    try {
      const updated = await invoke<DiagnosticsReport>("refresh_probes");
      if (updated && revision === metricsRevision.current && !isProbeCycleRunning()) {
        const now = performance.now();
        for (const id of targets) lastMetrics.current[id] = now;
        setDiagnostics(updated);
      }
    } catch (e) {
      if (formatErrorMessage(e) !== 'ENGINE_CHANGED') console.error("Failed to refresh probes:", e);
    } finally {
      if (refreshPending.current === revision) {
        refreshPending.current = undefined;
        setIsRefreshingProbes(false);
        scheduleMetrics.current?.();
      }
    }
  }, []);

  const invalidateMetrics = useCallback(() => {
    metricsRevision.current++;
    window.clearTimeout(refreshTimer.current);
    refreshTimer.current = undefined;
    refreshPending.current = undefined;
    setIsRefreshingProbes(false);
    lastMetrics.current = {};
    setDiagnostics(null);
  }, []);

  useEffect(() => { invalidateMetrics(); }, [network?.id, invalidateMetrics]);

  // Treat a fast stop/start pair as one change. If nobody is displaying
  // measurements, let the next visible panel request just its own services.
  const scheduleRefresh = useCallback(() => {
    invalidateMetrics();
    if (document.hidden || isProbeCycleRunning() || networkSnapshot()?.economy) return;
    refreshTimer.current = window.setTimeout(() => {
      refreshTimer.current = undefined;
      if (!document.hidden && scheduleMetrics.current && !networkSnapshot()?.economy) void handleRefreshProbes();
    }, 1000);
  }, [handleRefreshProbes, invalidateMetrics]);
  useEffect(() => () => window.clearTimeout(refreshTimer.current), []);

  const showLogs = activeTab === 'diagnostics' || activeTab === 'telegram' ||
    (activeTab === 'dashboard' && expertMode && !expertLayout.hidden.includes('logs'));
  const { logStore, handleRefreshLogs, isRefreshingLogs, handleClearLogs, addWarning } = useEngineLogs(showLogs, setErrorAlert);

  // A slow attach must not let a heartbeat re-enable the controls mid-command.
  const engineTransitionRef = useRef(false);
  const readAfterCommand = useRef<() => void>();
  // State events can precede the reply and the final live status check.
  // Keep the controls disabled for as long as their handlers reject clicks.
  const [commandPending, setCommandPending] = useState(false);
  const setEngineTransition = useCallback((pending: boolean) => {
    engineTransitionRef.current = pending;
    setCommandPending(pending);
    if (!pending) readAfterCommand.current?.();
  }, []);

  // Only the dashboard and diagnostics consume periodic light measurements.
  // Manual deep checks and the watchdog have independent schedules.
  const visibleTargets = activeTab === 'diagnostics' ? (expertMode ? targets : defaultTargets)
    : activeTab !== 'dashboard' ? null
    : !expertMode ? defaultTargets
    : expertLayout.hidden.includes('services') ? null : expertLayout.services;
  const changingEngine = commandPending || status.state === 'starting' || status.state === 'stopping';
  useEffect(() => {
    if (!visibleTargets?.length || changingEngine || !network) return;
    let disposed = false;
    let pending = false;
    let timer: number | undefined;
    const nextCheck = (id: Target) => (lastMetrics.current[id] ?? -Infinity) + (network?.economy ? 300_000 : 30_000);
    const schedule = () => {
      window.clearTimeout(timer);
      if (disposed || pending || document.hidden || isProbeCycleRunning() ||
        refreshPending.current !== undefined || refreshTimer.current !== undefined) return;
      const wait = Math.max(0, Math.min(...visibleTargets.map(nextCheck)) - performance.now());
      timer = window.setTimeout(async () => {
        if (disposed || document.hidden) return;
        const now = performance.now();
        const due = visibleTargets.filter(id => nextCheck(id) <= now);
        if (!due.length) return schedule();
        if (isProbeCycleRunning() || refreshPending.current !== undefined || refreshTimer.current !== undefined) return;
        pending = true;
        const revision = metricsRevision.current;
        try {
          const report = await invoke<DiagnosticsReport>('get_probe_metrics', { targets: due });
          if (!disposed && revision === metricsRevision.current && !isProbeCycleRunning()) {
            const received = performance.now();
            for (const id of due) lastMetrics.current[id] = received;
            setDiagnostics(report);
          }
        } catch (error) {
          if (formatErrorMessage(error) === 'ENGINE_CHANGED' || revision !== metricsRevision.current) return;
          console.error('Failed to refresh service metrics:', error);
          if (!disposed) for (const id of due) lastMetrics.current[id] = performance.now();
        } finally {
          pending = false;
          schedule();
        }
      }, wait);
    };
    scheduleMetrics.current = schedule;
    const unsubscribe = onProbeCycleEnd(schedule);
    schedule();
    document.addEventListener('visibilitychange', schedule);
    return () => {
      disposed = true;
      unsubscribe();
      scheduleMetrics.current = undefined;
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', schedule);
    };
  }, [visibleTargets, changingEngine, network?.economy, network?.id, network != null]);

  // Initial data loading and event subscriptions
  useEffect(() => {
    let disposed = false;
    // Avoid dispatching a shell update at all when only the clocks or the
    // backend log count changed. Commands and events invalidate this snapshot
    // even when the next heartbeat returns to the same state as the last one.
    let applied: { revision: number; status: EngineViewStatus; fresh: boolean } | undefined;
    let privileges: { is_elevated: boolean; admin_gate_applicable: boolean } | undefined;
    const acceptPrivileges = ({ is_elevated, admin_gate_applicable }: NonNullable<typeof privileges>) => {
      if (privileges?.is_elevated !== is_elevated) setIsElevated(is_elevated);
      if (privileges?.admin_gate_applicable !== admin_gate_applicable) setAdminGateApplicable(admin_gate_applicable);
      privileges = { is_elevated, admin_gate_applicable };
    };
    const acceptStatus = (next: SupervisorStatus | null, fresh: boolean) => {
      const status = displayEngine(next, fresh);
      const { state, pid, active_strategy, active_custom_args, last_engine_error, split_tunnel_applied_mode } = status;
      uptime.publish(state === 'running' && next ? next.uptime_secs : 0);
      const prev = applied?.revision === statusRevision.current ? applied.status : undefined;
      if (!prev || applied?.fresh !== fresh) {
        setEngineConfirmed(fresh);
        if (applied) applied.fresh = fresh;
      }
      // A service reconnect can reveal a new process without a state event.
      if (prev && (prev.pid !== pid || prev.state !== state || prev.active_strategy !== active_strategy ||
        !!prev.active_custom_args !== !!active_custom_args)) {
        if (!fresh || state === 'starting' || state === 'stopping') invalidateMetrics();
        else scheduleRefresh();
      }
      if (prev && prev.state === state && prev.pid === pid && prev.active_strategy === active_strategy &&
        prev.active_custom_args === active_custom_args && prev.last_engine_error === last_engine_error &&
        prev.split_tunnel_applied_mode === split_tunnel_applied_mode) return;
      applied = { revision: statusRevision.current, status, fresh };
      setStatus(status);
    };
    // The 1.6.0 service still sends the old voice API result under the same
    // wire key. Let the GUI's visible_report supply a consistent set instead.
    const unlistenProbesPromise = listen<DiagnosticsReport>("probe-update", (event) => {
      if (disposed || isProbeCycleRunning() || refreshTimer.current !== undefined ||
        engineTransitionRef.current || event.payload.discord_voice?.target !== 'Discord CDN') return;
      setDiagnostics(event.payload);
    });

    // Load saved settings once and reuse the promise (Split-Tunneling / Game Mode)
    const settingsPromise = invoke<AppSettings>("get_app_settings");
    settingsPromise
      .then((cfg) => {
        if (!disposed && cfg) {
          setSplitTunnelMode(cfg.split_tunnel_mode);
          const notifEnabled = cfg.notifications_enabled ?? true;
          setNotificationsOn(notifEnabled);
          setNotificationsEnabled(notifEnabled);
          setWatchdogOn(cfg.watchdog_enabled ?? true);
          if (typeof cfg.software_rendering === 'boolean') setSoftwarePreference(cfg.software_rendering);
          setWatchdogInterval(cfg.watchdog_interval_minutes ?? 15);
          setAutoHostlistOn(cfg.auto_hostlist_enabled ?? true);
          setEngineDebug(cfg.engine_debug ?? false);
          setMonkeyDriverOn(cfg.monkey_driver ?? false);
          setQuicToTcpOn(cfg.quic_to_tcp ?? false);
          const accent = cfg.accent_color ?? null;
          setAccentColor(accent);
          applyAccent(accent);
          // Backend value confirms (or corrects) the early-boot mirror.
          mirrorAccentToStorage(accent);
          // One-shot recovery of a custom color drafted but never
          // flushed (app closed inside the debounce): the draft key
          // only ever holds a value the backend has not confirmed, so
          // saving it now converges UI and backend instead of silently
          // dropping the pick. The key is cleared either way so a
          // failing backend cannot re-nag on every launch.
          const draft = readDraftAccent();
          if (draft) {
            if (
              draft.toLowerCase() ===
              currentAccentFill(accent).toLowerCase()
            ) {
              clearDraftAccentIf(draft);
            } else {
              setAccentColor(draft);
              applyAccent(draft);
              void handleAccentChange(draft).then(
                () => clearDraftAccentIf(draft),
                () => clearDraftAccentIf(draft)
              );
            }
          } else {
            // No valid draft: clears a malformed leftover, if any.
            clearDraftAccent();
          }
        }
      })
      .catch((err) => console.error("Failed to fetch app settings:", err));

    // 2. Discover strategies
    invoke<LuaStrategy[]>("list_strategies")
      .then((strats) => {
        if (disposed) return;
        setStrategies(strats);
        if (strats.length > 0) {
          settingsPromise
            .then((cfg) => {
              if (cfg?.last_strategy_id) {
                const matched = strats.find((s) => s.id === cfg.last_strategy_id);
                if (matched) {
                  setSelectedStrategyId(matched.id);
                  return;
                }
              }
              const defaultStrat = strats.find((s) => s.id === "flowseal-alt") || strats[0];
              if (defaultStrat) {
                setSelectedStrategyId(defaultStrat.id);
              }
            })
            .catch(() => {
              const defaultStrat = strats.find((s) => s.id === "flowseal-alt") || strats[0];
              if (defaultStrat) {
                setSelectedStrategyId(defaultStrat.id);
              }
            });
        }
      })
      .catch((err) => {
        console.error("Failed to discover Lua strategies:", err);
      });

    // 3. Listen for supervisor state transitions
    const unlistenStatePromise = listen<SupervisorState>("state-changed", (event) => {
      if (disposed) return;
      statusRevision.current++;
      setEngineConfirmed(false);
      if (event.payload !== 'running') uptime.publish(0);
      // The event carries no launch mode. Wait for a fresh snapshot before
      // displaying the previous process's mode as active on a new run.
      setStatus(prev => ({ ...prev, state: event.payload, split_tunnel_applied_mode: null }));
      if (event.payload === 'starting' || event.payload === 'stopping') invalidateMetrics();
      else scheduleRefresh();
    });

    // Lightweight heartbeat: supervisor state + elevation only (no process snapshot).
    // Conflict scanning is expensive (full process enumeration) — poll it rarely.
    let polling = false;
    const pollStatus = () => {
      if (document.hidden || polling || disposed || engineTransitionRef.current) return;
      polling = true;
      const revision = statusRevision.current;
      invoke<SupervisorStatusResponse>("get_supervisor_status")
        .then((res) => {
          if (disposed || document.hidden || revision !== statusRevision.current) return;
          acceptPrivileges(res);
          acceptStatus(res.supervisor, res.supervisor_fresh);
        })
        .catch(() => {
          if (disposed || document.hidden || revision !== statusRevision.current) return;
          acceptStatus(null, false);
        })
        .finally(() => { polling = false; });
    };
    readAfterCommand.current = pollStatus;
    let scanning = false;
    let lastScan = -Infinity;
    const scanConflicts = () => {
      if (document.hidden || scanning || disposed) return;
      scanning = true;
      const revision = ++conflictRevision.current;
      lastScan = performance.now();
      invoke<ConflictItem[]>("scan_conflicts")
        .then((res) => {
          if (disposed || revision !== conflictRevision.current) return;
          setConflicts(prev => prev.length === res.length && prev.every((item, i) =>
            item.name === res[i].name && item.pid === res[i].pid &&
            item.kind === res[i].kind && item.description === res[i].description) ? prev : res);
        })
        .catch(() => {})
        .finally(() => { scanning = false; });
    };
    let heartbeat: number | undefined;
    let conflictsTimer: number | undefined;
    const scheduleForeground = () => {
      window.clearInterval(heartbeat);
      window.clearInterval(conflictsTimer);
      if (document.hidden || disposed) return;
      heartbeat = window.setInterval(pollStatus, 2500);
      conflictsTimer = window.setInterval(scanConflicts, 60000);
    };
    const onVisibility = () => {
      scheduleForeground();
      if (document.hidden) return;
      pollStatus();
      if (performance.now() - lastScan >= 60000) scanConflicts();
    };
    // Use the same fast path on first paint and resume. The dashboard already
    // requests fresh metrics and doesn't use the binary discovery snapshot.
    onVisibility();
    document.addEventListener("visibilitychange", onVisibility);

    return () => {
      disposed = true;
      document.removeEventListener("visibilitychange", onVisibility);
      clearInterval(heartbeat);
      readAfterCommand.current = undefined;
      clearInterval(conflictsTimer);
      unlistenStatePromise.then((unlisten) => unlisten());
      unlistenProbesPromise.then((unlisten) => unlisten());
    };
  }, [invalidateMetrics, scheduleRefresh, uptime]);

  // Auto-dismiss alerts after timeout
  useEffect(() => {
    if (successAlert) {
      const timer = setTimeout(() => setSuccessAlert(null), 4000);
      return () => clearTimeout(timer);
    }
  }, [successAlert]);

  useEffect(() => {
    if (errorAlert) {
      const timer = setTimeout(() => setErrorAlert(null), 8000);
      return () => clearTimeout(timer);
    }
  }, [errorAlert]);

  const handleStart = useCallback(async (customArgs?: string[]) => {
    if (engineTransitionRef.current) return;
    setEngineTransition(true);
    statusRevision.current++;
    setEngineConfirmed(false);
    uptime.publish(0);
    setErrorAlert(null);
    setSuccessAlert(null);
    setStatus((prev) => ({ ...prev, state: "starting" }));
    try {
      const current = await startAndConfirm(selectedStrategyId || null, undefined, customArgs);
      setStatus({ ...current, last_engine_error: null });
      const stratName =
        strategies.find((s) => s.id === selectedStrategyId)?.name || selectedStrategyId || "";
      notifyUser(
        t.notify.engineStartedTitle,
        stratName ? `${t.notify.engineStartedBody}: ${stratName}` : t.notify.engineStartedBody
      );
      scheduleRefresh();
    } catch (err: any) {
      console.error("Failed to start bypass:", err);
      const msg = profileCheckError(err, t);
      setErrorAlert(msg);
      notifyUser(t.notify.engineErrorTitle, msg);
      if (formatErrorMessage(err).includes("ADMIN_REQUIRED")) {
        setShowAdminGate(true);
      }
      setStatus(prev => prev.state === 'starting' ? { ...prev, state: 'error' } : prev);
    } finally {
      setEngineTransition(false);
    }
  }, [selectedStrategyId, scheduleRefresh, strategies, t, uptime, setEngineTransition]);

  const handleStartStrategy = useCallback(async (strategyId: string, opts?: { silent?: boolean; expected?: EngineSnapshot }) => {
    const comparison = !opts?.silent && opts?.expected;
    if (engineTransitionRef.current) {
      if (comparison) throw new Error('PROBE_BUSY');
      return;
    }
    setEngineTransition(true);
    statusRevision.current++;
    setEngineConfirmed(false);
    if (!opts?.expected) uptime.publish(0);
    setErrorAlert(null);
    setSuccessAlert(null);
    if (!opts?.expected) setStatus((prev) => ({ ...prev, state: "starting" }));
    try {
      const current = await startAndConfirm(strategyId, opts?.expected);
      setStatus({ ...current, last_engine_error: null });
      setSelectedStrategyId(strategyId);
      const stratName = strategies.find((s) => s.id === strategyId)?.name || strategyId;
      // The watchdog speaks for itself with its own toast after
      // verifying the switch: a second engine-started toast from the
      // cycle, the restore, or the apply would double-notify.
      if (!opts?.silent) {
        notifyUser(
          t.notify.engineStartedTitle,
          `${t.notify.engineStartedBody}: ${stratName}`
        );
      }
      scheduleRefresh();
    } catch (err: any) {
      if (comparison) {
        // Keep the dialog open with its own error and reconcile with the service.
        scheduleRefresh();
        if (formatErrorMessage(err).includes('ADMIN_REQUIRED')) setShowAdminGate(true);
        throw err;
      }
      if (opts?.expected && formatErrorMessage(err) === 'ENGINE_CHANGED') return;
      console.error("Failed to start strategy:", err);
      const msg = profileCheckError(err, t);
      setErrorAlert(msg);
      notifyUser(t.notify.engineErrorTitle, msg);
      if (formatErrorMessage(err).includes("ADMIN_REQUIRED")) {
        setShowAdminGate(true);
      }
      if (!opts?.expected) setStatus(prev => prev.state === 'starting' ? { ...prev, state: 'error' } : prev);
    } finally {
      setEngineTransition(false);
    }
  }, [scheduleRefresh, strategies, t, uptime, setEngineTransition]);

  // The palette's own auto-tune instance — the same cycle the
  // dashboard and diagnostics buttons run, with pre-check errors
  // landing in the global alert.
  const paletteAutoTune = useAutoTune({
    onSelectAndStartStrategy: handleStartStrategy,
    onNavigateTab: setActiveTab,
    onError: setErrorAlert,
  });
  // Stable palette callbacks (the palette is memoized; inline
  // closures would re-render it and re-subscribe its Esc listener
  // on every App render).
  const handleClosePalette = useCallback(() => setPaletteOpen(false), []);
  const handleOpenPalette = useCallback(() => setPaletteOpen(true), []);
  const handleStartFromPalette = useCallback(() => handleStart(), [handleStart]);
  const handleToggleExpertFromPalette = useCallback(
    () => handleExpertModeChange(!expertMode),
    [handleExpertModeChange, expertMode]
  );

  // Strategy watchdog: background light checks + auto-escalation on
  // confirmed degradation. Hook only, no UI of its own.
  useWatchdog({
    enabled: watchdogOn && network != null && !network.economy,
    intervalMinutes: watchdogInterval,
    strategies,
    onApplyStrategy: handleStartStrategy,
    networkId: network?.id ?? null,
  });

  const handleStop = useCallback(async () => {
    if (engineTransitionRef.current) return;
    setEngineTransition(true);
    statusRevision.current++;
    setEngineConfirmed(false);
    uptime.publish(0);
    setErrorAlert(null);
    setSuccessAlert(null);
    setStatus((prev) => ({ ...prev, state: "stopping" }));
    try {
      const stopped = await stopAndConfirm();
      setStatus({ ...stopped, last_engine_error: null });
      notifyUser(t.notify.engineStoppedTitle, t.notify.engineStoppedBody);
    } catch (err: any) {
      console.error("Failed to stop bypass:", err);
      setErrorAlert(profileCheckError(err, t));
    } finally {
      setEngineTransition(false);
      scheduleRefresh();
    }
  }, [scheduleRefresh, t, uptime, setEngineTransition]);

  const handleModeChange = useCallback(async (mode: SplitTunnelMode, expected?: Awaited<ReturnType<typeof liveStatus>>) => {
    if (engineTransitionRef.current) throw new Error('PROBE_BUSY');
    setEngineTransition(true);
    statusRevision.current++;
    if (expected) setEngineConfirmed(false);
    setErrorAlert(null);
    setSuccessAlert(null);
    try {
      await saveTunnelMode(mode, setSplitTunnelMode, expected);
    } catch (err) {
      setErrorAlert(profileCheckError(err, t));
      throw err;
    } finally {
      setEngineTransition(false);
      scheduleRefresh();
    }
  }, [scheduleRefresh, setEngineTransition, t]);

  const captureSettingRun = useCallback(async () => {
    if (engineTransitionRef.current || status.state !== 'running' || status.active_custom_args) return null;
    const current = await liveStatus().catch(() => null);
    return current && runningPreset(current) ? current : null;
  }, [status.state, status.active_custom_args]);

  const restartSettingRun = useCallback(async (before: Awaited<ReturnType<typeof captureSettingRun>>) => {
    if (!before || engineTransitionRef.current) return;
    setEngineTransition(true);
    statusRevision.current++;
    setEngineConfirmed(false);
    try {
      await restartAfterSetting(before);
    } catch (error) {
      throw new Error(profileCheckError(error, t));
    } finally {
      setEngineTransition(false);
      scheduleRefresh();
    }
  }, [scheduleRefresh, t, setEngineTransition]);

  // Auto-hostlist toggle: the setting shapes the engine's argument
  // list, so it only takes effect at engine start. When the engine
  // is running, restart it on the active strategy right away —
  // otherwise the switch would look dead until the next manual
  // start (auto-hostlist design §5). Exception: a run started with
  // one-off custom arguments reports a stand-in active_strategy, so
  // restarting would silently swap the user's custom config for
  // that preset — there the setting is only saved and applies at
  // the next manual start.
  const handleToggleAutoHostlist = useCallback(async () => {
    setIsTogglingAutoHostlist(true);
    try {
      const before = await captureSettingRun();
      const res = await invoke<boolean>("set_auto_hostlist_enabled", {
        enable: !autoHostlistOn,
      });
      setAutoHostlistOn(res);
      await restartSettingRun(before);
    } catch (err: any) {
      console.error("Failed to toggle auto-hostlist:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsTogglingAutoHostlist(false);
    }
  }, [autoHostlistOn, captureSettingRun, restartSettingRun]);

// Engine debug toggle: the setting shapes the engine's argument list
  // (--debug=1 vs --debug=0), so it only takes effect at engine start.
  // When the engine is running, restart it on the active strategy right
  // away; otherwise the switch would look dead until the next manual start.
  // Exception: a run started with one-off custom arguments reports a
  // stand-in active_strategy, so restarting would silently swap the user's
  // custom config for that preset — there the setting is only saved and
  // applies at the next manual start.
  const handleToggleEngineDebug = useCallback(async () => {
    setIsTogglingEngineDebug(true);
    try {
      const before = await captureSettingRun();
      const res = await invoke<boolean>("set_engine_debug", {
        enable: !engineDebug,
      });
      setEngineDebug(res);
      await restartSettingRun(before);
    } catch (err: any) {
      console.error("Failed to toggle engine debug:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsTogglingEngineDebug(false);
    }
  }, [engineDebug, captureSettingRun, restartSettingRun]);

  // Same shape as the auto-hostlist toggle: the setting is consumed at
  // engine start (it shapes binary resolution), so a running engine is
  // restarted — except for a one-off custom-args run, where restarting
  // would silently swap the custom config for the stand-in preset.
  const handleToggleMonkeyDriver = useCallback(async () => {
    setIsTogglingMonkeyDriver(true);
    try {
      const before = await captureSettingRun();
      const res = await invoke<boolean>("set_monkey_driver_enabled", {
        enable: !monkeyDriverOn,
      });
      setMonkeyDriverOn(res);
      await restartSettingRun(before);
    } catch (err: any) {
      console.error("Failed to toggle hidden driver:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsTogglingMonkeyDriver(false);
    }
  }, [monkeyDriverOn, captureSettingRun, restartSettingRun]);

  // Same shape as the monkey toggle, with one difference: on a
  // Flowseal (winws) strategy the setting changes nothing — the drop
  // desync is Lua-only — so a running Flowseal engine is NOT
  // restarted (it would be downtime for nothing). The setting is
  // still saved and applies at the next start on a winws2 strategy.
  const handleToggleQuicToTcp = useCallback(async () => {
    setIsTogglingQuicToTcp(true);
    try {
      const before = await captureSettingRun();
      const res = await invoke<boolean>("set_quic_to_tcp_enabled", {
        enable: !quicToTcpOn,
      });
      setQuicToTcpOn(res);
      const activeEngine = strategies.find(
        (s) => s.id === before?.active_strategy
      )?.engine;
      if (activeEngine !== 'winws') await restartSettingRun(before);
    } catch (err: any) {
      console.error("Failed to toggle QUIC→TCP mode:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsTogglingQuicToTcp(false);
    }
  }, [quicToTcpOn, strategies, captureSettingRun, restartSettingRun]);

  const handleRelaunchElevated = useCallback(async () => {
    try {
      await invoke("relaunch_elevated");
    } catch (err: any) {
      console.error("Failed to relaunch elevated:", err);
      setErrorAlert(formatErrorMessage(err));
    }
  }, []);

  const handleKillStray = useCallback(async () => {
    setIsStrayCleaning(true);
    try {
      const count = await invoke<number>("kill_stray_processes");
      if (count > 0) {
        setSuccessAlert(`${t.alerts.strayTerminated} ${count}`);
        addWarning(`Terminated ${count} orphaned winws2.exe process(es)`);
      }
    } catch (err: any) {
      console.error("Failed to kill stray processes:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsStrayCleaning(false);
    }
  }, [t.alerts.strayTerminated, addWarning]);

  const handleResolveConflicts = useCallback(async () => {
    setIsResolvingConflicts(true);
    setErrorAlert(null);
    try {
      const resolved = await invoke<number>("resolve_conflicts");
      setSuccessAlert(`${t.alerts.conflictsResolved} ${resolved}. ${t.conflicts.successMessage}`);
      const revision = ++conflictRevision.current;
      const refreshed = await invoke<ConflictItem[]>("scan_conflicts");
      if (revision === conflictRevision.current) setConflicts(refreshed);
    } catch (err: any) {
      console.error("Failed to resolve conflicts:", err);
      setErrorAlert(formatErrorMessage(err));
    } finally {
      setIsResolvingConflicts(false);
    }
  }, [t.alerts.conflictsResolved, t.conflicts.successMessage]);

  const handleSaveCustomProfile = useCallback(async (strategy: LuaStrategy) => {
    setErrorAlert(null);
    try {
      const updated = await invoke<LuaStrategy[]>("save_custom_profile", { strategy });
      setStrategies(updated);
      setSelectedStrategyId(strategy.id);
      setSuccessAlert(`${t.alerts.configSaved}: "${strategy.name}"`);
    } catch (err: any) {
      console.error("Failed to save custom profile:", err);
      setErrorAlert(formatErrorMessage(err));
    }
  }, [t.alerts.configSaved]);

  const handleDeleteCustomProfile = useCallback(async (id: string) => {
    setErrorAlert(null);
    try {
      const updated = await invoke<LuaStrategy[]>("delete_custom_profile", { id });
      setStrategies(updated);
      if (selectedStrategyId === id) {
        const fallback = updated.find((s) => s.id === "flowseal-general") || updated[0];
        if (fallback) {
          setSelectedStrategyId(fallback.id);
        }
      }
      setSuccessAlert(t.alerts.configDeleted);
    } catch (err: any) {
      console.error("Failed to delete custom profile:", err);
      setErrorAlert(formatErrorMessage(err));
    }
  }, [selectedStrategyId, t.alerts.configDeleted]);

  return (
    <ThemeContext.Provider value={themeCtx}>
    <UptimeContext.Provider value={uptime}>
    <div
      data-engine={status.state === "running" ? "on" : "off"}
      style={uiScaleStyle(uiScale)}
      className="app-bg flex h-screen w-screen overflow-hidden font-sans text-ink select-none"
    >
      {/* Sidebar Navigation — floating frosted panel */}
      <Sidebar
        activeTab={activeTab}
        onTabChange={setActiveTab}
        state={status.state}
        serviceUnavailable={status.state === 'error' && status.last_engine_error === 'service_unavailable'}
        splitTunnelMode={appliedTunnelMode(status)}
        isElevated={isElevated}
        expertMode={expertMode}
        onExpertModeChange={handleExpertModeChange}
      />

      {/* Main Content Area — floating panel */}
      <div className="flex-1 flex flex-col min-w-0 h-full overflow-hidden">
        {/* Top Header Bar */}
        <div className="relative z-50">
          <TopBar
            activeTab={activeTab}
            isElevated={isElevated}
            onRelaunchElevated={handleRelaunchElevated}
            autostart={autostart}
            onToggleAutostart={autostart?.launcher_available ? handleToggleAutostart : handleRetryAutostart}
            isTogglingAutostart={isTogglingAutostart}
            onKillStray={handleKillStray}
            isStrayCleaning={isStrayCleaning}
            onNavigateTab={setActiveTab}
            onOpenPalette={handleOpenPalette}
          />
        </div>

        {/* Scrollable View Area — crossfade/slide between tabs */}
        <EngineLogContext.Provider value={logStore}>
        <AnimatePresence mode="wait" custom={tabDir}>
        <motion.main
          key={activeTab}
          custom={tabDir}
          variants={pageVariants}
          initial={reducedMotion ? false : 'enter'}
          animate="center"
          exit={reducedMotion ? undefined : 'exit'}
          className="app-view relative z-10 flex-1 overflow-y-auto space-y-4"
        >
          <ErrorBoundary key={activeTab} label={activeTab}>
          {/* Conflicting Software Warning Banner */}
          <ConflictBanner
            conflicts={conflicts}
            onResolve={handleResolveConflicts}
            isResolving={isResolvingConflicts}
          />

          {/* Update availability banner (announces only — no silent
              downloads). Global, above every tab, like the conflict
              banner — it used to live in DashboardView only. */}
          {updateInfo?.update_available &&
            !(
              dismissedUpdateVersion &&
              updateInfo.latest_version === dismissedUpdateVersion
            ) && (
              <UpdateBanner
                info={updateInfo}
                onOpenDialog={handleOpenUpdateDialog}
                onDismiss={handleDismissUpdate}
              />
            )}

          <React.Suspense fallback={<div role="status" className="p-6 text-center text-ink3">…</div>}>
          <ExpertJump.Provider value={expertJump}>
          <FeedbackEngine.Provider value={engineConfirmed ? status : null}>
          {activeTab === "dashboard" && (
            <DashboardView
              isTransitioning={changingEngine}
              expertLayout={expertMode ? expertLayout : undefined}
              onLayoutChange={setExpertLayout}
              status={status}
              diagnostics={diagnostics}
              history={history}
              strategies={strategies}
              selectedStrategyId={selectedStrategyId}
              splitTunnelMode={splitTunnelMode}
              onStart={handleStart}
              onStop={handleStop}
              onStartStrategy={handleStartStrategy}
              onRefreshProbes={handleRefreshProbes}
              isRefreshingProbes={isRefreshingProbes}
              onNavigateTab={setActiveTab}
              watchdogOn={watchdogOn}
              watchdogIntervalMinutes={watchdogInterval}
              onExpertModeChange={handleExpertModeChange}
            />
          )}

          {activeTab === "presets" && (
            <PresetsView
              expertMode={expertMode}
              strategies={strategies}
              selectedStrategyId={selectedStrategyId}
              activeStrategyId={status.active_strategy}
              supervisorState={status.state}
              onSelectStrategy={setSelectedStrategyId}
              onStartStrategy={handleStartStrategy}
              onStopStrategy={handleStop}
              onStart={handleStart}
              onSaveCustomProfile={handleSaveCustomProfile}
              onDeleteCustomProfile={handleDeleteCustomProfile}
              disabled={changingEngine || (status.state === 'running' && !engineConfirmed)}
              splitTunnelMode={splitTunnelMode}
              appliedMode={appliedTunnelMode(status)}
              activePid={status.pid}
              activeCustomArgs={status.active_custom_args ?? false}
              onModeChange={handleModeChange}
              autoHostlistOn={autoHostlistOn}
              onToggleAutoHostlist={handleToggleAutoHostlist}
              onExpertModeChange={handleExpertModeChange}
            />
          )}

          {activeTab === "diagnostics" && (
            <DiagnosticsLogsView
              recovery={recovery}
              onDismissRecovery={dismissRecovery}
              expertMode={expertMode}
              diagnostics={diagnostics}
              onRefreshProbes={handleRefreshProbes}
              isRefreshingProbes={isRefreshingProbes}
              onSelectAndStartStrategy={handleStartStrategy}
              onNavigateTab={setActiveTab}
              onClearLogs={handleClearLogs}
              onRefreshLogs={handleRefreshLogs}
              isRefreshingLogs={isRefreshingLogs}
              strategies={strategies}
              onExpertModeChange={handleExpertModeChange}
            />
          )}

          {activeTab === "dns" && (
            <DnsView
              expertMode={expertMode}
              onExpertModeChange={handleExpertModeChange}
            />
          )}

          {activeTab === "telegram" && <TelegramView onRefreshLogs={handleRefreshLogs} />}

          {activeTab === "settings" && (
            <SettingsView
              expertMode={expertMode}
              onExpertModeChange={handleExpertModeChange}
              isElevated={isElevated}
              adminGateApplicable={adminGateApplicable}
              engineRunning={
                status.state === "running" || status.state === "starting"
              }
              onRelaunchElevated={handleRelaunchElevated}
              autostart={autostart}
              onToggleAutostart={handleToggleAutostart}
              isTogglingAutostart={isTogglingAutostart}
              onKillStray={handleKillStray}
              isStrayCleaning={isStrayCleaning}
              onResolveConflicts={handleResolveConflicts}
              isResolvingConflicts={isResolvingConflicts}
              notificationsOn={notificationsOn}
              onToggleNotifications={handleToggleNotifications}
              isTogglingNotifications={isTogglingNotifications}
              watchdogOn={watchdogOn}
              onToggleWatchdog={handleToggleWatchdog}
              isTogglingWatchdog={isTogglingWatchdog}
              autoHostlistOn={autoHostlistOn}
              onToggleAutoHostlist={handleToggleAutoHostlist}
              isTogglingAutoHostlist={isTogglingAutoHostlist}
engineDebug={engineDebug}
              onToggleEngineDebug={handleToggleEngineDebug}
              isTogglingEngineDebug={isTogglingEngineDebug}
              monkeyDriverOn={monkeyDriverOn}
              onToggleMonkeyDriver={handleToggleMonkeyDriver}
              isTogglingMonkeyDriver={isTogglingMonkeyDriver}
              quicToTcpOn={quicToTcpOn}
              onToggleQuicToTcp={handleToggleQuicToTcp}
              isTogglingQuicToTcp={isTogglingQuicToTcp}
              isFlowsealActive={
                strategies.find((s) => s.id === status.active_strategy)?.engine === "winws"
              }
              watchdogInterval={watchdogInterval}
              onWatchdogInterval={handleWatchdogInterval}
              accentColor={accentColor}
              onAccentChange={handleAccentChange}
              onExportDiagnostics={handleExportDiagnostics}
              isExportingDiag={isExportingDiag}
              autoUpdateOn={autoUpdateOn}
              onToggleAutoUpdate={handleToggleAutoUpdate}
              isTogglingAutoUpdate={isTogglingAutoUpdate}
              onCheckUpdates={handleCheckUpdates}
              isCheckingUpdates={isCheckingUpdates}
              updateInfo={updateInfo}
            />
          )}
          </FeedbackEngine.Provider>
          </ExpertJump.Provider>
          </React.Suspense>
          </ErrorBoundary>
        </motion.main>
        </AnimatePresence>
        </EngineLogContext.Provider>
      </div>

      {/* Toasts: errors and confirmations float bottom-right instead of
          pushing the page content down. Same state, same timeouts. */}
      <div className="pointer-events-none fixed bottom-5 right-5 z-[150] flex flex-col items-end gap-2.5">
        <AnimatePresence initial={false}>
          {errorAlert && (
            <motion.div
              key="err"
              layout
              initial={{ opacity: 0, y: 16, scale: 0.96 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, x: 40, transition: { duration: 0.18 } }}
              transition={{ type: "spring", stiffness: 420, damping: 32 }}
              className="t-toast !border-rose-500/30"
              role="alert"
            >
              <span className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-rose-500/15 text-rose-300">
                <AlertCircle className="h-4 w-4" />
              </span>
              <div className="min-w-0 flex-1 text-xs">
                <div className="font-semibold text-ink">{t.alerts.faultTitle}</div>
                <div className="mt-0.5 leading-relaxed text-ink3 break-words select-text">{errorAlert}</div>
              </div>
              <button
                onClick={() => setErrorAlert(null)}
                className="shrink-0 rounded-md p-1 text-ink4 hover:text-ink hover:bg-white/5 transition-colors cursor-pointer"
                aria-label={t.theme.dismiss}
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </motion.div>
          )}
          {successAlert && (
            <motion.div
              key="ok"
              layout
              initial={{ opacity: 0, y: 16, scale: 0.96 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, x: 40, transition: { duration: 0.18 } }}
              transition={{ type: "spring", stiffness: 420, damping: 32 }}
              className="t-toast !border-emerald-500/25"
              role="status"
            >
              <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-emerald-500/15 text-emerald-300">
                <CheckCircle2 className="h-4 w-4" />
              </span>
              <div className="min-w-0 flex-1 self-center text-xs font-medium leading-relaxed text-ink2">
                {successAlert}
              </div>
              <button
                onClick={() => setSuccessAlert(null)}
                className="shrink-0 rounded-md p-1 text-ink4 hover:text-ink hover:bg-white/5 transition-colors cursor-pointer"
                aria-label={t.theme.dismiss}
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </motion.div>
          )}
        </AnimatePresence>
      </div>

      {/* Admin gate: shown when the app runs without Administrator privileges */}
      <AnimatePresence>
      {showAdminGate && (
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          className="fixed inset-0 z-[200] flex items-center justify-center bg-black/70 p-4 backdrop-blur-md"
        >
          <motion.div
            initial={{ opacity: 0, y: 16, scale: 0.96 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 8, scale: 0.98 }}
            transition={{ type: "spring", stiffness: 380, damping: 30 }}
            className="relative w-full max-w-md overflow-hidden rounded-[22px] border border-linestrong bg-raise p-7 shadow-pop"
          >
            <span
              aria-hidden
              className="pointer-events-none absolute -top-24 left-1/2 h-48 w-72 -translate-x-1/2 rounded-full blur-3xl"
              style={{ background: "rgba(251,191,36,0.16)" }}
            />
            <div className="relative flex flex-col items-center text-center">
              <div className="flex h-14 w-14 items-center justify-center rounded-full border border-amber-400/30 bg-amber-400/10">
                <ShieldAlert className="h-6 w-6 text-amber-300" />
              </div>
              <h2 className="mt-4 font-display text-lg font-semibold text-ink">{t.adminGate.title}</h2>
              <p className="mt-2.5 text-[13px] leading-relaxed text-ink3">{t.adminGate.message}</p>
            </div>
            <div className="relative mt-6 flex flex-col gap-2">
              <button
                onClick={handleRelaunchElevated}
                className="flex h-11 items-center justify-center gap-2 rounded-[12px] bg-gradient-to-b from-amber-300 to-amber-500 px-4 text-sm font-semibold text-black shadow-[0_8px_30px_-8px_rgba(251,191,36,0.6)] transition-all hover:brightness-110 active:scale-[0.98] cursor-pointer"
              >
                <ShieldAlert className="h-4 w-4" />
                {t.adminGate.relaunch}
              </button>
              <button
                onClick={() => setShowAdminGate(false)}
                className="flex h-10 items-center justify-center rounded-[12px] px-4 text-[13px] font-medium text-ink4 transition-colors hover:text-ink hover:bg-white/[0.05] cursor-pointer"
              >
                {t.adminGate.continueAnyway}
              </button>
            </div>
          </motion.div>
        </motion.div>
      )}
      </AnimatePresence>

      {/* Update confirmation / progress dialog */}
      <React.Suspense fallback={null}>
      {dialogUpdate && (
        <UpdateDialog
          info={dialogUpdate}
          engineRunning={status.state === "running"}
          phase={updatePhase}
          progress={updateProgress}
          error={updateError}
          onConfirm={handleConfirmUpdate}
          onClose={() => setDialogUpdate(null)}
          onCancelDownload={handleCancelUpdateDownload}
        />
      )}
      </React.Suspense>

      {/* Command palette (Ctrl/Cmd+K) + its auto-tune modal */}
      {isPaletteOpen && <React.Suspense fallback={null}>
      <CommandPalette
        open
        onClose={handleClosePalette}
        isRunning={status.state === "running"}
        isTransitioning={changingEngine}
        isAutoTuning={paletteAutoTune.isAutoTuning}
        isRefreshingProbes={isRefreshingProbes}
        isStrayCleaning={isStrayCleaning}
        expertMode={expertMode}
        strategies={strategies}
        onStart={handleStartFromPalette}
        onStop={handleStop}
        onAutoTune={paletteAutoTune.startAutoTune}
        onRefreshProbes={handleRefreshProbes}
        onKillStray={handleKillStray}
        onToggleExpert={handleToggleExpertFromPalette}
        onNavigateTab={setActiveTab}
        onStartStrategy={handleStartStrategy}
      />
      </React.Suspense>}
      {paletteAutoTune.autoTuneModal}
    </div>
    </UptimeContext.Provider>
    </ThemeContext.Provider>
  );
};

export default App;
