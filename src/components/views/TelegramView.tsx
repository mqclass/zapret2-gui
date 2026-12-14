import React, { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  Send,
  ArrowUpRight,
  Cable,
  SlidersHorizontal,
  Terminal,
  Play,
  Square,
  Loader2,
  Copy,
  Check,
  RefreshCw,
  AlertTriangle,
  Info,
  ExternalLink,
  KeyRound,
  Activity,
  X,
} from "lucide-react";
import { TgProxyStatus, LogEntry, SupervisorState, TelegramRoutes } from "../../types";
import { useI18n } from "../../i18n";
import { notifyUser } from "../../utils/notify";
import { isTelegramLog } from '../../utils/telegramLog';
import { useLogEntries } from '../../utils/useEngineLogs';
import { createEngineUptime } from '../EngineUptime';
import './telegram.css';
const QRCodeSVG = React.lazy(() => import("qrcode.react").then(m => ({ default: m.QRCodeSVG })));

interface TelegramViewProps {
  variant?: "full" | "dashboard";
  onRefreshLogs?: () => Promise<void>;
  onOpen?: () => void;
}

type BusyKind = "idle" | "toggle" | "save" | "secret" | "routes" | "test";

const SECRET_RE = /^[0-9a-fA-F]{32}$/;

/** Accepts a secret pasted back from the UI: the displayed value carries
 * the `dd` marker (34 chars), the stored key does not (32 chars).
 * Strips the marker only on the 34-char form, so a raw 32-hex key that
 * happens to start with `dd` is untouched. Mirrors the backend
 * `normalize_secret_input` (tgproxy.rs). */
function normalizeSecretInput(raw: string): string {
  const s = raw.trim().toLowerCase();
  return s.length === 34 && s.startsWith("dd") ? s.slice(2) : s;
}

function BridgeUptime({ clock }: { clock: ReturnType<typeof createEngineUptime> }) {
  const secs = React.useSyncExternalStore(clock.subscribe, clock.read);
  const { t } = useI18n();
  if (!secs) return null;
  const { uptimeH: h, uptimeM: m, uptimeS: s } = t.telegram;
  const hrs = Math.floor(secs / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  const sec = secs % 60;
  return <span className="font-mono text-ink3" title={t.telegram.uptime}>
    {`${hrs ? `${hrs}${h} ` : ''}${hrs || mins ? `${mins}${m} ` : ''}${sec}${s}`}
  </span>;
}

type BridgeStatus = Omit<TgProxyStatus, 'uptime_secs'>;

// IPC deserializes a fresh object on every poll. Routes are the only nested
// data. Compare their contents so a clock tick leaves the QR and logs alone.
function sameBridgeStatus(prev: BridgeStatus, next: BridgeStatus): boolean {
  const a = prev.routes, b = next.routes;
  if (a !== b && (!a || !b || a.media !== b.media || a.workers.length !== b.workers.length ||
    a.workers.some((worker, i) => worker !== b.workers[i]))) return false;
  const keys = Object.keys(next) as (keyof BridgeStatus)[];
  return keys.length === Object.keys(prev).length && keys.every(key => key === 'routes' || prev[key] === next[key]);
}

const TelegramLogRow = React.memo(({ timestamp, message }: Pick<LogEntry, 'timestamp' | 'message'>) => (
  <div className="text-ink3 whitespace-pre-wrap break-all">
    <span className="text-ink5">{new Date(timestamp * 1000).toTimeString().slice(0, 8)}</span>{" "}
    {message}
  </div>
));

// Only this panel consumes the log stream. Stop scanning once the visible tail is full.
const TelegramLogs = React.memo(({ onRefreshLogs }: Pick<TelegramViewProps, 'onRefreshLogs'>) => {
  const { t } = useI18n();
  const logs = useLogEntries();
  const recent: LogEntry[] = [];
  for (let i = logs.length - 1; i >= 0 && recent.length < 60; i--) {
    if (isTelegramLog(logs[i])) recent.push(logs[i]);
  }
  recent.reverse();
  return <div className="t-card proxy-block space-y-3">
    <div className="flex items-center justify-between">
      <h2><Terminal/>{t.telegram.logsTitle}</h2>
      <button type="button" onClick={onRefreshLogs} className="t-btn t-btn-ghost !px-2 !py-1"
        title={t.logs.refreshNow} aria-label={t.logs.refreshNow}>
        <RefreshCw className="h-3.5 w-3.5" />
      </button>
    </div>
    <div className="rounded-panel border border-line bg-app p-3 min-h-16 max-h-56 overflow-y-auto select-text font-mono text-[11px] leading-relaxed">
      {recent.length === 0 ? <span className="text-ink5">{t.telegram.noLogs}</span> : recent.map((line, i) => (
        <TelegramLogRow key={line.sequence ?? line.id ?? i} timestamp={line.timestamp} message={line.message}/>
      ))}
    </div>
  </div>;
});

export const TelegramView = React.memo(({ variant = 'full', onOpen, onRefreshLogs }: TelegramViewProps) => {
  if (variant === 'dashboard') return <TelegramControls variant={variant} onOpen={onOpen}/>;
  return <div className="telegram-view space-y-4">
    <TelegramControls variant={variant}/>
    <TelegramLogs onRefreshLogs={onRefreshLogs}/>
  </div>;
});

const TelegramControls = React.memo(({ variant, onOpen }: Pick<TelegramViewProps, 'variant' | 'onOpen'>) => {
  const { t } = useI18n();
  const [clock] = useState(createEngineUptime);
  const [status, setStatus] = useState<BridgeStatus | null>(null);
  const lastStatus = useRef<BridgeStatus | null>(null);
  const [busy, setBusy] = useState<BusyKind>("idle");
  const [portDraft, setPortInput] = useState<string>();
  const [secretDraft, setSecretInput] = useState<string>();
  const portInput = portDraft ?? String(status?.port ?? 1443);
  const secretInput = secretDraft ?? status?.secret ?? '';
  const [workerDraft, setWorkerDraft] = useState<string>();
  const [mediaDraft, setMediaDraft] = useState<TelegramRoutes['media']>();
  const workers = workerDraft ?? status?.routes?.workers.join('\n') ?? '';
  const media = mediaDraft ?? status?.routes?.media ?? 'inherit';
  const [routesSaved, setRoutesSaved] = useState(false);
  const routesDirty = workerDraft !== undefined || mediaDraft !== undefined;
  const request = useRef(0);
  const reading = useRef<Promise<void> | null>(null);
  const readAgain = useRef(false);
  const toggling = useRef(false);
  const pendingToggle = useRef<'running' | 'stopped' | null>(null);
  const testRevision = useRef(0);
  const [unavailable, setUnavailable] = useState(false);
  const pollError = unavailable ? t.telegram.statusUnavailable : null;
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const copyTimer = useRef<number | null>(null);
  // Dismissal of the rotation banner is session-local: the backend flag
  // clears on a good handshake or an explicit secret change, and a fresh
  // rotation re-arms the banner. The flag alone cannot signal a fresh
  // rotation (dismiss -> second DPAPI loss -> rotation writes true into
  // true), so the monotonic rotation_count is the re-arm signal.
  const [rotationDismissed, setRotationDismissed] = useState(false);
  useEffect(() => {
    setRotationDismissed(false);
  }, [status?.secret_rotated, status?.rotation_count]);
  // Same session-local dismissal for the stale-secret banner: the
  // backend flag clears on a good handshake, and a fresh pattern trip
  // re-arms the banner. The flag alone cannot signal a fresh episode
  // (good handshake + retrip inside one 5 s poll looks like true ->
  // true), so the monotonic stale_trip_count is the re-arm signal,
  // exactly like rotation_count for the rotation banner.
  const [staleDismissed, setStaleDismissed] = useState(false);
  useEffect(() => {
    if (!status?.stale_secret_detected) setStaleDismissed(false);
  }, [status?.stale_secret_detected]);
  useEffect(() => {
    if (status?.stale_trip_count !== undefined) setStaleDismissed(false);
  }, [status?.stale_trip_count]);
  // Same dismissal pattern for the unreachable banner: the backend flag
  // clears on a good handshake or a successful probe, and the monotonic
  // unreachable_trip_count re-arms it on a fresh episode.
  const [unreachableDismissed, setUnreachableDismissed] = useState(false);
  useEffect(() => {
    if (!status?.telegram_unreachable) setUnreachableDismissed(false);
  }, [status?.telegram_unreachable]);
  useEffect(() => {
    if (status?.unreachable_trip_count !== undefined) setUnreachableDismissed(false);
  }, [status?.unreachable_trip_count]);

  // A status tick, a service event and restoring the window can coincide.
  // Wait for one fresh read after the latest event, including for callers
  // that must confirm a completed command before releasing their controls.
  const refresh = useCallback(() => {
    request.current++;
    if (reading.current) {
      readAgain.current = true;
      return reading.current;
    }
    const read = async () => {
      do {
        readAgain.current = false;
        const id = request.current;
        try {
          const { uptime_secs, ...s } = await invoke<TgProxyStatus>('get_tgproxy_status');
          if (id !== request.current) continue;
          clock.publish(s.state === 'running' ? uptime_secs : 0);
          if (!lastStatus.current || !sameBridgeStatus(lastStatus.current, s)) {
            lastStatus.current = s;
            setStatus(s);
          }
          setUnavailable(false);
        } catch {
          if (id === request.current) setUnavailable(true);
        }
      } while (readAgain.current);
      reading.current = null;
    };
    reading.current = read();
    return reading.current;
  }, [clock]);

  // A successful start command only queues the listener. Wait for a live
  // state after the command, including when the bind fails asynchronously.
  useEffect(() => {
    const target = pendingToggle.current;
    if (!target || busy === 'toggle' || !status) return;
    if (unavailable) {
      pendingToggle.current = null;
      return;
    }
    if (status.state === 'starting' || status.state === 'stopping') return;
    pendingToggle.current = null;
    if (status.state === target) {
      const text = t.telegram;
      if (target === 'running') void notifyUser(text.notifyStartedTitle, text.notifyStartedBody);
      else void notifyUser(text.notifyStoppedTitle, text.notifyStoppedBody);
    } else if (status.state === 'error' && status.last_error) {
      void notifyUser(t.telegram.notifyErrorTitle, status.last_error);
    }
  }, [busy, status, unavailable, t]);

  useEffect(() => {
    let disposed = false;
    const poll = () => {
      if (disposed) return;
      if (document.hidden) readAgain.current = false;
      else if (!toggling.current) void refresh();
    };
    const unlistenPromise = listen<SupervisorState>("tgproxy-state", poll);
    poll();
    document.addEventListener("visibilitychange", poll);
    return () => {
      disposed = true;
      request.current++;
      readAgain.current = false;
      document.removeEventListener("visibilitychange", poll);
      unlistenPromise.then((unlisten) => unlisten());
      if (copyTimer.current) window.clearTimeout(copyTimer.current);
    };
  }, [refresh]);

  // A failed poll should not disable retries. Events refresh immediately.
  useEffect(() => {
    let disposed = false;
    let timer: number | undefined;
    const schedule = () => {
      window.clearTimeout(timer);
      if (disposed || document.hidden) return;
      timer = window.setTimeout(async () => {
        if (!document.hidden && !toggling.current) await (reading.current ?? refresh());
        schedule();
      }, !unavailable && status?.state === 'stopped' ? 30000 : 5000);
    };
    schedule();
    document.addEventListener('visibilitychange', schedule);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', schedule);
    };
  }, [status?.state, unavailable, refresh]);

  const fail = useCallback(
    (e: unknown) => {
      const msg = e instanceof Error ? e.message : String(e);
      setError(msg);
      notifyUser(t.telegram.notifyErrorTitle, msg).catch(() => {});
    },
    [t]
  );

  const handleToggle = useCallback(async () => {
    if (toggling.current || !status || (busy !== 'idle' && busy !== 'test')) return;
    // A command can emit both transitional and final events before it
    // returns. Read once after it completes, then accept later events again.
    toggling.current = true;
    request.current++;
    readAgain.current = false;
    testRevision.current++;
    const running = status.state === "running";
    setBusy("toggle");
    setError(null);
    try {
      if (running) await invoke('stop_tgproxy');
      else await invoke('start_tgproxy');
      pendingToggle.current = running ? 'stopped' : 'running';
    } catch (e) {
      pendingToggle.current = null;
      fail(e);
    } finally {
      toggling.current = false;
      await refresh();
      setBusy("idle");
    }
  }, [status, busy, refresh, fail]);

  const handleGenerateSecret = useCallback(async () => {
    if (busy !== "idle") return;
    setBusy("secret");
    setError(null);
    try {
      await invoke<string>("regenerate_tgproxy_secret");
      setSecretInput(undefined);
      await refresh();
    } catch (e) {
      fail(e);
    } finally {
      setBusy("idle");
    }
  }, [busy, fail, refresh]);

  const handleModeChange = useCallback(
    async (mode: TgProxyStatus['mode']) => {
      if (busy !== "idle" || status?.mode === mode) return;
      setBusy("save");
      setError(null);
      try {
        await invoke("set_tgproxy_mode", { mode });
        await refresh();
      } catch (e) {
        fail(e);
      } finally {
        setBusy("idle");
      }
    },
    [busy, status, refresh, fail]
  );

  const [testResult, setTestResult] = useState<number | null>(null);
  useEffect(() => {
    setTestResult(null);
    setBusy(prev => prev === 'test' ? 'idle' : prev);
    return () => { testRevision.current++; };
  }, [status?.state, status?.mode, status?.port, unavailable]);
  const handleTestConnection = useCallback(async () => {
    if (busy !== "idle") return;
    const revision = ++testRevision.current;
    setBusy("test");
    setError(null);
    setTestResult(null);
    try {
      const ms = await invoke<number>("test_tgproxy_connection");
      if (revision === testRevision.current) setTestResult(ms);
    } catch (e) {
      if (revision === testRevision.current) fail(e);
    } finally {
      if (revision === testRevision.current) {
        setBusy('idle');
        if (!document.hidden) void refresh();
      }
    }
  }, [busy, fail, refresh]);

  async function saveRoutes() {
    const routes: TelegramRoutes = { workers: workers.split(/[\s,]+/).filter(Boolean), media };
    if (media === 'worker' && !routes.workers.length) return setError(t.telegram.badWorkers);
    setBusy('routes');
    setError(null);
    try {
      await invoke('set_tgproxy_routes', { routes });
      await refresh();
      setWorkerDraft(undefined);
      setMediaDraft(undefined);
      setRoutesSaved(true);
    } catch (e) {
      fail(String(e).includes('invalid Worker') ? t.telegram.badWorkers : e);
    } finally {
      setBusy('idle');
    }
  }

  const handleLanToggle = useCallback(
    async (enabled: boolean) => {
      if (busy !== "idle") return;
      setBusy("save");
      setError(null);
      try {
        await invoke("set_tgproxy_lan", { enabled });
        await refresh();
      } catch (e) {
        fail(e);
      } finally {
        setBusy("idle");
      }
    },
    [busy, refresh, fail]
  );

  const qrLink =
    !unavailable && status?.lan_enabled && status?.lan_ip && (status?.link_secret || status?.secret)
      ? `https://t.me/proxy?server=${status.lan_ip}&port=${status.port}&secret=${status.link_secret || status.secret}`
      : null;

  const handleSave = useCallback(async () => {
    const port = Number(portInput);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      setError(t.telegram.badPort);
      return;
    }
    if (!SECRET_RE.test(normalizeSecretInput(secretInput))) {
      setError(t.telegram.badSecret);
      return;
    }
    setBusy("save");
    setError(null);
    try {
      await invoke("set_tgproxy_config", { port, secret: normalizeSecretInput(secretInput) });
      setPortInput(undefined);
      setSecretInput(undefined);
      await notifyUser(t.telegram.notifyStoppedTitle, t.telegram.settingsSaved);
      await refresh();
    } catch (e) {
      fail(e);
    } finally {
      setBusy("idle");
    }
  }, [portInput, secretInput, refresh, fail, t]);

  const handleCopy = useCallback(async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      if (copyTimer.current) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopiedKey(null), 1500);
    } catch {
      /* clipboard unavailable — ignore */
    }
  }, []);

  const handleOpenInTelegram = useCallback(async () => {
    if (!status?.tg_link) return;
    try {
      await openUrl(status.tg_link);
    } catch (e) {
      fail(e);
    }
  }, [status, fail]);

  const state = unavailable ? 'error' : status?.state ?? 'stopped';
  const isRunning = state === "running";
  const isStarting = state === "starting";
  const isStopping = state === "stopping";
  const isTransitioning = isStarting || isStopping;
  const locked = !status || unavailable || isRunning || isTransitioning || busy !== 'idle';
  const isError = state === "error";
  const hasSecret = !!status?.secret;

  const stateLabel = unavailable ? t.expert.noData : !status
    ? t.diagnostics.checking
    : isRunning
    ? t.telegram.running
    : isStarting
    ? t.telegram.starting
    : isStopping
    ? t.telegram.stopping
    : isError
    ? t.telegram.error
    : t.telegram.stopped;

  const bridgeBanners = (
    <>
      {/* Stale-secret banner: persistent while the backend state is live,
          never a toast. It states the bridge health and the client problem
          as two separate facts: the running pill above still says the
          bridge itself is fine, and the self-check result stays untouched.
          The secret itself is never printed here; copying the link reuses
          the existing clipboard mechanism from the connection card. */}
      {isRunning && (status?.telegram_unreachable ?? false) && !unreachableDismissed && (
        <div className="flex items-start gap-3 rounded-card border border-warnline bg-warnwash p-4 text-xs text-ink2 leading-relaxed">
          <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
          <div className="space-y-2 flex-1 min-w-0">
            <p>
              <span className="font-semibold">{t.telegram.unreachableTitle}. </span>
              {t.telegram.unreachableBody}
            </p>
          </div>
          <button
            onClick={() => setUnreachableDismissed(true)}
            className="t-btn t-btn-ghost !px-2 !py-1 shrink-0"
            title={t.telegram.dismiss}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
      {isRunning && (status?.stale_secret_detected ?? false) && !staleDismissed && (
        <div className="flex items-start gap-3 rounded-card border border-danger-line bg-danger-wash p-4 text-xs text-ink2 leading-relaxed">
          <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
          <div className="space-y-2 flex-1 min-w-0">
            <p>
              <span className="font-semibold">{t.telegram.staleTitle}. </span>
              {t.telegram.staleBody}
            </p>
            <div className="flex flex-wrap items-center gap-2">
              <button
                onClick={() => status?.tg_link && handleCopy("tg_link", status.tg_link)}
                disabled={!status?.tg_link}
                className="t-btn t-btn-ghost"
              >
                <Copy className="h-4 w-4" />
                {t.telegram.copyCurrentLink}
              </button>
              {copiedKey === "tg_link" && (
                <span className="text-xs text-accent">{t.telegram.copied}</span>
              )}
            </div>
          </div>
          <button
            onClick={() => setStaleDismissed(true)}
            className="t-btn t-btn-ghost !px-2 !py-1 shrink-0"
            title={t.telegram.dismiss}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
      {/* Rotation banner: only while the bridge runs. A stopped bridge
          must not warn about a rotation the user cannot act on yet, and
          the red stale banner takes priority when both flags are live. */}
      {isRunning &&
        !(status?.stale_secret_detected ?? false) &&
        (status?.secret_rotated ?? false) &&
        !rotationDismissed && (
          <div className="flex items-start gap-3 rounded-card border border-warnline bg-warnwash p-4 text-xs text-ink2 leading-relaxed">
            <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
            <div className="space-y-2 flex-1 min-w-0">
              <p>
                <span className="font-semibold">{t.telegram.rotatedTitle}. </span>
                {t.telegram.rotatedBody}
              </p>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  onClick={() => status?.tg_link && handleCopy("tg_link", status.tg_link)}
                  disabled={!status?.tg_link}
                  className="t-btn t-btn-ghost"
                >
                  <Copy className="h-4 w-4" />
                  {t.telegram.copyCurrentLink}
                </button>
                {copiedKey === "tg_link" && (
                  <span className="text-xs text-accent">{t.telegram.copied}</span>
                )}
              </div>
            </div>
            <button
              onClick={() => setRotationDismissed(true)}
              className="t-btn t-btn-ghost !px-2 !py-1 shrink-0"
              title={t.telegram.dismiss}
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        )}
    </>
  );

  // Rejected clients alone tell us nothing about the upstream connection.
  // The service flags repeated failures separately.
  const recentRejections = isRunning && status?.bad_handshake_count && !status.stale_secret_detected && !status.secret_rotated
    ? t.telegram.recentRejections.replace('{count}', String(status.bad_handshake_count))
    : null;
  const dashboardDegradedReason = status?.telegram_unreachable
    ? t.telegram.unreachableTitle
    : status?.stale_secret_detected
    ? t.telegram.staleTitle
    : status?.secret_rotated
    ? t.telegram.rotatedTitle
    : status?.degraded_reason
    ? status.degraded_reason
    : isRunning && status?.last_error
    ? status.last_error
    : null;

  const proxyStatus = <span className="proxy-state" data-state={state}>
    <span role="status">{stateLabel}</span>
    {isRunning && <BridgeUptime clock={clock} />}
  </span>;
  const toggle = unavailable ? <button type="button" onClick={refresh} className="t-btn t-btn-ghost proxy-retry">
    <RefreshCw size={15}/>{t.telegram.retryStatus}
  </button> : <button type="button" onClick={handleToggle}
    disabled={!status || isTransitioning || (busy !== 'idle' && busy !== 'test')}
    className={`t-btn proxy-toggle ${isRunning ? 't-btn-danger' : variant === 'dashboard' ? 't-btn-ghost' : 't-btn-primary'}`}>
    {busy === 'toggle' || isTransitioning ? <Loader2 size={15} className="animate-spin"/> : isRunning ? <Square size={14}/> : <Play size={15}/>}
    {isTransitioning ? stateLabel : isRunning ? t.telegram.disable : t.telegram.enable}
  </button>;

  if (variant === "dashboard") {
    return (
      <div className="t-card proxy-summary">
        <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-x-5 gap-y-1">
              <button type="button" className="proxy-open" onClick={onOpen}>
                <Send size={18}/>{t.telegram.title}<ArrowUpRight size={14}/>
              </button>
              {proxyStatus}
              {isRunning && dashboardDegradedReason && (
                <span className="inline-flex items-center gap-1 rounded-full border border-amber-400/30 bg-amber-500/10 px-2 py-0.5 text-[10px] font-semibold text-amber-300">
                  <AlertTriangle className="h-3 w-3" />
                  {t.telegram.degraded}
                </span>
              )}
            </div>
            {isRunning && dashboardDegradedReason && (
              <p className="text-[11px] text-amber-300/90 truncate mt-1" title={dashboardDegradedReason}>
                {dashboardDegradedReason}
              </p>
            )}
            {recentRejections && !dashboardDegradedReason && !error && (
              <p className="text-[11px] text-ink3 mt-1">{recentRejections}</p>
            )}
            {(!isRunning || !dashboardDegradedReason) && (error || pollError || status?.last_error) && (
              <p className="text-[11px] text-rose-300 truncate mt-1" title={pollError ?? error ?? status?.last_error ?? ""}>
                {pollError ?? error ?? status?.last_error}
              </p>
            )}
        </div>
        {toggle}
      </div>
    );
  }

  return (
    <>
      {/* Header / status card */}
      <section className="t-card proxy-banner">
        <div className="proxy-heading">
          <div>
            {proxyStatus}
            <h1>{t.telegram.title}</h1>
            <p className="text-[13px] text-ink2">{t.telegram.subtitle}</p>
          </div>
          <svg className="proxy-flight" aria-hidden viewBox="0 0 190 112" fill="none" stroke="currentColor">
            <path d="M0 84C40 105 83 88 77 63C72 40 44 59 62 74S100 79 129 49" strokeDasharray="4 5" opacity=".65"/>
            <circle cx="143" cy="39" r="34" opacity=".18"/><circle cx="143" cy="39" r="45" opacity=".12"/>
            <path d="M120 39 164 18 148 62 141 44Z" fill="currentColor" fillOpacity=".22" strokeWidth="2" strokeLinejoin="round"/>
            <path d="M141 44 164 18" strokeWidth="2"/>
          </svg>
          {toggle}
        </div>
        <p className="proxy-note"><Info size={14}/>{t.telegram.embeddedNote}</p>
            {(error || pollError || status?.last_error || status?.degraded_reason) && (
              <div role="alert" className="m-3 flex items-start gap-2 rounded-panel border border-danger-line bg-danger-wash p-3 text-xs text-ink2 break-words">
                <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
                <span>
                  <span className="font-semibold">{t.telegram.lastError}: </span>
                  {pollError ?? error ?? status?.last_error ?? status?.degraded_reason}
                </span>
              </div>
            )}
      </section>

      {bridgeBanners}

      {/* Connection parameters */}
        <div className="t-card proxy-block space-y-3">
          <h2><Cable/>{t.telegram.connectionTitle}</h2>
          <p className="text-xs text-ink3 leading-relaxed">{t.telegram.connectionHint}</p>
          {recentRejections && <p className="text-xs text-ink2">{recentRejections}</p>}
          <div className="proxy-fields">
            {(
              [
                { key: "host", label: t.telegram.host, value: status?.lan_ip || '127.0.0.1' },
                { key: "port", label: t.telegram.port, value: String(status?.port ?? 1443) },
                {
                  key: "secret",
                  label: t.telegram.secret,
                  value: status?.link_secret || status?.secret || '',
                },
              ] as const
            ).map((f) => (
              <div key={f.key} className="rounded-panel border border-line bg-cardin p-3">
                <div className="text-[11px] text-ink3 mb-1">{f.label}</div>
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[12px] truncate font-mono text-ink" title={!status || unavailable || f.key === 'secret' ? undefined : f.value}>
                    {!status || unavailable ? '—' : f.key === 'secret' ? (hasSecret ? '••••••••••••' : '—') : f.value}
                  </span>
                  {status && !unavailable && f.value && (
                    <button
                      onClick={() => handleCopy(f.key, f.value)}
                      className="t-btn t-btn-ghost !px-2 !py-1"
                      title={`${t.telegram.copy} · ${f.label}`}
                    >
                      {copiedKey === f.key ? (
                        <Check className="h-3.5 w-3.5 text-accent" />
                      ) : (
                        <Copy className="h-3.5 w-3.5" />
                      )}
                    </button>
                  )}
                </div>
              </div>
            ))}
          </div>
          {status && !unavailable && !hasSecret && <p className="text-xs text-ink3">{t.telegram.secretEmpty}</p>}
          <div className="flex flex-wrap items-center gap-2">
            <button
              onClick={handleOpenInTelegram}
              disabled={unavailable || !status?.tg_link}
              className="t-btn t-btn-accent-soft"
            >
              <ExternalLink className="h-4 w-4" />
              {t.telegram.openInTelegram}
            </button>
            {copiedKey === "tg_link" && (
              <span className="text-xs text-accent">{t.telegram.copied}</span>
            )}
            {!unavailable && status?.tg_link && (
              <button
                onClick={() => handleCopy("tg_link", status?.tg_link ?? "")}
                className="t-btn t-btn-ghost"
              >
                <Copy className="h-4 w-4" />
                {t.telegram.tgLinkLabel}
              </button>
            )}
            {isRunning && (
              <button
                onClick={handleTestConnection}
                disabled={busy !== "idle"}
                className="t-btn t-btn-ghost"
                title={t.telegram.testHint}
              >
                {busy === "test" ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <Activity className="h-4 w-4" />
                )}
                {t.telegram.testButton}
              </button>
            )}
            {isRunning && testResult !== null && !status?.degraded_reason && !status?.telegram_unreachable && (
              <span className="text-xs text-accent" role="status">{t.telegram.testOk.replace('{ms}', String(testResult))}</span>
            )}
          </div>
        </div>

          {/* Settings */}
          <div className="t-card proxy-block space-y-4">
            <div className="flex items-center justify-between gap-3">
              <h2><SlidersHorizontal/>{t.telegram.settingsTitle}</h2>
              {isRunning && <span className="text-xs text-ink4">{t.telegram.mustStopFirst}</span>}
            </div>
            <div className="space-y-1.5">
              <span className="text-xs text-ink4">{t.telegram.modeLabel}</span>
              <div className="proxy-modes" role="group" aria-label={t.telegram.modeLabel}>
                {(
                  [
                    ["auto", t.telegram.modeAuto, t.telegram.modeAutoDesc],
                    ["cfproxy", t.telegram.modeCfproxy, t.telegram.modeCfproxyDesc],
                    ["direct", t.telegram.modeDirect, t.telegram.modeDirectDesc],
                  ] as const
                ).map(([value, label, desc]) => (
                  <button
                    key={value}
                    onClick={() => handleModeChange(value)}
                    disabled={locked}
                    aria-pressed={status?.mode === value}
                    title={desc}
                    className="t-btn"
                  >
                    {status?.mode === value && <Check size={14}/>}{label}
                  </button>
                ))}
              </div>
              <p className="text-xs text-ink4">
                {
                  {
                    auto: t.telegram.modeAutoDesc,
                    cfproxy: t.telegram.modeCfproxyDesc,
                    direct: t.telegram.modeDirectDesc,
                  }[status?.mode ?? "auto"]
                }
              </p>
            </div>
            {status?.routes && <fieldset disabled={locked || status.mode === 'direct'}
              className="rounded-panel border border-line bg-cardin p-4 space-y-3 disabled:opacity-65">
              <label className="block text-xs font-semibold text-ink">Cloudflare Workers
                <textarea rows={2} spellCheck={false} value={workers} placeholder="example.workers.dev"
                  onChange={e => setWorkerDraft(e.target.value)}
                  className="t-input mt-2 w-full resize-y font-mono text-xs" />
              </label>
              <p className="text-xs leading-relaxed text-ink4">{t.telegram.workersHint}</p>
              <div className="flex flex-wrap items-end gap-3">
                <label className="text-xs text-ink3 flex-1">{t.telegram.media}
                  <select className="t-input block mt-1 w-full" value={media}
                    onChange={e => setMediaDraft(e.target.value as TelegramRoutes['media'])}>
                    <option value="inherit">{t.telegram.inherit}</option>
                    <option value="direct">{t.telegram.modeDirect}</option>
                    <option value="worker">{t.telegram.workerFirst}</option>
                  </select>
                </label>
                <button type="button" className="t-btn t-btn-accent-soft" disabled={!routesDirty} onClick={saveRoutes}>
                  {busy === 'routes' ? <Loader2 size={14} className="animate-spin"/> : <Check size={14}/>}
                  {routesSaved && !routesDirty ? t.telegram.routesSaved : t.telegram.saveRoutes}
                </button>
              </div>
              {error === t.telegram.badWorkers && <p role="alert" className="text-xs text-rose-400">{error}</p>}
            </fieldset>}
            <div className="space-y-1.5">
              <label className="flex items-center gap-3 cursor-pointer">
                <input
                  type="checkbox"
                  checked={status?.lan_enabled ?? false}
                  onChange={(e) => handleLanToggle(e.target.checked)}
                  disabled={locked}
                  className="h-4 w-4 rounded accent-accent cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
                />
                <span className="text-xs text-ink4">{t.telegram.lanLabel}</span>
              </label>
              <p className="text-xs text-ink4">{t.telegram.lanDesc}</p>
              {qrLink && (
                <div className="flex items-start gap-4 pt-2">
                  <div className="bg-white p-2 rounded-lg shrink-0">
                    <React.Suspense fallback={<div className="w-[140px] h-[140px]"/>}>
                      <QRCodeSVG value={qrLink} size={140} level="M" />
                    </React.Suspense>
                  </div>
                  <div className="space-y-1">
                    <p className="text-xs font-medium text-ink">{t.telegram.qrTitle}</p>
                    <p className="text-xs text-ink4">{t.telegram.qrHint}</p>
                    <p className="text-xs font-mono text-ink4">{status?.lan_ip}:{status?.port}</p>
                  </div>
                </div>
              )}
            </div>
            <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
              <label className="space-y-1.5 block">
                <span className="text-xs text-ink4">{t.telegram.portLabel}</span>
                <input
                  type="number"
                  min={1}
                  max={65535}
                  value={portInput}
                  onChange={(e) => setPortInput(e.target.value)}
                  disabled={locked}
                  className="t-input w-full font-mono"
                />
              </label>
              <div className="space-y-1.5">
                <span className="text-xs text-ink4">{t.telegram.secretLabel}</span>
                <div className="flex gap-2">
                  <input
                    type="password"
                    autoComplete="off"
                    aria-label={t.telegram.secretLabel}
                    value={secretInput}
                    onChange={(e) => setSecretInput(e.target.value)}
                    disabled={locked}
                    placeholder="—"
                    spellCheck={false}
                    className="t-input w-full font-mono"
                  />
                  <button
                    onClick={handleGenerateSecret}
                    disabled={locked}
                    className="t-btn t-btn-ghost shrink-0"
                    title={t.telegram.generateSecret}
                  >
                    {busy === "secret" ? (
                      <Loader2 className="h-4 w-4 animate-spin" />
                    ) : (
                      <KeyRound className="h-4 w-4" />
                    )}
                  </button>
                </div>
              </div>
            </div>
            <div className="flex items-center gap-3">
              <button
                onClick={handleSave}
                disabled={locked}
                className="t-btn t-btn-primary"
              >
                {busy === "save" ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <Check className="h-4 w-4" />
                )}
                {t.telegram.saveSettings}
              </button>
              {(error === t.telegram.badPort || error === t.telegram.badSecret) && <span role="alert" className="text-xs text-rose-400">{error}</span>}
            </div>
          </div>

          {/* Notes */}
          <div className="flex items-start gap-2 rounded-card border border-accent-line bg-accent-wash p-4 text-xs text-ink2 leading-relaxed">
            <Info className="h-4 w-4 shrink-0 mt-0.5 text-accent" />
            <span>{t.telegram.parallelNote}</span>
          </div>

    </>
  );
});
