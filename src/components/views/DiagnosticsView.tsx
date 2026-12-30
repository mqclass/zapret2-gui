import React, { useCallback, useState } from "react";
import { DiagnosticsCard } from "../DiagnosticsCard";
import { NetworkDoctorModal } from "../NetworkDoctorModal";
import { ClassifierModal, ClassifierTargetRequest } from "../ClassifierModal";
import { DiagnosticsReport, ProbeStatus, StartStrategy } from "../../types";
import { NavTab } from "../Sidebar";
import { Wrench, HelpCircle } from "lucide-react";
import { useI18n } from "../../i18n";
import { isAutoTuneModalOpen, isProbeCycleRunning } from "../../utils/watchdog";
import { classifierOrigin } from "../../utils/classifier";
import { RobloxDiagnostics } from '../RobloxDiagnostics';

interface DiagnosticsViewProps {
  diagnostics: DiagnosticsReport;
  onRefreshProbes: () => void;
  isRefreshingProbes: boolean;
  onSelectAndStartStrategy: StartStrategy;
  onNavigateTab: (tab: NavTab) => void;
  /** The simple layout collapses custom checks until requested. */
  variant?: "full" | "simple";
}

/** Classification targets mirrored from the diagnostics report. Names
 * are proper nouns, shown as-is in every locale (same precedent as the
 * auto-tune results list). */
const CLASSIFIER_TARGETS: { id: string; name: string; key: "youtube" | "discord" | "discord_voice" | "telegram" | "twitter" }[] = [
  { id: "youtube", name: "YouTube", key: "youtube" },
  { id: "discord", name: "Discord", key: "discord" },
  { id: "discord_voice", name: "Discord CDN", key: "discord_voice" },
  { id: "telegram", name: "Telegram", key: "telegram" },
  { id: "twitter", name: "X (Twitter)", key: "twitter" },
];

const statusDot = (status: ProbeStatus) =>
  status === "operational"
    ? "bg-emerald-400"
    : status === "degraded"
      ? "bg-amber-400"
      : status === "blocked"
        ? "bg-rose-400"
        : "bg-slate-500";

export const DiagnosticsView: React.FC<DiagnosticsViewProps> = React.memo(
  ({ diagnostics, onRefreshProbes, isRefreshingProbes, onSelectAndStartStrategy, onNavigateTab, variant = "full" }) => {
    const { t } = useI18n();
    const [isDoctorOpen, setIsDoctorOpen] = useState(false);
    const [classifierReq, setClassifierReq] = useState<ClassifierTargetRequest | null>(null);
    const [isClassifierOpen, setIsClassifierOpen] = useState(false);
    const [classifierBusyNote, setClassifierBusyNote] = useState(false);
    const [customDomain, setCustomDomain] = useState("");
    const customInput = React.useRef<HTMLInputElement>(null);

    const startClassify = useCallback((req: ClassifierTargetRequest) => {
      // §4.2: never start under another probe cycle or the auto-tune
      // modal — say so instead of queueing.
      if (isProbeCycleRunning() || isAutoTuneModalOpen()) {
        setClassifierBusyNote(true);
        return;
      }
      setClassifierBusyNote(false);
      setClassifierReq(req);
      setIsClassifierOpen(true);
    }, []);

    return (
      <div className={variant === "simple" ? "space-y-3 pb-3" : "space-y-6 pb-6"}>
        {/* Doctor: a compact one-line row in the simple view, the full
            banner in the expert view. Both open the same modal. */}
        {variant === "simple" ? (
          <div className="flex items-center justify-between gap-3 rounded-panel border border-warnline bg-warnwash p-3">
            <div className="flex items-center gap-3 min-w-0">
              <div className="flex h-5 w-5 shrink-0 items-center justify-center text-amber-400">
                <Wrench className="h-4 w-4" />
              </div>
              <div className="min-w-0">
                <h3 className="text-xs font-semibold text-ink truncate">{t.doctor.title}</h3>
                {/* No truncate: the description wraps to a second line
                    instead of cutting mid-word ("...и з…"). */}
                <p className="text-[11px] text-ink4 mt-0.5 leading-snug">{t.doctor.bannerDescSimple}</p>
              </div>
            </div>
            <button
              type="button"
              onClick={() => setIsDoctorOpen(true)}
              className="flex items-center justify-center gap-2 rounded-control bg-amber-500 hover:bg-amber-400 text-slate-950 font-semibold px-4 py-2 text-xs transition-all active:scale-[0.98] cursor-pointer shrink-0"
            >
              <Wrench className="h-3.5 w-3.5" />
              <span>{t.doctor.bannerBtn}</span>
            </button>
          </div>
        ) : (
          <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-4 rounded-panel border border-warnline bg-warnwash p-4 stagger-item" style={{ "--stagger-i": 0 } as React.CSSProperties}>
            <div className="flex items-center gap-3">
              <div className="flex h-5 w-5 shrink-0 items-center justify-center text-amber-400">
                <Wrench className="h-4 w-4" />
              </div>
              <div>
                <h3 className="text-xs font-semibold text-ink flex items-center gap-2">
                  <span>{t.doctor.title}</span>
                  <span className="rounded-chip bg-amber-500/15 border border-amber-500/25 px-1.5 py-0.5 text-[9px] font-medium text-amber-300">
                    Self-Healing
                  </span>
                </h3>
                <p className="text-[11px] text-ink4 mt-0.5">
                  {t.doctor.bannerDesc}
                </p>
              </div>
            </div>

            <button
              type="button"
              onClick={() => setIsDoctorOpen(true)}
              className="flex items-center justify-center gap-2 rounded-control bg-amber-500 hover:bg-amber-400 text-slate-950 font-semibold px-4 py-2 text-xs transition-all active:scale-[0.98] cursor-pointer shrink-0"
            >
              <Wrench className="h-3.5 w-3.5" />
              <span>{t.doctor.bannerBtn}</span>
            </button>
          </div>
        )}

        {/* Block classifier: why a site does not open (provider side) */}
        <div className="rounded-panel border border-line bg-card p-4 stagger-item" style={{ "--stagger-i": 1 } as React.CSSProperties}>
          <div className="flex items-center gap-3">
            <div className="flex h-5 w-5 shrink-0 items-center justify-center text-ink4">
              <HelpCircle className="h-4 w-4" />
            </div>
            <div>
              <h3 className="text-xs font-semibold text-ink">{t.classifier.bannerTitle}</h3>
              <p className="text-[11px] text-ink4 mt-0.5">{t.classifier.bannerDesc}</p>
            </div>
          </div>

          <div className="mt-3 flex flex-wrap items-center gap-2">
            <span className="text-[11px] text-ink4">{t.classifier.targetLabel}:</span>
            {CLASSIFIER_TARGETS.map((target) => {
              const status = diagnostics[target.key]?.status ?? "checking";
              return (
                <button
                  key={target.id}
                  type="button"
                  onClick={() => startClassify({ target: target.id, targetName: target.name })}
                  className="flex items-center gap-1.5 rounded-control border border-linestrong bg-raise px-3 py-1.5 text-[11px] font-semibold text-ink2 hover:bg-linestrong transition-colors cursor-pointer"
                >
                  <span className={`h-1.5 w-1.5 rounded-full ${statusDot(status)}`} />
                  {target.name}
                </button>
              );
            })}
          </div>

          <details className="mt-3 text-[11px] text-ink3" open={variant === 'full' || undefined}>
            <summary className="cursor-pointer font-semibold">{t.classifier.checkHost}</summary>
            <p className="mt-2 leading-relaxed">{t.classifier.videoHostHint}</p>
            <form
              className="mt-3 flex items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                const value = customDomain.trim();
                if (!value) return;
                // Only the origin is checked. Keep signed URLs and credentials
                // out of the confirmation, IPC payload and copied report.
                const url = classifierOrigin(value);
                if (!url) {
                  customInput.current?.setCustomValidity(t.classifier.customInvalid);
                  customInput.current?.reportValidity();
                  return;
                }
                const known = CLASSIFIER_TARGETS.find(item => item.id === value);
                if (!known) setCustomDomain(url.host);
                startClassify({ target: known?.id ?? url.target, targetName: known?.name ?? url.host });
              }}
            >
              <input
                ref={customInput}
                type="text"
                aria-label={t.classifier.customPlaceholder}
                autoComplete="off"
                spellCheck={false}
                value={customDomain}
                onPaste={(e) => {
                  // Remove the signature before rendering a pasted Network URL.
                  const input = e.clipboardData.getData('text').trim();
                  if (!/[/?#@]/.test(input)) return;
                  const origin = classifierOrigin(input);
                  if (!origin) return;
                  e.preventDefault();
                  e.currentTarget.setCustomValidity('');
                  setCustomDomain(origin.target);
                }}
                onChange={(e) => {
                  e.currentTarget.setCustomValidity("");
                  setCustomDomain(e.target.value);
                }}
                placeholder={t.classifier.customPlaceholder}
                className="min-w-0 flex-1 rounded-control border border-linestrong bg-raise px-3 py-1.5 text-[11px] text-ink placeholder:text-ink4 outline-none focus:border-accent"
              />
              <button
                type="submit"
                className="rounded-control bg-accent px-3 py-1.5 text-[11px] font-semibold text-white hover:opacity-90 cursor-pointer shrink-0"
              >
                {t.classifier.customBtn}
              </button>
            </form>
          </details>

          {classifierBusyNote && (
            <p className="mt-2 text-[11px] text-amber-300">{t.classifier.busyNote}</p>
          )}
        </div>

        {/* Real-Time Probes & Auto-Tune Card */}
        <DiagnosticsCard
          report={diagnostics}
          onRefresh={onRefreshProbes}
          isRefreshing={isRefreshingProbes}
          onSelectAndStartStrategy={onSelectAndStartStrategy}
          onNavigateTab={onNavigateTab}
          variant={variant}
        />

        <RobloxDiagnostics/>

        {/* Network Doctor Modal */}
        <NetworkDoctorModal
          isOpen={isDoctorOpen}
          onClose={() => setIsDoctorOpen(false)}
          onSuccessRefresh={onRefreshProbes}
          simple={variant === "simple"}
        />

        {/* Block Classifier Modal */}
        <ClassifierModal
          open={isClassifierOpen}
          request={classifierReq}
          onClose={() => setIsClassifierOpen(false)}
          onOpenStrategies={() => onNavigateTab("presets")}
        />
      </div>
    );
  }
);
