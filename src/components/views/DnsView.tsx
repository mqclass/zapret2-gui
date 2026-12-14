import React from "react";
import { useI18n } from '../../i18n';
import { ExpertNav } from '../ExpertNav';
import { DnsSpeedView } from "./DnsSpeedView";

interface DnsViewProps {
  /** Shell view mode (redesign): false = Простой вид, true = Эксперт. */
  expertMode?: boolean;
  /** Switch the shell to expert mode (simple cards' "more" actions). */
  onExpertModeChange: (expert: boolean) => void;
}

export const DnsView: React.FC<DnsViewProps> = React.memo(
  ({ expertMode = false, onExpertModeChange }) => {
    const { t } = useI18n();
    if (!expertMode) {
      return (
        <div className="grid grid-cols-1 lg:grid-cols-2 gap-3 pb-3">
          <DnsSpeedView
            variant="simple"
            onShowExpert={() => onExpertModeChange(true)}
          />
        </div>
      );
    }

    return (
      <div className="expert-page">
        <ExpertNav links={[["expert-dns", "DNS"], ["expert-resolver", t.resolver.title], ["expert-youtube", "YouTube"], ["expert-speed", t.speedtest.title]]}/>
        <section id="expert-dns" tabIndex={-1}><DnsSpeedView variant="full" /></section>
      </div>
    );
  }
);
