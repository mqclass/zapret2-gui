import React, { useState, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Globe2,
  Check,
  Loader2,
  AlertCircle,
  Tv,
  Play,
  Timer,
  DownloadCloud,
  CheckCircle2,
  RefreshCw,
  Activity,
  ShieldCheck,
  Trash2,
  Plus,
  FileText,
  Clock,
  Gauge,
  Server,
  ChevronRight,
  X,
  ImageOff,
} from "lucide-react";
import { AssetCheckResult, DnsStatus, SpeedtestResult, SmartHostsStatus, YoutubeCheckResult } from "../../types";
import { useI18n } from "../../i18n";
import { formatErrorMessage, profileCheckError } from '../../utils/error';
import { withVideoCheck } from '../../utils/watchdog';
import { DnsSplitModal } from "../DnsSplitModal";
import { ResolverCheck } from '../ResolverCheck';
import { VideoEvidence } from '../VideoEvidence';

interface DnsSpeedViewProps {
  /** Redesign stage 4: "simple" renders compact cards for the unified
      tab grid; "full" is the pre-redesign view, shown in expert mode. */
  variant?: "simple" | "full";
  /** Switch the shell to expert mode (simple cards' "more" actions). */
  onShowExpert?: () => void;
}

export const DnsSpeedView: React.FC<DnsSpeedViewProps> = React.memo(
  ({ variant = "full", onShowExpert }) => {
  const { t, language } = useI18n();

  // DNS State
  const [dnsStatus, setDnsStatus] = useState<DnsStatus | null>(null);
  const [isLoadingDns, setIsLoadingDns] = useState<boolean>(false);
  const [applyingDnsId, setApplyingDnsId] = useState<string | null>(null);
  const [dnsMessage, setDnsMessage] = useState<string | null>(null);
  const [dnsError, setDnsError] = useState<string | null>(null);
  const [dnsScope, setDnsScope] = useState<"full" | "split">("full");

  // Custom DNS form state
  const [customName, setCustomName] = useState("");
  const [customPrimary, setCustomPrimary] = useState("");
  const [customSecondary, setCustomSecondary] = useState("");
  const [isAddingCustom, setIsAddingCustom] = useState(false);
  const [removing, setRemoving] = useState(false);
  const resolverDialog = React.useRef<HTMLDialogElement>(null);
  const dnsBusy = isLoadingDns || applyingDnsId !== null || isAddingCustom || removing;
  const [isDnsSplitOpen, setIsDnsSplitOpen] = useState(false);

  // Speedtest State
  const [isSpeedRunning, setIsSpeedRunning] = useState<boolean>(false);
  const [speedResult, setSpeedResult] = useState<SpeedtestResult | null>(null);
  const [speedError, setSpeedError] = useState<string | null>(null);

  // Smart hosts state
  const [hostsStatus, setHostsStatus] = useState<SmartHostsStatus | null>(null);
  const [hostsBusy, setHostsBusy] = useState<boolean>(false);
  const [hostsBusyOp, setHostsBusyOp] = useState<"toggle" | "refresh" | "sources" | null>(null);
  const [hostsError, setHostsError] = useState<string | null>(null);
  const messageTimer = React.useRef<number | undefined>(undefined);

  const hostsErrorText = (raw: string, applied = false): string => {
    if (raw === 'HOSTS_REFRESH_SUPERSEDED') return t.smartHosts.refreshSuperseded;
    if (/^Выберите хотя бы один источник|^Нет включённых источников/.test(raw)) return t.smartHosts.chooseSource;
    if (!applied && !/^(Не удалось обновить ни один источник|Источники не дали ни одной записи|Не удалось скачать)/.test(raw)) return raw;
    const details = (hostsStatus?.sources ?? []).flatMap(({ name }) => {
      const start = raw.indexOf(`${name}:`);
      if (start < 0) return [];
      const http = raw.slice(start).split(';', 1)[0].match(/HTTP \d{3}/)?.[0];
      return [http ? `${name} (${http})` : name];
    });
    const summary = applied ? t.smartHosts.partialRefresh : t.smartHosts.sourceDownloadFailed;
    return details.length ? `${details.join(', ')}. ${summary}` : summary;
  };

  useEffect(() => {
    return () => {
      window.clearTimeout(messageTimer.current);
    };
  }, []);

  const flashHostsMessage = (msg: string) => {
    setDnsMessage(msg);
    window.clearTimeout(messageTimer.current);
    messageTimer.current = window.setTimeout(() => setDnsMessage(null), 4000);
  };

  useEffect(() => {
    loadDns();
    loadSmartHosts();
  }, []);

  const loadSmartHosts = async () => {
    try {
      const res = await invoke<SmartHostsStatus>("get_smart_hosts_status");
      setHostsStatus(res);
    } catch (err: any) {
      console.error("Failed to load smart hosts status:", err);
      setHostsError(formatErrorMessage(err));
    }
  };

  const handleToggleSmartHosts = async () => {
    setHostsBusy(true);
    setHostsBusyOp("toggle");
    setHostsError(null);
    setDnsMessage(null);
    try {
      const res = await invoke<SmartHostsStatus>(
        hostsStatus?.enabled ? "disable_smart_hosts" : "enable_smart_hosts"
      );
      setHostsStatus(res);
      if (!res.last_error) flashHostsMessage(res.enabled ? t.smartHosts.successEnabled : t.smartHosts.successDisabled);
    } catch (err: any) {
      setHostsError(formatErrorMessage(err));
    } finally {
      setHostsBusy(false);
      setHostsBusyOp(null);
    }
  };

  const handleRefreshSmartHosts = async () => {
    setHostsBusy(true);
    setHostsBusyOp("refresh");
    setHostsError(null);
    setDnsMessage(null);
    try {
      const res = await invoke<SmartHostsStatus>("refresh_smart_hosts");
      setHostsStatus(res);
      if (!res.last_error) flashHostsMessage(t.smartHosts.successRefreshed);
    } catch (err: any) {
      setHostsError(formatErrorMessage(err));
    } finally {
      setHostsBusy(false);
      setHostsBusyOp(null);
    }
  };

  const handleToggleSource = async (sourceId: string) => {
    const current = hostsStatus?.sources ?? [];
    const next = current
      .filter((s) => (s.id === sourceId ? !s.enabled : s.enabled))
      .map((s) => s.id);
    setHostsBusy(true);
    setHostsBusyOp("sources");
    setHostsError(null);
    setDnsMessage(null);
    try {
      const res = await invoke<SmartHostsStatus>("set_smart_hosts_sources", { sources: next });
      setHostsStatus(res);
      if (!res.enabled) {
        flashHostsMessage(t.smartHosts.sourcesSavedHint);
      }
    } catch (err: any) {
      setHostsError(formatErrorMessage(err));
      // The preference can be saved even when refreshing the file failed.
      await loadSmartHosts();
    } finally {
      setHostsBusy(false);
      setHostsBusyOp(null);
    }
  };

  const handleToggleAdblock = async () => {
    setHostsBusy(true);
    setHostsBusyOp("sources");
    setHostsError(null);
    setDnsMessage(null);
    try {
      const res = await invoke<SmartHostsStatus>("set_smart_hosts_adblock", {
        include: !(hostsStatus?.include_adblock ?? false),
      });
      setHostsStatus(res);
      if (!res.enabled) {
        flashHostsMessage(t.smartHosts.sourcesSavedHint);
      }
    } catch (err: any) {
      setHostsError(formatErrorMessage(err));
      await loadSmartHosts();
    } finally {
      setHostsBusy(false);
      setHostsBusyOp(null);
    }
  };

  // YouTube throttle state
  const [ytBusy, setYtBusy] = useState<boolean>(false);
  const [ytResult, setYtResult] = useState<YoutubeCheckResult | null>(null);
  const [ytError, setYtError] = useState<string | null>(null);

  const ytChecked = ytResult?.nodes.filter(n => n.verdict !== 'unknown').length ?? 0;
  const ytRefused = ytResult?.nodes.filter(n => n.link_refused).length ?? 0;
  const ytNotice = ytResult && (
    <>
      {ytResult.outcome === 'unknown' && <p>{ytRefused && ytRefused === ytResult.nodes.length
        ? t.youtubeThrottle.refusedText : t.youtubeThrottle.unknownText}</p>}
      {ytRefused > 0 && ytRefused < ytResult.nodes.length && <p>{t.youtubeThrottle.refusedPartial}</p>}
      {ytResult.outcome === 'unreachable' && <p>{t.youtubeThrottle.unreachableText}</p>}
      {ytResult.outcome === 'fast' && <p>{t.youtubeThrottle.checkedLabel} {ytChecked}. {t.youtubeThrottle.fastText}</p>}
      {ytResult.read_only && ytChecked > 0 && <p className="text-amber-300">{t.youtubeThrottle.readOnly}</p>}
    </>
  );

  // Unreachable nodes this check recorded as throttled: the backend
  // records them only when the same check found a fast node (see
  // merge_measurements in youtube_probe.rs). Whether the records are
  // actually applied to hosts depends on the lane toggle — the
  // applied/laneOff notes in the branches below say which. The
  // throttled branch lists them too, so recorded unreachable hosts
  // are not hidden.
  const ytRecordedUnreachable =
    ytResult && ytResult.nodes.some((n) => n.verdict === "fast")
      ? ytResult.nodes.filter((n) => n.verdict === "unreachable")
      : [];

  const handleToggleYtLane = async () => {
    setHostsBusy(true);
    setHostsError(null);
    setDnsMessage(null);
    try {
      const res = await invoke<SmartHostsStatus>("set_youtube_throttle_enabled", {
        enabled: !(hostsStatus?.youtube_throttle_enabled ?? false),
      });
      setHostsStatus(res);
      if (!res.enabled) {
        flashHostsMessage(t.smartHosts.sourcesSavedHint);
      }
    } catch (err: any) {
      setHostsError(formatErrorMessage(err));
      await loadSmartHosts();
    } finally {
      setHostsBusy(false);
    }
  };

  const handleRunYtCheck = async () => {
    setYtBusy(true);
    setYtResult(null);
    setYtError(null);
    try {
      const res = await withVideoCheck(() => invoke<YoutubeCheckResult>("run_youtube_throttle_check"));
      setYtResult(res);
      // The apply inside the check may have moved the lane counters.
      await loadSmartHosts();
    } catch (err: any) {
      setYtError(profileCheckError(err, t));
    } finally {
      setYtBusy(false);
    }
  };

  // YouTube asset-host repair ("fixing previews") state
  const [assetBusy, setAssetBusy] = useState<boolean>(false);
  const [assetResult, setAssetResult] = useState<AssetCheckResult | null>(null);
  const [assetError, setAssetError] = useState<string | null>(null);

  const handleToggleAssetLane = async () => {
    setHostsBusy(true);
    setHostsError(null);
    setDnsMessage(null);
    try {
      const res = await invoke<SmartHostsStatus>("set_youtube_asset_healing_enabled", {
        enabled: !(hostsStatus?.youtube_asset_healing_enabled ?? false),
      });
      setHostsStatus(res);
      if (!res.enabled) {
        flashHostsMessage(t.smartHosts.sourcesSavedHint);
      }
    } catch (err: any) {
      setHostsError(formatErrorMessage(err));
      await loadSmartHosts();
    } finally {
      setHostsBusy(false);
    }
  };

  const handleRunAssetCheck = async () => {
    setAssetBusy(true);
    setAssetError(null);
    try {
      const res = await invoke<AssetCheckResult>("run_youtube_asset_check");
      setAssetResult(res);
      // The apply inside the check may have moved the repair counters.
      await loadSmartHosts();
    } catch (err: any) {
      setAssetError(formatErrorMessage(err));
    } finally {
      setAssetBusy(false);
    }
  };

  const formatHostsDate = (ts: number | null) => {
    if (!ts) return t.smartHosts.neverUpdated;
    return new Date(ts * 1000).toLocaleString(language);
  };

  const loadDns = async () => {
    setIsLoadingDns(true);
    setDnsError(null);
    try {
      const res = await invoke<DnsStatus>("get_dns_status");
      setDnsStatus(res);
      if (res.dns_scope) {
        setDnsScope(res.dns_scope);
      }
    } catch (err: any) {
      console.error("Failed to load DNS status:", err);
      setDnsError(formatErrorMessage(err));
    } finally {
      setIsLoadingDns(false);
    }
  };

  const handleApplyDns = async (providerId: string, scopeToUse?: "full" | "split"): Promise<boolean> => {
    setApplyingDnsId(providerId);
    setDnsError(null);
    setDnsMessage(null);
    const targetScope = scopeToUse || dnsScope;
    try {
      const updated = await invoke<DnsStatus>("set_system_dns", {
        providerId: providerId,
        scope: targetScope,
      });
      setDnsStatus(updated);
      if (updated.dns_scope) {
        setDnsScope(updated.dns_scope);
      }
      flashHostsMessage(t.dns.successApplied);
      return true;
    } catch (err: any) {
      console.error("Failed to set system DNS:", err);
      setDnsError(formatErrorMessage(err));
      return false;
    } finally {
      setApplyingDnsId(null);
    }
  };

  const handleScopeChange = async (newScope: "full" | "split") => {
    const prevScope = dnsScope;
    setDnsScope(newScope);
    const currentId = dnsStatus?.active_provider_id || dnsStatus?.current_provider;
    if (currentId && currentId !== "system" && currentId !== "dhcp" && currentId !== 'external') {
      // Roll back the optimistic scope switch if the apply fails.
      const ok = await handleApplyDns(currentId, newScope);
      if (!ok) {
        setDnsScope(prevScope);
      }
    }
  };

  const handleAddCustomDns = async () => {
    setIsAddingCustom(true);
    setDnsError(null);
    setDnsMessage(null);
    try {
      const updated = await invoke<DnsStatus>("add_custom_dns", {
        name: customName,
        primary: customPrimary,
        secondary: customSecondary,
      });
      setDnsStatus(updated);
      setCustomName("");
      setCustomPrimary("");
      setCustomSecondary("");
      flashHostsMessage(t.dns.serversSubtitle);
    } catch (err: any) {
      console.error("Failed to add custom DNS:", err);
      setDnsError(formatErrorMessage(err));
    } finally {
      setIsAddingCustom(false);
    }
  };

  const handleRemoveCustomDns = async (providerId: string) => {
    setRemoving(true);
    // providerId is "custom:<id>"; strip the prefix for the backend.
    const id = providerId.startsWith("custom:") ? providerId.slice(7) : providerId;
    setDnsError(null);
    setDnsMessage(null);
    try {
      const updated = await invoke<DnsStatus>("remove_custom_dns", { id });
      setDnsStatus(updated);
    } catch (err: any) {
      console.error("Failed to remove custom DNS:", err);
      setDnsError(formatErrorMessage(err));
    } finally {
      setRemoving(false);
    }
  };

  const handleStartSpeedtest = async () => {
    setIsSpeedRunning(true);
    setSpeedError(null);
    setSpeedResult(null);

    try {
      const res = await withVideoCheck(() => invoke<SpeedtestResult>("benchmark_youtube_speed"));
      setSpeedResult(res);
    } catch (err: any) {
      setSpeedError(profileCheckError(err, t));
    } finally {
      setIsSpeedRunning(false);
    }
  };

  const getTierBadge = (speedMbps: number) => {
    if (speedMbps >= 25) {
      return {
        label: "4K Ultra HD (2160p 60fps)",
        badgeClass: "text-emerald-400 bg-emerald-500/10 border-emerald-500/30",
        desc: t.speedtest.tier4kDesc,
      };
    }
    if (speedMbps >= 15) {
      return {
        label: "2K Quad HD (1440p)",
        badgeClass: "text-accent bg-accent-wash border-accent-line",
        desc: t.speedtest.tier2kDesc,
      };
    }
    if (speedMbps >= 6) {
      return {
        label: "Full HD (1080p)",
        badgeClass: "text-amber-400 bg-amber-500/10 border-amber-500/30",
        desc: t.speedtest.tierFhdDesc,
      };
    }
    return {
      label: "HD (720p / 480p)",
      badgeClass: "text-rose-400 bg-rose-500/10 border-rose-500/30",
      desc: t.speedtest.tierHdDesc,
    };
  };

  const speedValue = speedResult?.speed_mbps;
  const currentTier = speedValue != null && speedValue >= 2 ? getTierBadge(speedValue) : null;

  // Redesign stage 4, simple view: four compact cards that slot into
  // the unified tab grid (DnsView). The wrapper is display:contents,
  // so the cards themselves are the grid items — the DNS card spans
  // both columns, the rest take one each. All handlers and state are
  // shared with the full view; expert-only pieces (scope selector,
  // custom DNS form, sources/adblock, speed metrics, the throttled
  // host list) are not rendered here.
  if (variant === "simple") {
    const activeProviderId = dnsStatus?.active_provider_id || dnsStatus?.current_provider;
    const splitActive = dnsStatus?.split_dns_active ?? false;
    // Simple view: no "Split NRPT" jargon — plain words, servers kept.
    const currentServers =
      dnsStatus?.split_dns_active
        ? `${t.dns.splitActiveSimple}: ${dnsStatus.split_dns_servers?.join(", ") || dnsStatus.current_dns.join(", ")}`
        : dnsStatus?.current_dns && dnsStatus.current_dns.length > 0
        ? dnsStatus.current_dns.join(", ")
        : dnsStatus?.active_servers && dnsStatus.active_servers.length > 0
        ? dnsStatus.active_servers.join(", ")
        : t.dns.dhcpAuto;
    // Hard cap, stage-3 rule: production ships 5 built-in providers
    // plus user customs, and the simple grid must fit 1050x760 without
    // scrolling. The active provider is always visible — if it falls
    // outside the first four, it takes the last slot.
    const SIMPLE_PROVIDER_LIMIT = 4;
    const allProviders = dnsStatus?.available_providers ?? [];
    let simpleProviders = allProviders.slice(0, SIMPLE_PROVIDER_LIMIT);
    if (activeProviderId && !simpleProviders.some((p) => p.id === activeProviderId)) {
      const active = allProviders.find((p) => p.id === activeProviderId);
      if (active) {
        simpleProviders = [...simpleProviders.slice(0, SIMPLE_PROVIDER_LIMIT - 1), active];
      }
    }
    const hiddenProviderCount = allProviders.length - simpleProviders.length;
    return (
      <div className="contents">
        {/* DNS providers, compact */}
        <div className="t-card p-4 space-y-3 lg:col-span-2">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-3">
              <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-accent-fill/20 to-accent-fill/5 border border-accent-line text-accent shadow-sm shadow-accent-fill/5">
                <Globe2 className="h-4 w-4 shrink-0" />
              </div>
              <h3 className="text-xs font-semibold text-ink">{t.dns.title}</h3>
            </div>
            <button
              type="button"
              onClick={loadDns}
              disabled={dnsBusy}
              className="p-1.5 rounded-control border border-line bg-raise text-ink4 hover:text-ink hover:bg-hovert transition-all cursor-pointer disabled:opacity-50 shrink-0"
              title={t.dns.refreshCurrentTitle}
            >
              <RefreshCw className={`h-3.5 w-3.5 shrink-0 ${isLoadingDns ? "animate-spin" : ""}`} />
            </button>
          </div>

          <p className="text-[11px] text-ink4 leading-snug">{t.dns.simpleHint}</p>

          {dnsStatus && (
            <div className="flex items-center gap-2 text-xs flex-wrap">
              <span className="text-ink4">{t.dns.currentDnsLabel}</span>
              <span className={`font-mono text-[11px] font-semibold ${splitActive ? "text-emerald-400" : "text-accent"}`}>
                {currentServers}
              </span>
              {splitActive && (
                <span className="rounded-chip px-1.5 py-0.5 text-[9px] font-semibold uppercase bg-emerald-500/15 border border-emerald-500/30 text-emerald-300">
                  {t.dns.splitActiveBadge}
                </span>
              )}
            </div>
          )}

          {dnsError && (
            <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
              <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
              <span>{dnsError}</span>
            </div>
          )}

          {dnsMessage && (
            <div className="flex items-center gap-2 rounded-panel border border-emerald-500/30 bg-emerald-500/10 p-3 text-xs text-emerald-300">
              <CheckCircle2 className="h-4 w-4 text-emerald-400 shrink-0" />
              <span>{dnsMessage}</span>
            </div>
          )}

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
            {simpleProviders.map((p) => {
              const isCurrent = activeProviderId === p.id;
              const isApplying = applyingDnsId === p.id;
              // Production names carry a technical parenthetical
              // ("Cloudflare DNS (1.1.1.1)", "Имя (свой)") that
              // truncates to a stub in a half-width cell; the simple
              // row shows the name without it (full name on hover).
              // IPs and the DoH badge are expert detail — the active
              // IPs already show in the status line above.
              const displayName = p.name.replace(/\s*\([^)]*\)\s*$/, "") || p.name;
              // One-word hint per built-in provider (ids from the
              // backend catalog); user customs get none.
              const hint =
                p.id === "system"
                  ? dnsScope === 'split' ? null : t.dns.hintSystem
                  : p.id === "cloudflare"
                  ? t.dns.hintCloudflare
                  : p.id === "comss"
                  ? t.dns.hintComss
                  : p.id === "google"
                  ? t.dns.hintGoogle
                  : p.id === "quad9"
                  ? t.dns.hintQuad9
                  : null;
              return (
                <div
                  key={p.id}
                  className={`flex items-center justify-between gap-2 rounded-panel border px-2.5 py-2 transition-colors ${
                    isCurrent
                      ? "border-linestrong bg-hovert"
                      : "border-line bg-cardin hover:border-line hover:bg-raise"
                  }`}
                >
                  {/* No badge next to the name: the button on the right
                      already shows the same "active" state (check +
                      label), so a badge here only repeated it. */}
                  <div className="flex items-center gap-2 min-w-0">
                    <span className="text-xs font-semibold text-ink truncate" title={p.id === 'system' && dnsScope === 'split' ? t.dns.currentDnsLabel : p.name}>
                      {p.id === 'system' && dnsScope === 'split' ? t.dns.currentDnsLabel : displayName}
                      {hint && (
                        <span className="font-normal text-ink4"> · {hint}</span>
                      )}
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={() => handleApplyDns(p.id)}
                    disabled={isCurrent || dnsBusy}
                    className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold transition-all cursor-pointer disabled:cursor-not-allowed shrink-0 ${
                      isCurrent
                        ? splitActive
                          ? "bg-emerald-500/15 text-emerald-300 border border-emerald-500/30"
                          : "bg-accent-wash text-accent-soft border border-accent-line"
                        : "bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line"
                    }`}
                  >
                    {isApplying ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin text-accent" />
                    ) : isCurrent ? (
                      <>
                        <Check className="h-3.5 w-3.5" />
                        <span>{splitActive ? t.dns.splitActiveBadge : t.dns.activeBadge}</span>
                      </>
                    ) : (
                      <span>{t.dns.applyBtn}</span>
                    )}
                  </button>
                </div>
              );
            })}
          </div>

          {hiddenProviderCount > 0 && onShowExpert && (
            <button
              type="button"
              onClick={onShowExpert}
              className="w-full rounded-control border border-line bg-raise hover:bg-hovert px-3 py-2 text-xs font-medium text-ink3 transition-colors cursor-pointer"
            >
              {t.dnsTab.showAll.replace("{count}", String(hiddenProviderCount))}
            </button>
          )}

          {onShowExpert && (
            <button
              type="button"
              onClick={onShowExpert}
              className="text-[11px] font-medium text-accent-soft hover:text-accent transition-colors cursor-pointer"
            >
              {t.dnsTab.customAndSplit} →
            </button>
          )}
        </div>

        {/* Smart hosts, compact */}
        <div className="t-card p-4 space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-3 min-w-0">
              <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-accent-fill/20 to-accent-fill/5 border border-accent-line text-accent shadow-sm shadow-accent-fill/5">
                <FileText className="h-4 w-4 shrink-0" />
              </div>
              <h3 className="text-xs font-semibold text-ink truncate">{t.smartHosts.title}</h3>
            </div>
            <span className={`rounded-chip px-1.5 py-0.5 text-[9px] font-semibold uppercase border shrink-0 ${
              hostsStatus?.enabled
                ? "hosts-on-pill bg-emerald-500/20 text-emerald-300 border-emerald-500/30"
                : "bg-hovert text-ink4 border-line"
            }`}>
              {hostsStatus?.enabled ? t.smartHosts.enabledBadge : t.smartHosts.disabledBadge}
            </span>
          </div>

          {hostsStatus?.enabled && (
            <div className="space-y-0.5 text-[11px] text-ink4">
              <div className="flex items-center gap-2">
                <Clock className="h-3.5 w-3.5 shrink-0" />
                <span>
                  {t.smartHosts.lastUpdateLabel} {formatHostsDate(hostsStatus.last_update)}
                </span>
              </div>
              {hostsStatus.entry_count > 0 && (
                <div>
                  {hostsStatus.entry_count} {t.smartHosts.entriesLabel}
                </div>
              )}
            </div>
          )}

          {!hostsError && hostsStatus?.enabled && hostsStatus.last_error && (
            <div role="status" className="flex items-center gap-2 text-[11px] text-amber-300/90">
              <AlertCircle className="h-3.5 w-3.5 shrink-0" />
              <span>{hostsErrorText(hostsStatus.last_error, true)}</span>
            </div>
          )}

          {hostsError && (
            <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
              <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
              <span role="alert" className="min-w-0 break-words">{hostsErrorText(hostsError)}</span>
            </div>
          )}

          <button
            type="button"
            onClick={handleToggleSmartHosts}
            disabled={hostsBusy}
            className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold border transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50 ${
              hostsStatus?.enabled
                ? "bg-hovert hover:bg-rose-500/15 text-ink3 hover:text-rose-300 border-line hover:border-rose-500/30"
                : "bg-accent-fill hover:opacity-90 text-accent-contrast border-transparent"
            }`}
          >
            {hostsBusy && hostsBusyOp === "toggle" ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : null}
            <span>
              {hostsBusyOp === "toggle"
                ? t.smartHosts.enabling
                : hostsStatus?.enabled
                ? t.smartHosts.disableBtn
                : t.smartHosts.enableBtn}
            </span>
          </button>
        </div>

        {/* YouTube throttle, compact */}
        <div className="t-card p-4 space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-3 min-w-0">
              <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-red-500/20 to-red-600/5 border border-red-500/25 text-red-400 shadow-sm shadow-red-500/5">
                <Gauge className="h-4 w-4 shrink-0" />
              </div>
              <h3 className="text-xs font-semibold text-ink truncate">{t.youtubeThrottle.title}</h3>
            </div>
            {(hostsStatus?.youtube_blocked_count ?? 0) > 0 && (
              <span className="rounded-chip px-1.5 py-0.5 text-[9px] font-semibold uppercase border shrink-0 bg-red-500/15 text-red-300 border-red-500/30">
                {t.dnsTab.blockedShort}: {hostsStatus?.youtube_blocked_count}
              </span>
            )}
          </div>

          {!hostsStatus?.enabled && (
            <p className="text-[11px] text-amber-300/90 leading-relaxed">{t.youtubeThrottle.needSmartHosts}</p>
          )}

          <label className="flex items-start gap-2.5 rounded-control border border-line bg-card p-2.5 cursor-pointer hover:border-linestrong transition-colors">
            <input
              type="checkbox"
              checked={hostsStatus?.youtube_throttle_enabled ?? false}
              disabled={hostsBusy || ytBusy}
              onChange={handleToggleYtLane}
              className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-red-500 cursor-pointer"
            />
            <span>
              <span className="block text-xs font-semibold text-ink">{t.youtubeThrottle.laneLabel}</span>
              <span className="block text-[10px] text-ink4 leading-tight mt-0.5">{t.youtubeThrottle.laneDesc}</span>
            </span>
          </label>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={handleRunYtCheck}
              disabled={ytBusy || hostsBusy || isSpeedRunning}
              className="flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
            >
              {ytBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
              <span>{t.youtubeThrottle.checkBtn}</span>
            </button>
            {ytBusy && <span className="text-[11px] text-ink4">{t.youtubeThrottle.checking}</span>}
          </div>

          {ytError && (
            <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
              <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
              <span>{ytError}</span>
            </div>
          )}

          {ytResult && !ytBusy && (
            <div className="space-y-1.5 text-[11px] text-ink3 leading-relaxed">
              {ytNotice}
              {ytResult.outcome === "throttled" && (
                <p>
                  {t.youtubeThrottle.checkedLabel} {ytChecked}, {t.youtubeThrottle.throttledLabel}{" "}
                  {ytResult.nodes.filter((n) => n.verdict === "throttled").length}
                  {ytRecordedUnreachable.length > 0 && (
                    <>
                      , {t.youtubeThrottle.unreachableLabel} {ytRecordedUnreachable.length}
                    </>
                  )}
                  . {t.youtubeThrottle.throttledText}
                  {ytResult.applied
                    ? ` ${t.youtubeThrottle.appliedNote}`
                    : ytResult.lane_enabled || ytResult.read_only || ytResult.apply_error
                      ? ""
                      : ` ${t.youtubeThrottle.laneOffNote}`}
                </p>
              )}
              {ytResult.outcome === "mixed" && (
                <>
                  <p>
                    {t.youtubeThrottle.checkedLabel} {ytChecked}, {t.youtubeThrottle.unreachableLabel}{" "}
                    {ytRecordedUnreachable.length}. {t.youtubeThrottle.mixedText}
                    {ytResult.applied
                      ? ` ${t.youtubeThrottle.appliedNote}`
                      : ytResult.lane_enabled || ytResult.read_only || ytResult.apply_error
                        ? ""
                        : ` ${t.youtubeThrottle.laneOffNote}`}
                  </p>
                  {ytResult.substitution.length > 0 && (
                    <p>
                      {ytResult.substitution.some((s) => s.verdict === "fast")
                        ? t.youtubeThrottle.substitutionWorks
                        : t.youtubeThrottle.substitutionFailed}
                    </p>
                  )}
                </>
              )}
              {ytResult.apply_error && (
                <p className="text-rose-300">
                  {t.youtubeThrottle.applyErrorLabel} {hostsErrorText(ytResult.apply_error)}
                </p>
              )}
            </div>
          )}
        </div>

        {/* YouTube asset-host repair, compact */}
        <div className="t-card p-4 space-y-2.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-3 min-w-0">
              <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-sky-500/20 to-sky-600/5 border border-sky-500/25 text-sky-400 shadow-sm shadow-sky-500/5">
                <ImageOff className="h-4 w-4 shrink-0" />
              </div>
              <h3 className="text-xs font-semibold text-ink truncate">{t.youtubeAssets.title}</h3>
            </div>
            {(hostsStatus?.youtube_asset_fixed_count ?? 0) > 0 && (
              <span className="rounded-chip px-1.5 py-0.5 text-[9px] font-semibold uppercase border shrink-0 bg-sky-500/15 text-sky-300 border-sky-500/30">
                {t.youtubeAssets.summaryHealed} {hostsStatus?.youtube_asset_fixed_count}
              </span>
            )}
          </div>

          {!hostsStatus?.enabled && (
            <p className="text-[11px] text-amber-300/90 leading-relaxed">{t.youtubeAssets.needSmartHosts}</p>
          )}

          <label className="flex items-start gap-2.5 rounded-control border border-line bg-card p-2.5 cursor-pointer hover:border-linestrong transition-colors">
            <input
              type="checkbox"
              checked={hostsStatus?.youtube_asset_healing_enabled ?? false}
              disabled={hostsBusy || assetBusy}
              onChange={handleToggleAssetLane}
              className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-sky-500 cursor-pointer"
            />
            <span>
              <span className="block text-xs font-semibold text-ink">{t.youtubeAssets.laneLabel}</span>
              <span className="block text-[10px] text-ink4 leading-tight mt-0.5">{t.youtubeAssets.laneDesc}</span>
            </span>
          </label>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={handleRunAssetCheck}
              disabled={assetBusy || hostsBusy}
              className="flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
            >
              {assetBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
              <span>{t.youtubeAssets.checkBtn}</span>
            </button>
            {assetBusy && <span className="text-[11px] text-ink4">{t.youtubeAssets.checking}</span>}
          </div>

          {assetError && (
            <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
              <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
              <span>{assetError}</span>
            </div>
          )}

          {assetResult && !assetBusy && (
            <div className="space-y-1.5 text-[11px] text-ink3 leading-relaxed">
              <p>
                {t.youtubeAssets.summaryAlive} {assetResult.alive}, {t.youtubeAssets.summaryHealed}{" "}
                {assetResult.healed}, {t.youtubeAssets.summaryDead} {assetResult.dead}.
              </p>
              {assetResult.dead === 0 && assetResult.healed === 0 && <p>{t.youtubeAssets.allGoodText}</p>}
              {assetResult.healed > 0 && (
                <p>
                  {t.youtubeAssets.healedText}
                  {assetResult.applied
                    ? ` ${t.youtubeAssets.appliedNote}`
                    : ` ${t.youtubeAssets.laneOffNote}`}
                </p>
              )}
              {assetResult.dead > 0 && <p>{t.youtubeAssets.deadText}</p>}
              {assetResult.apply_error && (
                <p className="text-rose-300">
                  {t.youtubeAssets.applyErrorLabel} {hostsErrorText(assetResult.apply_error)}
                </p>
              )}
            </div>
          )}
        </div>

        {/* Speedtest, compact */}
        <div className="t-card p-4 space-y-2.5">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-red-500/20 to-red-600/5 border border-red-500/25 text-red-400 shadow-sm shadow-red-500/5">
              <Tv className="h-4 w-4 shrink-0" />
            </div>
            <h3 className="text-xs font-semibold text-ink">{t.speedtest.title}</h3>
          </div>
          <p className="text-[11px] text-ink3">{t.speedtest.subtitle}</p>
          {speedResult && <VideoEvidence sample={speedResult}/>}

          {speedError && (
            <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
              <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
              <span>{speedError}</span>
            </div>
          )}

          <div className="flex items-center justify-between gap-3">
            <div className="min-w-0">
              {isSpeedRunning ? (
                <div className="flex items-center gap-2 text-xs text-ink3">
                  <Loader2 className="h-4 w-4 animate-spin text-red-400 shrink-0" />
                  <span>{t.speedtest.measuringNote}</span>
                </div>
              ) : speedValue != null ? (
                <div className="flex items-baseline gap-2 flex-wrap">
                  <span className="text-2xl font-extrabold tracking-tight text-ink font-mono">
                    {speedValue.toFixed(1)}
                  </span>
                  <span className="text-xs font-bold uppercase text-red-400 font-mono">
                    {t.speedtest.mbps}
                  </span>
                  {currentTier && (
                    <span className={`rounded-chip border px-2 py-0.5 text-[10px] font-semibold ${currentTier.badgeClass}`}>
                      {currentTier.label}
                    </span>
                  )}
                </div>
              ) : (
                <span className="text-2xl font-bold font-mono text-ink5">—</span>
              )}
            </div>
            <button
              type="button"
              onClick={handleStartSpeedtest}
              disabled={isSpeedRunning || ytBusy}
              className="flex items-center gap-2 rounded-panel bg-danger-fill hover:bg-danger-fill-hover px-4 py-2 text-xs font-semibold text-white shadow-sm transition-all active:scale-[0.98] cursor-pointer disabled:opacity-50 shrink-0"
            >
              {isSpeedRunning ? (
                <>
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  <span>{t.speedtest.running}</span>
                </>
              ) : (
                <>
                  <Play className="h-3.5 w-3.5 fill-current" />
                  <span>{t.speedtest.runBtn}</span>
                </>
              )}
            </button>
          </div>
        </div>
      </div>
    );
  }

  const current = dnsStatus?.available_providers.find(p => p.id === dnsStatus.active_provider_id);
  return (
    <div className="grid grid-cols-1 lg:grid-cols-2 gap-4 pb-4 items-start">
      {/* DNS Manager Section */}
      <div className="t-card p-5 space-y-4 stagger-item" style={{ "--stagger-i": 0 } as React.CSSProperties}>
        <div className="flex items-center justify-between border-b border-line pb-3">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-accent-fill/20 to-accent-fill/5 border border-accent-line text-accent shadow-sm shadow-accent-fill/5">
              <Globe2 className="h-4 w-4 shrink-0" />
            </div>
            <div>
              <h3 className="text-xs font-semibold text-ink">{t.dns.title}</h3>
              <p className="text-[11px] text-ink4">{t.dns.subtitle}</p>
            </div>
          </div>
          <button
            type="button"
            onClick={loadDns}
            disabled={dnsBusy}
            className="p-1.5 rounded-control border border-line bg-raise text-ink4 hover:text-ink hover:bg-hovert transition-all cursor-pointer disabled:opacity-50 shrink-0"
            title={t.dns.refreshCurrentTitle}
          >
            <RefreshCw className={`h-3.5 w-3.5 shrink-0 ${isLoadingDns ? "animate-spin" : ""}`} />
          </button>
        </div>

        {dnsError && (
          <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
            <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
            <span>{dnsError}</span>
          </div>
        )}

        {dnsMessage && (
          <div className="flex items-center gap-2 rounded-panel border border-emerald-500/30 bg-emerald-500/10 p-3 text-xs text-emerald-300">
            <CheckCircle2 className="h-4 w-4 text-emerald-400 shrink-0" />
            <span>{dnsMessage}</span>
          </div>
        )}

        {/* DNS Scope Selector (Whole Windows vs Selective Split-DNS) */}
        <div className="rounded-panel border border-line bg-hovert p-3 space-y-2">
          <div className="flex items-center justify-between">
            <span className="text-[11px] font-medium text-ink3">{t.dns.scopeLabel}</span>
            <div className="flex items-center gap-2">
              {dnsStatus?.split_dns_active && (
                <button
                  type="button"
                  onClick={() => setIsDnsSplitOpen(true)}
                  className="text-[10px] font-semibold px-2 py-0.5 rounded-full bg-hovert border border-line text-ink3 hover:text-accent hover:border-accent-line transition-all cursor-pointer"
                >
                  {t.dnsSplit.configure}
                </button>
              )}
              <span className={`text-[10px] font-semibold px-2 py-0.5 rounded-full font-mono ${
                dnsStatus?.split_dns_active
                  ? "bg-emerald-500/15 border border-emerald-500/30 text-emerald-300"
                  : "bg-accent-wash border border-accent-line text-accent-soft"
              }`}>
                {dnsStatus?.split_dns_active ? t.dns.splitActiveBadge : "ADAPTER"}
              </span>
            </div>
          </div>
          <div className="grid grid-cols-2 gap-2">
            <button
              type="button"
              onClick={() => handleScopeChange("full")}
              disabled={dnsBusy || dnsScope === 'full'}
              className={`flex flex-col text-left p-2.5 rounded-control border transition-all cursor-pointer ${
                dnsScope === "full"
                  ? "border-accent-line bg-accent-wash text-ink ring-1 ring-accent-line shadow-sm"
                  : "border-line bg-card text-ink4 hover:text-ink2 hover:bg-hovert"
              }`}
            >
              <span className="text-xs font-semibold">{t.dns.scopeFullTitle}</span>
              <span className="text-[10px] text-ink4 mt-1 leading-tight">{t.dns.scopeFullDesc}</span>
            </button>
            <button
              type="button"
              onClick={() => handleScopeChange("split")}
              disabled={dnsBusy || dnsScope === 'split'}
              className={`flex flex-col text-left p-2.5 rounded-control border transition-all cursor-pointer ${
                dnsScope === "split"
                  ? "border-accent-line bg-accent-wash text-ink ring-1 ring-accent-line shadow-sm"
                  : "border-line bg-card text-ink4 hover:text-ink2 hover:bg-hovert"
              }`}
            >
              <div className="flex items-center gap-1.5">
                <span className="text-xs font-semibold">{t.dns.scopeSplitTitle}</span>
              </div>
              <span className="text-[10px] text-ink4 mt-1 leading-tight">{t.dns.scopeSplitDesc}</span>
            </button>
          </div>
        </div>

        {/* Educational Scope & Synergy Card */}
        <details className="group rounded-panel border border-accent-line bg-accent/[0.05] p-3.5 space-y-2 text-xs">
          <summary className="flex cursor-pointer items-center gap-2 text-accent-soft font-medium">
            <ShieldCheck className="h-4 w-4 text-accent shrink-0" />
            <span>{t.dns.scopeBannerTitle}</span>
            <ChevronRight size={14} className="ml-auto shrink-0 group-open:rotate-90"/>
          </summary>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 text-[11px] text-ink3">
            <div className="rounded-control bg-cardin border border-line p-2 space-y-1">
              <span className="font-semibold text-ink2 block">{dnsScope === 'split' ? t.dns.scopeSplitTitle : t.dns.scopeBannerScope}</span>
              <p className="text-ink4 leading-relaxed">{dnsScope === 'split' ? t.dns.scopeSplitDesc : t.dns.scopeBannerScopeDesc}</p>
            </div>
            <div className="rounded-control bg-cardin border border-line p-2 space-y-1">
              <span className="font-semibold text-ink2 block">{t.dns.scopeBannerSynergy}</span>
              <p className="text-ink4 leading-relaxed">{t.dns.scopeBannerSynergyDesc}</p>
            </div>
          </div>

          <p className="text-[10px] text-accent-soft italic pt-0.5">
            💡 {t.dns.scopeBannerHint}
          </p>
        </details>

        <button type="button" aria-haspopup="dialog" onClick={() => resolverDialog.current?.showModal()}
          className="flex w-full items-center gap-3 text-left rounded-panel border border-accent-line bg-accent-wash p-3 hover:bg-hovert transition-colors">
          <Server className="text-accent shrink-0" size={18}/>
          <span className="flex-1 min-w-0"><strong className="block text-xs text-ink">{t.dns.serversTitle}</strong>
            <span className="block truncate text-[11px] text-ink3 mt-1">{dnsScope === 'split' && !dnsStatus?.split_dns_active
              ? t.dns.currentDnsLabel : current?.name ?? dnsStatus?.current_dns.join(' · ') ?? t.expert.noData}</span>
          </span>
          <span className="font-mono text-xs text-accent">{dnsStatus?.available_providers.length ?? 0}</span>
          <ChevronRight className="text-accent shrink-0" size={16}/>
        </button>
        {dnsStatus && (
          <div className="rounded-panel border border-line bg-cardin p-3 space-y-1.5">
            <div className="flex items-center justify-between text-xs">
              <span className="text-ink4">{t.dns.adapterLabel}</span>
              <span className="font-semibold text-ink truncate max-w-xs font-mono text-[11px]">
                {dnsStatus.adapter_name}
              </span>
            </div>
            <div className="flex items-center justify-between text-xs">
              <span className="text-ink4">{t.dns.currentDnsLabel}</span>
              <span className={`font-mono text-[11px] font-semibold ${
                dnsStatus.split_dns_active ? "text-emerald-400" : "text-accent"
              }`}>
                {dnsStatus.active_servers?.join(' · ') || (!dnsStatus.split_dns_active && dnsStatus.current_dns.join(' · ')) || t.expert.noData}
              </span>
            </div>
            {dnsStatus.split_dns_active && <div className="flex justify-between gap-3 text-xs text-ink4">Split DNS (NRPT)
              <span className="font-mono text-emerald-400">{dnsStatus.split_dns_servers?.join(' · ') || t.expert.noData}</span>
            </div>}
          </div>
        )}

      </div>

      {/* Smart hosts */}
      <div className="t-card p-5 space-y-4 stagger-item" style={{ "--stagger-i": 2 } as React.CSSProperties}>
          <div className="flex items-center justify-between border-b border-line pb-3">
            <div className="flex items-center gap-3">
              <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-accent-fill/20 to-accent-fill/5 border border-accent-line text-accent shadow-sm shadow-accent-fill/5">
                <FileText className="h-4 w-4 shrink-0" />
              </div>
              <div>
                <h3 className="text-xs font-semibold text-ink">{t.smartHosts.title}</h3>
                <p className="text-[11px] text-ink4">{t.smartHosts.subtitle}</p>
              </div>
            </div>
            <span className={`rounded-chip px-1.5 py-0.5 text-[9px] font-semibold uppercase border shrink-0 ${
              hostsStatus?.enabled
                ? "hosts-on-pill bg-emerald-500/20 text-emerald-300 border-emerald-500/30"
                : "bg-hovert text-ink4 border-line"
            }`}>
              {hostsStatus?.enabled ? t.smartHosts.enabledBadge : t.smartHosts.disabledBadge}
            </span>
          </div>

          <p className="text-[11px] text-ink4 leading-relaxed">{t.smartHosts.howItWorks}</p>
          <p className="text-[10px] text-ink5 leading-relaxed">{t.smartHosts.backupNote}</p>

          {hostsError && (
            <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
              <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
              <span role="alert" className="min-w-0 break-words">{hostsErrorText(hostsError)}</span>
            </div>
          )}

          {/* Sources */}
          <div className="space-y-1.5">
            <span className="text-[11px] font-medium text-ink3">{t.smartHosts.sourcesLabel}</span>
            {hostsStatus?.sources.map((s) => (
              <label
                key={s.id}
                className="flex items-start gap-2.5 rounded-control border border-line bg-card p-2.5 cursor-pointer hover:border-linestrong transition-colors"
              >
                <input
                  type="checkbox"
                  checked={s.enabled}
                  disabled={hostsBusy}
                  onChange={() => handleToggleSource(s.id)}
                  className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-emerald-500 cursor-pointer"
                />
                <span>
                  <span className="block text-xs font-semibold text-ink">{s.name}</span>
                  <span className="block text-[10px] text-ink4 leading-tight mt-0.5">{s.description}</span>
                </span>
              </label>
            ))}
          </div>

          {/* Adblock toggle */}
          <label className="flex items-start gap-2.5 rounded-control border border-line bg-card p-2.5 cursor-pointer hover:border-linestrong transition-colors">
            <input
              type="checkbox"
              checked={hostsStatus?.include_adblock ?? false}
              disabled={hostsBusy}
              onChange={handleToggleAdblock}
              className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-emerald-500 cursor-pointer"
            />
            <span>
              <span className="block text-xs font-semibold text-ink">{t.smartHosts.adblockLabel}</span>
              <span className="block text-[10px] text-ink4 leading-tight mt-0.5">{t.smartHosts.adblockDesc}</span>
            </span>
          </label>

          {/* Status line */}
          {hostsStatus?.enabled && (
            <div className="flex items-center gap-2 text-[11px] text-ink4">
              <Clock className="h-3.5 w-3.5 shrink-0" />
              <span>
                {t.smartHosts.lastUpdateLabel} {formatHostsDate(hostsStatus.last_update)}
                {hostsStatus.entry_count > 0 && (
                  <> · {hostsStatus.entry_count} {t.smartHosts.entriesLabel}</>
                )}
              </span>
            </div>
          )}

          {/* Source problems from the last refresh that still applied */}
          {!hostsError && hostsStatus?.enabled && hostsStatus.last_error && (
            <div role="status" className="flex items-center gap-2 text-[11px] text-amber-300/90">
              <AlertCircle className="h-3.5 w-3.5 shrink-0" />
              <span>{hostsErrorText(hostsStatus.last_error, true)}</span>
            </div>
          )}

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={handleToggleSmartHosts}
              disabled={hostsBusy}
              className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold border transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50 ${
                hostsStatus?.enabled
                  ? "bg-hovert hover:bg-rose-500/15 text-ink3 hover:text-rose-300 border-line hover:border-rose-500/30"
                  : "bg-accent-fill hover:opacity-90 text-accent-contrast border-transparent"
              }`}
            >
              {hostsBusy && hostsBusyOp === "toggle" ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : null}
              <span>
                {hostsBusyOp === "toggle"
                  ? t.smartHosts.enabling
                  : hostsStatus?.enabled
                  ? t.smartHosts.disableBtn
                  : t.smartHosts.enableBtn}
              </span>
            </button>
            {hostsStatus?.enabled && (
              <button
                type="button"
                onClick={handleRefreshSmartHosts}
                disabled={hostsBusy}
                className="flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
              >
                <RefreshCw className={`h-3.5 w-3.5 ${hostsBusyOp === "refresh" ? "animate-spin" : ""}`} />
                <span>{hostsBusyOp === "refresh" ? t.smartHosts.refreshing : t.smartHosts.refreshNowBtn}</span>
              </button>
            )}
          </div>
        </div>

      <dialog ref={resolverDialog} aria-labelledby="resolver-title"
        className="m-auto w-[min(830px,94vw)] max-h-[90vh] rounded-2xl border border-line bg-card text-ink shadow-2xl backdrop:bg-black/60"
        onClick={e => { if (e.target === e.currentTarget) e.currentTarget.close(); }}>
        <div className="p-5 space-y-4">
        <div className="flex items-center gap-3 border-b border-line pb-3">
          <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-accent-fill/20 to-accent-fill/5 border border-accent-line text-accent shadow-sm shadow-accent-fill/5">
            <Server className="h-4 w-4 shrink-0" />
          </div>
          <div>
            <h3 id="resolver-title" className="text-sm font-semibold text-ink">{t.dns.serversTitle}</h3>
            <p className="text-[11px] text-ink4">{dnsStatus?.adapter_name} · {dnsScope === 'split' ? t.dns.scopeSplitTitle : t.dns.scopeFullTitle}</p>
          </div>
          <button type="button" aria-label={t.dns.refreshCurrentTitle} className="ml-auto p-2 text-ink3 hover:text-accent" disabled={dnsBusy} onClick={loadDns}><RefreshCw size={16} className={isLoadingDns ? 'animate-spin' : ''}/></button>
          <button type="button" aria-label={t.dns.closeBtn} className="p-2 text-ink3 hover:text-ink" onClick={() => resolverDialog.current?.close()}><X size={18}/></button>
        </div>
        <div className="text-xs space-y-1.5" aria-live="polite">
          <div className="flex justify-between gap-2 text-ink3">IPv4 · {t.dns.currentDnsLabel}<span className="text-accent font-mono">{dnsStatus?.active_servers?.join(' · ') || t.expert.noData}</span></div>
          {dnsStatus?.split_dns_active && <div className="flex justify-between gap-2 text-ink3">Split DNS · NRPT<span className="text-accent font-mono">{dnsStatus.split_dns_servers?.join(' · ')}</span></div>}
          {dnsError && <p role="alert" className="text-rose-400">{dnsError}</p>}
          {dnsMessage && <p className="text-emerald-400">{dnsMessage}</p>}
        </div>

        {/* DNS Providers List */}
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
          {dnsStatus?.available_providers?.map((p) => {
            const splitDefault = dnsScope === 'split' && p.id === 'system';
            const isCurrent = splitDefault ? !dnsStatus.split_dns_active :
              (dnsStatus.active_provider_id || dnsStatus.current_provider) === p.id &&
              (dnsScope === 'split' ? dnsStatus.split_dns_active : dnsStatus.dns_scope !== 'split');
            const isApplying = applyingDnsId === p.id;

            return (
              <div
                key={p.id}
                className={`flex items-center justify-between rounded-panel border p-3 transition-colors hover-lift ${
                  isCurrent
                    ? "border-linestrong bg-hovert"
                    : "border-line bg-cardin hover:border-line hover:bg-raise"
                }`}
              >
                <div className="min-w-0 space-y-0.5 pr-2 break-words">
                  <div className="flex items-center gap-2">
                    <span className="text-xs font-semibold text-ink">{splitDefault ? t.dns.currentDnsLabel : p.name}</span>
                  </div>
                  <p className="text-[11px] text-ink4 font-mono">
                    {splitDefault ? dnsStatus.active_servers?.join(' · ') || t.expert.noData : p.id === 'system' ? t.dns.dhcpProvider : [p.primary, p.secondary].filter(ip => ip && ip !== '-').join(' · ')}
                  </p>
                  <p className="text-[10px] text-ink5 leading-tight">
                    {splitDefault ? t.dns.adapterLabel : p.description}
                  </p>
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  {p.id.startsWith("custom:") && (
                    <button
                      type="button"
                      onClick={() => handleRemoveCustomDns(p.id)}
                      disabled={dnsBusy || isCurrent}
                      title={t.dns.customDeleteTitle}
                      className="flex items-center justify-center rounded-control p-1.5 text-ink5 hover:text-rose-400 hover:bg-rose-500/10 border border-transparent hover:border-rose-500/30 transition-all cursor-pointer"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => handleApplyDns(p.id)}
                    disabled={isCurrent || dnsBusy}
                    className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold transition-all cursor-pointer disabled:cursor-not-allowed shrink-0 ${
                      isCurrent
                        ? dnsStatus.split_dns_active
                          ? "bg-emerald-500/15 text-emerald-300 border border-emerald-500/30"
                          : "bg-accent-wash text-accent-soft border border-accent-line"
                        : "bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line"
                    }`}
                  >
                    {isApplying ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin text-accent" />
                    ) : isCurrent ? (
                      <>
                        <Check className="h-3.5 w-3.5" />
                        <span>{dnsStatus.split_dns_active ? t.dns.splitActiveBadge : t.dns.activeBadge}</span>
                      </>
                    ) : (
                      <span>{t.dns.applyBtn}</span>
                    )}
                  </button>
                </div>
              </div>
            );
          })}
        </div>

        {/* Custom DNS form */}
        <div className="rounded-panel border border-line bg-cardin p-4 space-y-3">
          <div>
            <h4 className="text-xs font-semibold text-ink">{t.dns.customTitle}</h4>
            <p className="text-[11px] text-ink4">{t.dns.customSubtitle}</p>
          </div>
          <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
            <div className="space-y-1">
              <label className="text-[10px] font-medium text-ink4 min-h-8 flex items-end">{t.dns.customNameLabel}</label>
              <input
                type="text"
                value={customName}
                onChange={(e) => setCustomName(e.target.value)}
                placeholder={t.dns.customNamePlaceholder}
                maxLength={60}
                className="w-full rounded-control border border-line bg-card px-2.5 py-1.5 text-xs text-ink placeholder:text-ink5 focus:border-accent-line focus:outline-none"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[10px] font-medium text-ink4 min-h-8 flex items-end">{t.dns.customPrimaryLabel}</label>
              <input
                type="text"
                value={customPrimary}
                onChange={(e) => setCustomPrimary(e.target.value)}
                placeholder={t.dns.customPrimaryPlaceholder}
                inputMode="decimal"
                className="w-full rounded-control border border-line bg-card px-2.5 py-1.5 text-xs text-ink placeholder:text-ink5 font-mono focus:border-accent-line focus:outline-none"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[10px] font-medium text-ink4 min-h-8 flex items-end">{t.dns.customSecondaryLabel}</label>
              <input
                type="text"
                value={customSecondary}
                onChange={(e) => setCustomSecondary(e.target.value)}
                placeholder={t.dns.customSecondaryPlaceholder}
                inputMode="decimal"
                className="w-full rounded-control border border-line bg-card px-2.5 py-1.5 text-xs text-ink placeholder:text-ink5 font-mono focus:border-accent-line focus:outline-none"
              />
            </div>
          </div>
          <button
            type="button"
            onClick={handleAddCustomDns}
            disabled={dnsBusy || !customName.trim() || !customPrimary.trim()}
            className="flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
          >
            {isAddingCustom ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Plus className="h-3.5 w-3.5" />
            )}
            <span>{t.dns.customAddBtn}</span>
          </button>
        </div>
        </div>
      </dialog>

      <ResolverCheck onAdd={address => {
        setCustomName(address);
        setCustomPrimary(address);
        setCustomSecondary('');
        resolverDialog.current?.showModal();
        resolverDialog.current?.querySelector('input')?.focus();
      }} />

      {/* YouTube throttle */}
      <div id="expert-youtube" tabIndex={-1} className="t-card p-5 space-y-4 stagger-item" style={{ "--stagger-i": 3 } as React.CSSProperties}>
          <div className="flex items-center justify-between gap-2 border-b border-line pb-3">
            <div className="flex items-center gap-3 min-w-0">
              <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-red-500/20 to-red-600/5 border border-red-500/25 text-red-400 shadow-sm shadow-red-500/5">
                <Gauge className="h-4 w-4 shrink-0" />
              </div>
              <div className="min-w-0">
                <h3 className="text-xs font-semibold text-ink">{t.youtubeThrottle.title}</h3>
                <p className="text-[11px] text-ink4">{t.youtubeThrottle.description}</p>
              </div>
            </div>
            {(hostsStatus?.youtube_blocked_count ?? 0) > 0 && (
              <span className="rounded-chip px-1.5 py-0.5 text-[9px] font-semibold uppercase border shrink-0 bg-red-500/15 text-red-300 border-red-500/30">
                {t.dnsTab.blockedShort}: {hostsStatus?.youtube_blocked_count}
              </span>
            )}
          </div>

          {!hostsStatus?.enabled && (
            <p className="text-[11px] text-amber-300/90 leading-relaxed">{t.youtubeThrottle.needSmartHosts}</p>
          )}

          {/* Lane toggle */}
          <label className="flex items-start gap-2.5 rounded-control border border-line bg-card p-2.5 cursor-pointer hover:border-linestrong transition-colors">
            <input
              type="checkbox"
              checked={hostsStatus?.youtube_throttle_enabled ?? false}
              disabled={hostsBusy || ytBusy}
              onChange={handleToggleYtLane}
              className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-red-500 cursor-pointer"
            />
            <span>
              <span className="block text-xs font-semibold text-ink">{t.youtubeThrottle.laneLabel}</span>
              <span className="block text-[10px] text-ink4 leading-tight mt-0.5">{t.youtubeThrottle.laneDesc}</span>
            </span>
          </label>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={handleRunYtCheck}
              disabled={ytBusy || hostsBusy || isSpeedRunning}
              className="flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
            >
              {ytBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
              <span>{t.youtubeThrottle.checkBtn}</span>
            </button>
            {ytBusy && <span className="text-[11px] text-ink4">{t.youtubeThrottle.checking}</span>}
          </div>

          {ytError && (
            <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
              <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
              <span>{ytError}</span>
            </div>
          )}

          {ytResult && !ytBusy && (
            <div className="space-y-1.5 text-[11px] text-ink3 leading-relaxed">
              {ytNotice}
              {ytResult.outcome === "throttled" && (
                <>
                  <p>
                    {t.youtubeThrottle.checkedLabel} {ytChecked}, {t.youtubeThrottle.throttledLabel}{" "}
                    {ytResult.nodes.filter((n) => n.verdict === "throttled").length}
                    {ytRecordedUnreachable.length > 0 && (
                      <>
                        , {t.youtubeThrottle.unreachableLabel} {ytRecordedUnreachable.length}
                      </>
                    )}
                    . {t.youtubeThrottle.throttledText}
                    {ytResult.applied
                      ? ` ${t.youtubeThrottle.appliedNote}`
                      : ytResult.lane_enabled || ytResult.read_only || ytResult.apply_error
                        ? ""
                        : ` ${t.youtubeThrottle.laneOffNote}`}
                  </p>
                  <p className="font-mono text-[10px] text-ink4 break-all">
                    {ytResult.nodes
                      .filter((n) => n.verdict === "throttled")
                      .map((n) => n.host)
                      .join(", ")}
                  </p>
                  {ytRecordedUnreachable.length > 0 && (
                    <p className="text-[10px] text-ink4">
                      {t.youtubeThrottle.unreachableLabel}{" "}
                      <span className="font-mono break-all">
                        {ytRecordedUnreachable.map((n) => n.host).join(", ")}
                      </span>
                    </p>
                  )}
                </>
              )}
              {ytResult.outcome === "mixed" && (
                <>
                  <p>
                    {t.youtubeThrottle.checkedLabel} {ytChecked}, {t.youtubeThrottle.unreachableLabel}{" "}
                    {ytRecordedUnreachable.length}. {t.youtubeThrottle.mixedText}
                    {ytResult.applied
                      ? ` ${t.youtubeThrottle.appliedNote}`
                      : ytResult.lane_enabled || ytResult.read_only || ytResult.apply_error
                        ? ""
                        : ` ${t.youtubeThrottle.laneOffNote}`}
                  </p>
                  <p className="font-mono text-[10px] text-ink4 break-all">
                    {ytRecordedUnreachable.map((n) => n.host).join(", ")}
                  </p>
                  {ytResult.substitution.length > 0 && (
                    <p>
                      {ytResult.substitution.some((s) => s.verdict === "fast")
                        ? t.youtubeThrottle.substitutionWorks
                        : t.youtubeThrottle.substitutionFailed}
                    </p>
                  )}
                </>
              )}
              {ytResult.mapping_node && (
                <p className="text-ink4">
                  {t.youtubeThrottle.mappingLabel}{" "}
                  <span className="font-mono text-[10px]">{ytResult.mapping_node}</span>
                </p>
              )}
              {ytResult.apply_error && (
                <p className="text-rose-300">
                  {t.youtubeThrottle.applyErrorLabel} {hostsErrorText(ytResult.apply_error)}
                </p>
              )}
            </div>
          )}

          <p className="text-[10px] text-ink5 leading-relaxed">{t.youtubeThrottle.dohNote}</p>
        </div>

      {/* YouTube asset-host repair: fixing previews */}
      <div className="t-card p-5 space-y-4 stagger-item" style={{ "--stagger-i": 4 } as React.CSSProperties}>
        <div className="flex items-center justify-between gap-2 border-b border-line pb-3">
          <div className="flex items-center gap-3 min-w-0">
            <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-sky-500/20 to-sky-600/5 border border-sky-500/25 text-sky-400 shadow-sm shadow-sky-500/5">
              <ImageOff className="h-4 w-4 shrink-0" />
            </div>
            <div className="min-w-0">
              <h3 className="text-xs font-semibold text-ink">{t.youtubeAssets.title}</h3>
              <p className="text-[11px] text-ink4">{t.youtubeAssets.description}</p>
            </div>
          </div>
          {(hostsStatus?.youtube_asset_fixed_count ?? 0) > 0 && (
            <span className="rounded-chip px-1.5 py-0.5 text-[9px] font-semibold uppercase border shrink-0 bg-sky-500/15 text-sky-300 border-sky-500/30">
              {t.youtubeAssets.summaryHealed} {hostsStatus?.youtube_asset_fixed_count}
            </span>
          )}
        </div>

        {!hostsStatus?.enabled && (
          <p className="text-[11px] text-amber-300/90 leading-relaxed">{t.youtubeAssets.needSmartHosts}</p>
        )}

        <label className="flex items-start gap-2.5 rounded-control border border-line bg-card p-2.5 cursor-pointer hover:border-linestrong transition-colors">
          <input
            type="checkbox"
            checked={hostsStatus?.youtube_asset_healing_enabled ?? false}
            disabled={hostsBusy || assetBusy}
            onChange={handleToggleAssetLane}
            className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-sky-500 cursor-pointer"
          />
          <span>
            <span className="block text-xs font-semibold text-ink">{t.youtubeAssets.laneLabel}</span>
            <span className="block text-[10px] text-ink4 leading-tight mt-0.5">{t.youtubeAssets.laneDesc}</span>
          </span>
        </label>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={handleRunAssetCheck}
            disabled={assetBusy || hostsBusy}
            className="flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold bg-hovert hover:bg-accent-fill hover:text-accent-contrast text-ink3 border border-line transition-all cursor-pointer disabled:cursor-not-allowed disabled:opacity-50"
          >
            {assetBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
            <span>{t.youtubeAssets.checkBtn}</span>
          </button>
          {assetBusy && <span className="text-[11px] text-ink4">{t.youtubeAssets.checking}</span>}
        </div>

        {assetError && (
          <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
            <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
            <span>{assetError}</span>
          </div>
        )}

        {assetResult && !assetBusy && (
          <div className="space-y-1.5 text-[11px] text-ink3 leading-relaxed">
            <p>
              {t.youtubeAssets.summaryAlive} {assetResult.alive}, {t.youtubeAssets.summaryHealed}{" "}
              {assetResult.healed}, {t.youtubeAssets.summaryDead} {assetResult.dead}.
            </p>
            {assetResult.dead === 0 && assetResult.healed === 0 && <p>{t.youtubeAssets.allGoodText}</p>}
            {assetResult.healed > 0 && (
              <p>
                {t.youtubeAssets.healedText}
                {assetResult.applied
                  ? ` ${t.youtubeAssets.appliedNote}`
                  : ` ${t.youtubeAssets.laneOffNote}`}
              </p>
            )}
            {assetResult.dead > 0 && <p>{t.youtubeAssets.deadText}</p>}
            {assetResult.apply_error && (
              <p className="text-rose-300">
                {t.youtubeAssets.applyErrorLabel} {hostsErrorText(assetResult.apply_error)}
              </p>
            )}
          </div>
        )}

        <p className="text-[10px] text-ink5 leading-relaxed">{t.youtubeAssets.dohNote}</p>
      </div>

      {/* YouTube video CDN sample */}
      <div id="expert-speed" tabIndex={-1} className="t-card p-5 space-y-4 stagger-item" style={{ "--stagger-i": 1 } as React.CSSProperties}>
        <div className="flex items-center justify-between border-b border-line pb-3">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 min-w-[36px] max-w-[36px] aspect-square shrink-0 items-center justify-center rounded-panel bg-gradient-to-br from-red-500/20 to-red-600/5 border border-red-500/25 text-red-400 shadow-sm shadow-red-500/5">
              <Tv className="h-4 w-4 shrink-0" />
            </div>
            <div>
              <h3 className="text-xs font-semibold text-ink">{t.speedtest.title}</h3>
              <p className="text-[11px] text-ink4">{t.speedtest.subtitle}</p>
            </div>
          </div>
        </div>

        {speedError && (
          <div className="flex items-start gap-2.5 rounded-panel border border-rose-500/30 bg-rose-500/10 p-3 text-xs text-rose-300">
            <AlertCircle className="h-4 w-4 shrink-0 text-rose-400 mt-0.5" />
            <span>{speedError}</span>
          </div>
        )}

        {/* Digital Benchmark Display */}
        <div className="rounded-panel border border-line bg-cardin p-5 flex flex-col items-center justify-center space-y-4">
          <div className="flex items-center gap-2 text-xs text-ink4">
            <Activity className="h-3.5 w-3.5 text-red-400" />
            <span>{t.speedtest.targetNode}</span>
          </div>

          {/* Speed Value & Live Pulse */}
          <div className="flex flex-col items-center justify-center py-2">
            {isSpeedRunning ? (
              <div className="flex flex-col items-center space-y-2">
                <Loader2 className="h-8 w-8 animate-spin text-red-400" />
                <span className="text-xs font-medium text-ink3">
                  {t.speedtest.measuringNote}
                </span>
                {/* Indeterminate progress: the measurement has no honest % */}
                <div className="w-56 h-1.5 bg-hovert rounded-full overflow-hidden">
                  <div className="h-full w-full bg-red-500/70 animate-pulse rounded-full" />
                </div>
              </div>
            ) : speedValue != null ? (
              <div className="flex flex-col items-center">
                <div className="flex items-baseline gap-1.5">
                  <span className="text-4xl font-extrabold tracking-tight text-ink font-mono">
                    {speedValue.toFixed(1)}
                  </span>
                  <span className="text-xs font-bold uppercase text-red-400 font-mono">
                    {t.speedtest.mbps}
                  </span>
                </div>
                {currentTier && (
                  <span
                    className={`mt-2 rounded-chip border px-2.5 py-0.5 text-xs font-semibold ${currentTier.badgeClass}`}
                  >
                    {currentTier.label}
                  </span>
                )}
              </div>
            ) : (
              <div className="flex flex-col items-center text-center py-2 space-y-1">
                <span className="text-2xl font-bold font-mono text-ink5">—</span>
                <span className="text-xs text-ink4">
                  {!speedResult && t.speedtest.pressToStart}
                </span>
              </div>
            )}
          </div>

          {/* Action Button */}
          <button
            type="button"
            onClick={handleStartSpeedtest}
            disabled={isSpeedRunning || ytBusy}
            className="flex items-center gap-2 rounded-panel bg-danger-fill hover:bg-danger-fill-hover px-6 py-2.5 text-xs font-semibold text-white shadow-sm transition-all active:scale-[0.98] cursor-pointer disabled:opacity-50"
          >
            {isSpeedRunning ? (
              <>
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                <span>{t.speedtest.running}</span>
              </>
            ) : (
              <>
                <Play className="h-3.5 w-3.5 fill-current" />
                <span>{t.speedtest.runBtn}</span>
              </>
            )}
          </button>
        </div>

        {/* Speedtest Metrics Cards */}
        {speedResult && (
          <div className="space-y-2 rounded-panel border border-line bg-cardin p-3.5">
            <VideoEvidence sample={speedResult}/>
            {speedValue != null && (
            <div className="grid grid-cols-2 gap-3 text-xs">
              <div className="flex items-center gap-2">
                <Timer className="h-4 w-4 text-ink5" />
                <span className="text-ink4">{t.speedtest.resultDuration}</span>
                <span className="font-mono font-semibold text-ink2">
                  {(speedResult.duration_ms / 1000).toFixed(2)} {t.speedtest.secShort}
                </span>
              </div>
              <div className="flex items-center gap-2">
                <DownloadCloud className="h-4 w-4 text-ink5" />
                <span className="text-ink4">{t.speedtest.resultPayload}</span>
                <span className="font-mono font-semibold text-ink2">
                  {(speedResult.bytes_downloaded / (1024 * 1024)).toFixed(1)} {t.speedtest.mbShort}
                </span>
              </div>
            </div>)}
            {currentTier && (
              <div className="pt-2 border-t border-line text-[11px] text-ink4 flex items-center gap-1.5">
                <ShieldCheck className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                <span>{currentTier.desc}</span>
              </div>
            )}
          </div>
        )}

        {/* Speed Requirements Helper Card */}
        <div className="rounded-panel border border-line bg-cardin p-3 space-y-1.5 text-[11px]">
          <span className="font-semibold text-ink3">{t.speedtest.bitrateTitle}</span>
          <div className="grid grid-cols-2 gap-x-3 gap-y-1 text-ink4">
            <div>• <span className="font-mono font-semibold">{t.speedtest.bitrate4k}</span></div>
            <div>• <span className="font-mono font-semibold">{t.speedtest.bitrate2k}</span></div>
            <div>• <span className="font-mono font-semibold">{t.speedtest.bitrateFhd}</span></div>
            <div>• <span className="font-mono font-semibold">{t.speedtest.bitrateHd}</span></div>
          </div>
        </div>
      </div>
      <DnsSplitModal isOpen={isDnsSplitOpen} onClose={() => setIsDnsSplitOpen(false)} />
    </div>
  );
});
