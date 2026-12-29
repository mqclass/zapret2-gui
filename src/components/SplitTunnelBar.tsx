import React from "react";
import { Gamepad2, Shield, Filter, Check, SlidersHorizontal } from "lucide-react";
import { SplitTunnelMode } from "../types";
import { useI18n } from "../i18n";

interface SplitTunnelBarProps {
  currentMode: SplitTunnelMode;
  onModeChange: (mode: SplitTunnelMode) => void;
  isRunning: boolean;
  activeStrategyName: string | null;
  /** Mode the running engine was launched with; null when the mode
   * does not apply to the active strategy (Ultimate, custom args)
   * or the backend did not report it. The restart hint is shown only
   * when a restart would actually change something. */
  appliedMode?: SplitTunnelMode | null;
  disabled?: boolean;
}

export const SplitTunnelBar: React.FC<SplitTunnelBarProps> = ({
  currentMode,
  onModeChange,
  isRunning,
  activeStrategyName,
  appliedMode = null,
  disabled = false,
}) => {
  const { t } = useI18n();

  const showRestartHint =
    isRunning && appliedMode !== null && appliedMode !== currentMode;

  const modes: {
    id: SplitTunnelMode;
    label: string;
    desc: string;
    icon: React.ReactNode;
  }[] = [
    {
      id: "full",
      label: t.splitTunnel.badgeFull,
      desc: t.splitTunnel.modeFullDesc,
      icon: <Shield className="h-3.5 w-3.5" />,
    },
    {
      id: "strict",
      label: t.splitTunnel.badgeStrict,
      desc: t.splitTunnel.modeStrictDesc,
      icon: <Filter className="h-3.5 w-3.5" />,
    },
    {
      id: "game_mode",
      label: t.splitTunnel.badgeGame,
      desc: t.splitTunnel.modeGameDesc,
      icon: <Gamepad2 className="h-3.5 w-3.5" />,
    },
  ];

  return (
    <div className="rounded-panel border border-line bg-cardin p-3 space-y-2.5">
      <div className="flex flex-wrap gap-2 items-center justify-between text-xs">
        <div className="flex items-center gap-2">
          <SlidersHorizontal className="h-3.5 w-3.5 text-accent" />
          <span className="font-semibold text-ink3">
            {t.splitTunnel.title}
          </span>
        </div>
        {showRestartHint && (
          <span className="text-[10px] text-amber-400/90 bg-amber-500/10 border border-amber-500/20 px-2 py-0.5 rounded-chip font-medium">
            {t.splitTunnel.restartHint}
          </span>
        )}
      </div>

      <div role="status" className="space-y-1 text-xs text-ink3 break-words">
        {isRunning && <p>{t.splitTunnel.applied}: <strong className="text-ink">{modes.find(m => m.id === appliedMode)?.label ?? '—'}</strong>{activeStrategyName && ` · ${activeStrategyName}`}</p>}
        <p>{t.splitTunnel.saved}: <strong className="text-ink">{modes.find(m => m.id === currentMode)?.label}</strong></p>
      </div>
      <div className="grid grid-cols-1 md:grid-cols-3 gap-2">
        {modes.map((m) => {
          const isSelected = currentMode === m.id;
          return (
            <button
              key={m.id}
              type="button"
              aria-pressed={isSelected}
              onClick={() => onModeChange(m.id)}
              disabled={disabled}
              className={`flex flex-col text-left p-2.5 rounded-control border transition-all cursor-pointer ${
                isSelected
                  ? "bg-hovert border-linestrong text-ink shadow-sm"
                  : "bg-cardin border-line hover:bg-hovert hover:border-linestrong text-ink4"
              } ${disabled ? "opacity-50 cursor-not-allowed" : ""}`}
            >
              <div className="flex items-center justify-between gap-1.5">
                <div className="flex items-center gap-1.5">
                  <span className={isSelected ? "text-accent" : "text-ink5"}>
                    {m.icon}
                  </span>
                  <span className={`text-xs font-semibold ${isSelected ? "text-ink" : "text-ink3"}`}>
                    {m.label}
                  </span>
                </div>
                {isSelected && (
                  <span className="flex h-3.5 w-3.5 items-center justify-center rounded-full bg-accent-wash text-accent">
                    <Check className="h-2.5 w-2.5 stroke-[3]" />
                  </span>
                )}
              </div>
              <p className="text-[11px] text-ink4 mt-1 leading-normal font-normal">
                {m.desc}
              </p>
            </button>
          );
        })}
      </div>

      <p className="text-[10px] leading-snug text-ink5">
        {t.splitTunnel.scopeNote}
      </p>
    </div>
  );
};
