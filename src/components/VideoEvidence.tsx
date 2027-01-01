import { useI18n } from '../i18n';
import type { SpeedtestResult } from '../types';

/** The backend sends only a validated hostname. No playback tokens in the UI. */
export function VideoEvidence({ sample }: { sample: SpeedtestResult }) {
  const { t } = useI18n();
  const details = [sample.host, sample.http_status && `HTTP ${sample.http_status}`,
    sample.bytes_downloaded && `${Math.ceil(sample.bytes_downloaded / 1024)} KiB`,
    sample.duration_ms && `${sample.duration_ms} ${t.diagnostics.ms}`].filter(Boolean);
  const first = sample.first_failure;
  return <div className="w-full break-words text-[11px] leading-relaxed select-text">
    <p className={sample.status === 'received' ? 'text-emerald-400' : 'text-amber-300'}>
      {sample.host ? 'Googlevideo' : 'YouTube'} · {t.speedtest.videoStatus[sample.status]}
    </p>
    {first && <p className="text-ink3">{t.speedtest.firstAttempt} {t.speedtest.videoStatus[first]}{sample.first_attempt_ms ? ` (${sample.first_attempt_ms} ${t.diagnostics.ms})` : ''}</p>}
    {details.length > 0 && <p className="font-mono text-[10px] text-ink3">{details.join(' · ')}</p>}
  </div>;
}
