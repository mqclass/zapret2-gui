import React from "react";
import { X } from 'lucide-react';
import { useI18n } from '../../i18n';
import { ExpertNav } from '../ExpertNav';
import { ClassifierSession, DiagnosticsReport, LogEntry, LuaStrategy } from "../../types";
import { NavTab } from "../Sidebar";
import { DiagnosticsView } from "./DiagnosticsView";
import { LogsView } from "./LogsView";

interface DiagnosticsLogsViewProps {
  recovery: Pick<ClassifierSession, 'strategy_id'> | null;
  onDismissRecovery: () => void;
  /** Shell view mode (redesign): false = Простой вид, true = Эксперт. */
  expertMode?: boolean;
  diagnostics: DiagnosticsReport;
  onRefreshProbes: () => void;
  isRefreshingProbes: boolean;
  onSelectAndStartStrategy: (id: string) => void;
  onNavigateTab: (tab: NavTab) => void;
  logs: LogEntry[];
  onClearLogs: () => void;
  onRefreshLogs?: () => void;
  isRefreshingLogs?: boolean;
  /** Strategy catalog for human names in the simple digest. */
  strategies?: LuaStrategy[];
  /** Switch the shell to expert mode (the log digest's "show full log"). */
  onExpertModeChange: (expert: boolean) => void;
}

/**
 * Redesign stage 5: the unified "Диагностика и Логи" tab.
 * Simple view: compact probe cards, the classifier card with its
 * target buttons, a one-line doctor row, and a digest of the last
 * events with a "copy diagnostics" button. Fits 1050x760 without
 * scrolling.
 * Expert view: the full diagnostics view (doctor banner, classifier
 * with the custom-domain form, detailed probe cards, custom ping)
 * and the full log terminal with filters, stacked exactly as before
 * the redesign.
 */
export const DiagnosticsLogsView: React.FC<DiagnosticsLogsViewProps> = React.memo(
  ({
    expertMode = false,
    diagnostics,
    onRefreshProbes,
    isRefreshingProbes,
    onSelectAndStartStrategy,
    onNavigateTab,
    logs,
    onClearLogs,
    onRefreshLogs,
    isRefreshingLogs,
    strategies,
    recovery,
    onDismissRecovery,
    onExpertModeChange,
  }) => {
    const { t } = useI18n();
    const id = recovery?.strategy_id;
    const notice = recovery && (
      <div role="status" className="flex items-start justify-between gap-3 rounded-panel border border-line bg-card p-4">
        <p className="text-[11px] leading-relaxed text-ink2">
          {id ? t.classifier.restoredNotice.replace('{strategy}', () => strategies?.find(s => s.id === id)?.name ?? id)
            : t.classifier.restoredNoticeCustom}
        </p>
        <button type="button" aria-label={t.theme.dismiss} onClick={onDismissRecovery}
          className="rounded-control p-1 text-ink4 hover:text-ink hover:bg-raise transition-colors cursor-pointer shrink-0">
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
    );
    if (!expertMode) {
      return (
        <div className="space-y-3 pb-3">
          {notice}
          <DiagnosticsView
            variant="simple"
            diagnostics={diagnostics}
            onRefreshProbes={onRefreshProbes}
            isRefreshingProbes={isRefreshingProbes}
            onSelectAndStartStrategy={onSelectAndStartStrategy}
            onNavigateTab={onNavigateTab}
          />
          <LogsView
            variant="simple"
            logs={logs}
            onClearLogs={onClearLogs}
            onRefreshLogs={onRefreshLogs}
            isRefreshing={isRefreshingLogs}
            onShowExpert={() => onExpertModeChange(true)}
            strategies={strategies}
          />
        </div>
      );
    }

    return (
      <div className="expert-page">
        <ExpertNav links={[["expert-diagnostics", t.diagnostics.cardTitle], ["expert-logs", t.logs.title]]}/>
        <section id="expert-diagnostics" tabIndex={-1}>
        {notice}
        <DiagnosticsView
          variant="full"
          diagnostics={diagnostics}
          onRefreshProbes={onRefreshProbes}
          isRefreshingProbes={isRefreshingProbes}
          onSelectAndStartStrategy={onSelectAndStartStrategy}
          onNavigateTab={onNavigateTab}
        />
        </section>
        <section id="expert-logs" tabIndex={-1}>
        <LogsView
          variant="full"
          logs={logs}
          onClearLogs={onClearLogs}
          onRefreshLogs={onRefreshLogs}
          isRefreshing={isRefreshingLogs}
        />
        </section>
      </div>
    );
  }
);
