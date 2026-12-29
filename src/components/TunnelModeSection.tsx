import React from "react";
import { Loader2 } from "lucide-react";
import type { EngineSnapshot, SplitTunnelMode } from "../types";
import { useI18n } from "../i18n";
import { SplitTunnelBar } from "./SplitTunnelBar";
import { isAutoTuneModalOpen, isProbeCycleRunning, liveStatus, runningPreset } from "../utils/watchdog";
import { profileCheckError } from "../utils/error";

interface TunnelModeSectionProps {
  currentMode: SplitTunnelMode;
  /** Mode the running engine was launched with; null when the mode
   * does not apply to the active strategy (Ultimate, custom args)
   * or the backend did not report it. */
  appliedMode?: SplitTunnelMode | null;
  isRunning: boolean;
  activeStrategyId: string | null;
  activeStrategyName: string | null;
  activePid: number | null;
  activeCustomArgs?: boolean;
  onModeChange: (mode: SplitTunnelMode, expected?: EngineSnapshot) => Promise<void>;
  disabled?: boolean;
}

/**
 * Lua tunnel modes (FULL / STRICT / GAME) with the restart-confirm flow.
 * Capture the process at selection time. Only offer a restart for an
 * applicable mode change; custom launches must keep their arguments.
 */
export const TunnelModeSection: React.FC<TunnelModeSectionProps> = ({
  currentMode,
  appliedMode = null,
  isRunning,
  activeStrategyId,
  activeStrategyName,
  activePid,
  activeCustomArgs = false,
  onModeChange,
  disabled = false,
}) => {
  const { t } = useI18n();

  const [pending, setPending] = React.useState<{ mode: SplitTunnelMode; run: EngineSnapshot } | null>(null);
  const [isApplyingMode, setIsApplyingMode] = React.useState(false);
  const [modeError, setModeError] = React.useState<string | null>(null);

  const busy = disabled || isApplyingMode || isProbeCycleRunning() || isAutoTuneModalOpen();
  const confirmed = pending && isRunning && !activeCustomArgs && pending.run.pid === activePid &&
    pending.run.active_strategy === activeStrategyId && appliedMode !== null && appliedMode !== pending.mode ? pending : null;

  const change = async (mode: SplitTunnelMode, action: 'select' | 'save' | 'restart') => {
    if (busy || (action === 'restart' && !confirmed)) return;
    setPending(null);
    setIsApplyingMode(true);
    setModeError(null);
    try {
      // Even a previously saved mode can still be waiting for a restart.
      if (action === 'select' && isRunning && appliedMode && mode !== appliedMode && !activeCustomArgs) {
        const run = await liveStatus();
        if (!runningPreset(run) || run.pid !== activePid || run.active_strategy !== activeStrategyId) {
          throw new Error('ENGINE_CHANGED');
        }
        setPending({ mode, run });
      } else if (action === 'restart' || mode !== currentMode) {
        await onModeChange(mode, action === 'restart' ? confirmed?.run : undefined);
      }
    } catch (err) {
      setModeError(profileCheckError(err, t));
    } finally {
      setIsApplyingMode(false);
    }
  };

  return (
    <div className="space-y-3">
      <SplitTunnelBar
        currentMode={currentMode}
        onModeChange={mode => void change(mode, 'select')}
        activeStrategyName={activeStrategyName}
        isRunning={isRunning}
        appliedMode={appliedMode}
        disabled={busy}
      />
      {confirmed && (
        <div className="rounded-panel border border-amber-500/30 bg-amber-500/10 px-3 py-3">
          <p className="text-xs font-semibold text-amber-300">
            {t.appSplit.confirmRestartTitle} · {confirmed.mode === 'game_mode' ? t.splitTunnel.badgeGame : confirmed.mode === 'strict' ? t.splitTunnel.badgeStrict : t.splitTunnel.badgeFull}
          </p>
          <p className="mt-1 text-[11px] leading-relaxed text-amber-300/90">
            {t.appSplit.restartWarning}
          </p>
          <div className="mt-3 flex flex-wrap gap-2">
            <button
              onClick={() => void change(confirmed.mode, 'restart')}
              disabled={busy}
              className="flex items-center gap-1.5 rounded-control px-3 py-1.5 text-xs font-semibold bg-accent-fill text-accent-contrast hover:opacity-90 transition-all cursor-pointer disabled:opacity-50"
            >
              <span>{t.appSplit.restartNow}</span>
            </button>
            {confirmed.mode !== currentMode && <button
              onClick={() => void change(confirmed.mode, 'save')}
              disabled={busy}
              className="rounded-control px-3 py-1.5 text-xs font-medium text-ink4 hover:text-ink hover:bg-hovert border border-line transition-all cursor-pointer disabled:opacity-50"
            >
              {t.appSplit.saveOnly}
            </button>}
            <button
              onClick={() => setPending(null)}
              disabled={isApplyingMode}
              className="rounded-control px-3 py-1.5 text-xs font-medium text-ink4 hover:text-ink hover:bg-hovert border border-line transition-all cursor-pointer disabled:opacity-50"
            >
              {t.appSplit.cancel}
            </button>
          </div>
        </div>
      )}
      {isApplyingMode && <Loader2 className="h-4 w-4 animate-spin text-accent" />}
      {modeError && <p role="alert" className="text-xs text-rose-400">{modeError}</p>}
    </div>
  );
};
