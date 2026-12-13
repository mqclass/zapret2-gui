import React, { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  Send,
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
const QRCodeSVG = React.lazy(() => import("qrcode.react").then(m => ({ default: m.QRCodeSVG })));

interface TelegramViewProps {
  variant?: "full" | "dashboard";
  logs?: LogEntry[];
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

const formatUptime = (secs: number, h: string, m: string, s: string) => {
  const hrs = Math.floor(secs / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  const sec = secs % 60;
  if (hrs > 0) return `${hrs}${h} ${mins}${m} ${sec}${s}`;
  if (mins > 0) return `${mins}${m} ${sec}${s}`;
  return `${sec}${s}`;
};

export const TelegramView: React.FC<TelegramViewProps> = React.memo(({ variant = "full", logs, onOpen, onRefreshLogs }) => {
  const { t } = useI18n();
  const [status, setStatus] = useState<TgProxyStatus | null>(null);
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
  const [pollError, setPollError] = useState<string | null>(null);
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

  const refresh = useCallback(async () => {
    const id = ++request.current;
    try {
      const s = await invoke<TgProxyStatus>("get_tgproxy_status");
      if (request.current === id) {
        setStatus(s);
        setPollError(null);
      }
    } catch (e) {
      if (request.current === id) setPollError(String(e));
    }
  }, []);

  useEffect(() => {
    let disposed = false;
    const poll = () => { if (!disposed && !document.hidden) void refresh(); };
    const unlistenPromise = listen<SupervisorState>("tgproxy-state", poll);
    poll();
    document.addEventListener("visibilitychange", poll);
    return () => {
      disposed = true;
      request.current++;
      document.removeEventListener("visibilitychange", poll);
      unlistenPromise.then((unlisten) => unlisten());
      if (copyTimer.current) window.clearTimeout(copyTimer.current);
    };
  }, [refresh]);

  // A failed poll should not disable retries. Events refresh immediately.
  useEffect(() => {
    let disposed = false;
    let timer: number;
    const schedule = () => {
      timer = window.setTimeout(async () => {
        if (!document.hidden) await refresh();
        if (!disposed) schedule();
      }, status?.state === 'stopped' ? 30000 : 5000);
    };
    schedule();
    return () => { disposed = true; window.clearTimeout(timer); };
  }, [status?.state, refresh]);

  const fail = useCallback(
    (e: unknown) => {
      const msg = e instanceof Error ? e.message : String(e);
      setError(msg);
      notifyUser(t.telegram.notifyErrorTitle, msg).catch(() => {});
    },
    [t]
  );

  const handleToggle = useCallback(async () => {
    if (!status || busy !== "idle") return;
    const running = status.state === "running";
    setBusy("toggle");
    setError(null);
    try {
      if (running) {
        await invoke("stop_tgproxy");
        await notifyUser(t.telegram.notifyStoppedTitle, t.telegram.notifyStoppedBody);
      } else {
        await invoke("start_tgproxy");
        await notifyUser(t.telegram.notifyStartedTitle, t.telegram.notifyStartedBody);
      }
      await refresh();
    } catch (e) {
      fail(e);
    } finally {
      setBusy("idle");
    }
  }, [status, busy, refresh, fail, t]);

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

  const [testResult, setTestResult] = useState<string | null>(null);
  useEffect(() => setTestResult(null), [status?.state, status?.mode, status?.port]);
  const handleTestConnection = useCallback(async () => {
    if (busy !== "idle") return;
    setBusy("test");
    setError(null);
    setTestResult(null);
    try {
      const ms = await invoke<number>("test_tgproxy_connection");
      setTestResult(t.telegram.testOk.replace("{ms}", String(ms)));
    } catch (e) {
      fail(e);
    } finally {
      setBusy("idle");
    }
  }, [busy, fail, t]);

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
    status?.lan_enabled && status?.lan_ip && (status?.link_secret || status?.secret)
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

  const tgLogs = React.useMemo(() => logs?.filter(l => l.level === 'tgproxy' || l.message.startsWith('[tg-bridge]')).slice(-60) ?? [], [logs]);

  const state = status?.state ?? "stopped";
  const isRunning = state === "running";
  const isStarting = state === "starting";
  const isStopping = state === "stopping";
  const isTransitioning = isStarting || isStopping;
  const locked = !status || isRunning || isTransitioning || busy !== 'idle';
  const isError = state === "error";
  const hasSecret = !!status?.secret;

  const pillClass = isRunning
    ? "border-accent-line bg-okwash text-accent"
    : isError
    ? "border-danger-line bg-danger-wash text-ink"
    : isTransitioning
    ? "border-warnline bg-warnwash text-ink2"
    : "border-line bg-raise/60 text-ink4";

  const stateLabel = isRunning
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

  const dashboardDegradedReason = status?.telegram_unreachable
    ? t.telegram.unreachableTitle
    : status?.stale_secret_detected
    ? t.telegram.staleTitle
    : status?.secret_rotated
    ? t.telegram.rotatedTitle
    : status?.degraded_reason
    ? status.degraded_reason
    : (status?.bad_handshake_count ?? 0) > 0
    ? t.telegram.degraded
    : isRunning && status?.last_error
    ? status.last_error
    : null;

  if (variant === "dashboard") {
    return (
      <div className="t-card p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
        <div className="flex items-center gap-3 min-w-0">
          <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-accent-wash text-accent border border-accent-line">
            <Send className="h-4 w-4 shrink-0" />
          </div>
          <div className="min-w-0">
            <button type="button" className="text-xs font-semibold text-ink hover:text-accent cursor-pointer" onClick={onOpen}>{t.telegram.title} →</button>
            <div className="flex flex-wrap items-center gap-2 mt-1">
              <span
                className={`inline-flex items-center gap-2 rounded-full border px-2.5 py-0.5 text-[10px] font-semibold tracking-wide uppercase shrink-0 ${pillClass}`}
              >
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    isRunning
                      ? "bg-accent"
                      : isTransitioning
                      ? "bg-ink3 animate-pulse"
                      : isError
                      ? "bg-ink2"
                      : "bg-ink5"
                  }`}
                />
                {stateLabel}
              </span>
              {isRunning && (status?.uptime_secs ?? 0) > 0 && (
                <span className="text-[11px] font-mono text-ink4">
                  {formatUptime(
                    status?.uptime_secs ?? 0,
                    t.telegram.uptimeH,
                    t.telegram.uptimeM,
                    t.telegram.uptimeS
                  )}
                </span>
              )}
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
            {(!isRunning || !dashboardDegradedReason) && (error || pollError || status?.last_error) && (
              <p className="text-[11px] text-rose-300 truncate mt-1" title={error ?? pollError ?? status?.last_error ?? ""}>
                {error ?? pollError ?? status?.last_error}
              </p>
            )}
          </div>
        </div>
        <button
          onClick={handleToggle}
          disabled={!status || isTransitioning || busy !== "idle"}
          className={`t-btn shrink-0 ${isRunning ? "t-btn-danger" : "t-btn-primary"}`}
        >
          {busy === "toggle" ? (
            <Loader2 className="h-4 w-4 animate-spin" />
          ) : isRunning ? (
            <Square className="h-4 w-4" />
          ) : (
            <Play className="h-4 w-4" />
          )}
          {isRunning ? t.telegram.disable : t.telegram.enable}
        </button>
      </div>
    );
  }

  return (
    <div className="space-y-4 pb-6">
      {/* Header / status card */}
      <div className="t-card p-6">
        <div className="flex flex-col md:flex-row md:items-center justify-between gap-6">
          <div className="space-y-3">
            <div className="flex items-center gap-3">
              <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-control bg-accent-wash text-accent border border-accent-line">
                <Send className="h-5 w-5" />
              </div>
              <div>
                <h2 className="text-lg font-semibold text-ink">{t.telegram.title}</h2>
                <p className="text-xs text-ink4">{t.telegram.subtitle}</p>
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-3">
              <span
                className={`inline-flex items-center gap-2 rounded-full border px-3 py-1 text-xs font-semibold tracking-wide uppercase ${pillClass}`}
              >
                <span
                  className={`h-2 w-2 rounded-full ${
                    isRunning
                      ? "bg-accent"
                      : isTransitioning
                      ? "bg-ink3 animate-pulse"
                      : isError
                      ? "bg-ink2"
                      : "bg-ink5"
                  }`}
                />
                {stateLabel}
              </span>
              {isRunning && (status?.uptime_secs ?? 0) > 0 && (
                <span className="text-xs font-mono text-ink4">
                  {t.telegram.uptime}:{" "}
                  {formatUptime(
                    status?.uptime_secs ?? 0,
                    t.telegram.uptimeH,
                    t.telegram.uptimeM,
                    t.telegram.uptimeS
                  )}
                </span>
              )}
            </div>
            {(error || pollError || status?.last_error || status?.degraded_reason) && (
              <div className="flex items-start gap-2 rounded-panel border border-danger-line bg-danger-wash p-3 text-xs text-ink2">
                <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
                <span>
                  <span className="font-semibold">{t.telegram.lastError}: </span>
                  {error ?? pollError ?? status?.last_error ?? status?.degraded_reason}
                </span>
              </div>
            )}
          </div>

          <div className="flex flex-col gap-2 min-w-[220px]">
            <button
              onClick={handleToggle}
              disabled={!status || isTransitioning || busy !== "idle"}
              className={`t-btn ${isRunning ? "t-btn-danger" : "t-btn-primary"}`}
            >
              {busy === "toggle" ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : isRunning ? (
                <Square className="h-4 w-4" />
              ) : (
                <Play className="h-4 w-4" />
              )}
              {isRunning ? t.telegram.disable : t.telegram.enable}
            </button>
            <p className="text-[11px] leading-relaxed text-ink4">{t.telegram.embeddedNote}</p>
          </div>
        </div>
      </div>

      {bridgeBanners}

      {/* Connection parameters */}
        <div className="t-card p-6 space-y-4 hover-lift stagger-item"
          style={{ "--stagger-i": 0 } as React.CSSProperties}>
          <h3 className="text-sm font-semibold text-ink">{t.telegram.connectionTitle}</h3>
          <p className="text-xs text-ink4 leading-relaxed">{t.telegram.connectionHint}</p>
          <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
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
                <div className="text-[11px] uppercase tracking-wide text-ink5 mb-1">{f.label}</div>
                <div className="flex items-center justify-between gap-2">
                  <span className="text-sm truncate font-mono text-ink">
                    {f.key === 'secret' ? (hasSecret ? '••••••••••••' : '—') : f.value}
                  </span>
                  {f.value && (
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
          {!hasSecret && <p className="text-xs text-ink3">{t.telegram.secretEmpty}</p>}
          <div className="flex flex-wrap items-center gap-2">
            <button
              onClick={handleOpenInTelegram}
              disabled={!status?.tg_link}
              className="t-btn t-btn-accent-soft"
            >
              <ExternalLink className="h-4 w-4" />
              {t.telegram.openInTelegram}
            </button>
            {copiedKey === "tg_link" && (
              <span className="text-xs text-accent">{t.telegram.copied}</span>
            )}
            {status?.tg_link && (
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
            {testResult && (
              <span className="text-xs text-accent">{testResult}</span>
            )}
          </div>
        </div>

          {/* Settings */}
          <div className="t-card p-6 space-y-4 hover-lift stagger-item"
            style={{ "--stagger-i": 1 } as React.CSSProperties}>
            <div className="flex items-center justify-between gap-3">
              <h3 className="text-sm font-semibold text-ink">{t.telegram.settingsTitle}</h3>
              {isRunning && <span className="text-xs text-ink4">{t.telegram.mustStopFirst}</span>}
            </div>
            <div className="space-y-1.5">
              <span className="text-xs text-ink4">{t.telegram.modeLabel}</span>
              <div className="flex gap-2">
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
                    className={
                      status?.mode === value
                        ? "t-btn t-btn-primary flex-1"
                        : "t-btn t-btn-ghost flex-1"
                    }
                  >
                    {label}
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

          {/* Logs */}
          <div className="t-card p-6 space-y-3 hover-lift stagger-item"
            style={{ "--stagger-i": 2 } as React.CSSProperties}>
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-ink">{t.telegram.logsTitle}</h3>
              <button onClick={onRefreshLogs} className="t-btn t-btn-ghost !px-2 !py-1" title={t.telegram.logsTitle}>
                <RefreshCw className="h-3.5 w-3.5" />
              </button>
            </div>
            <div className="rounded-panel border border-line bg-app p-3 h-56 overflow-y-auto font-mono text-[11px] leading-relaxed">
              {tgLogs.length === 0 ? (
                <span className="text-ink5">{t.telegram.noLogs}</span>
              ) : (
                tgLogs.map((l, i) => (
                  <div key={l.id ?? i} className="text-ink3 whitespace-pre-wrap break-all">
                    <span className="text-ink5">
                      {new Date(l.timestamp * 1000).toTimeString().split(" ")[0]}
                    </span>{" "}
                    {l.message}
                  </div>
                ))
              )}
            </div>
          </div>
    </div>
  );
});
