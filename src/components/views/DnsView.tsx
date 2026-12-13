import React from "react";
import { useI18n } from '../../i18n';
import { ExpertNav } from '../ExpertNav';
import { LogEntry } from "../../types";
import { DnsSpeedView } from "./DnsSpeedView";
import { TelegramView } from "./TelegramView";

interface DnsViewProps {
  /** Shell view mode (redesign): false = Простой вид, true = Эксперт. */
  expertMode?: boolean;
  logs: LogEntry[];
  /** Switch the shell to expert mode (simple cards' "more" actions). */
  onExpertModeChange: (expert: boolean) => void;
}

/**
 * Redesign stage 4: the unified "Ускорение и DNS" tab.
 * Simple view: a two-column grid of compact cards — DNS providers
 * (full width), smart hosts + YouTube throttle, speedtest + the
 * Telegram bridge card. Fits 1050x760 without scrolling.
 * Expert view: the full DNS/speed view and the full Telegram view,
 * stacked exactly as before the redesign.
 */
export const DnsView: React.FC<DnsViewProps> = React.memo(
  ({ expertMode = false, logs, onExpertModeChange }) => {
    const { t } = useI18n();
    if (!expertMode) {
      return (
        <div className="grid grid-cols-1 lg:grid-cols-2 gap-3 pb-3">
          <DnsSpeedView
            variant="simple"
            onShowExpert={() => onExpertModeChange(true)}
          />
          <TelegramView
            variant="simple"
            logs={logs}
            onShowExpert={() => onExpertModeChange(true)}
          />
        </div>
      );
    }

    return (
      <div className="expert-page">
        <ExpertNav links={[["expert-dns", "DNS"], ["expert-youtube", "YouTube"], ["expert-speed", t.speedtest.title], ["expert-telegram", "Telegram"]]}/>
        <section id="expert-dns" tabIndex={-1}><DnsSpeedView variant="full" /></section>
        <section id="expert-telegram" tabIndex={-1}><TelegramView variant="full" logs={logs} /></section>
      </div>
    );
  }
);
