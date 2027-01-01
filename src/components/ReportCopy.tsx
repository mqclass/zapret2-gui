import { useLayoutEffect, useRef, useState } from 'react';
import { Check, Copy } from 'lucide-react';
import { useI18n } from '../i18n';

type ReportProps = { report: string; privacy: string };

export function ReportCopy(props: ReportProps) {
  // A late clipboard response belongs only to the text the user saw.
  return <ReportActions key={props.report} {...props}/>;
}

function ReportActions({ report, privacy }: ReportProps) {
  const { t } = useI18n();
  const [status, setStatus] = useState<'idle' | 'pending' | 'copied' | 'failed' | 'selected'>('idle');
  const details = useRef<HTMLDetailsElement>(null);
  const preview = useRef<HTMLPreElement>(null);
  const notice = useRef<HTMLParagraphElement>(null);

  useLayoutEffect(() => {
    // Opening the preview can push the recovery instructions below the dialog.
    if (status === 'failed' || status === 'selected') {
      notice.current?.scrollIntoView({ block: 'nearest' });
    }
  }, [status]);

  async function copy() {
    setStatus('pending');
    try {
      await navigator.clipboard.writeText(report);
      setStatus('copied');
    } catch {
      const node = preview.current;
      if (!node || !details.current) return;
      details.current.open = true;
      node.focus();
      try {
        const selection = window.getSelection();
        selection?.selectAllChildren(node);
        setStatus(selection?.toString() === report ? 'selected' : 'failed');
      } catch {
        setStatus('failed');
      }
    }
  }

  return <div className="mt-3 rounded-panel border border-raise bg-cardin/40 p-3 text-[11px]">
    <details ref={details}>
      <summary className="cursor-pointer font-semibold text-ink3">{t.classifier.detailsTitle}</summary>
      <pre ref={preview} tabIndex={0} aria-label={t.classifier.detailsTitle}
        className="mt-2 max-h-[clamp(5rem,100vh_-_30rem,14rem)] select-text overflow-y-auto whitespace-pre-wrap break-words font-mono leading-4 text-ink2">{report}</pre>
    </details>
    <div className="mt-2 flex flex-wrap items-center gap-2">
      <button type="button" disabled={status === 'pending'} onClick={copy}
        className="flex items-center gap-1.5 rounded-control border border-linestrong bg-raise px-3 py-1.5 font-semibold text-ink2 hover:bg-linestrong cursor-pointer disabled:opacity-50">
        {status === 'copied' ? <Check aria-hidden size={14}/> : <Copy aria-hidden size={14}/>}
        <span aria-live="polite">{status === 'copied' ? t.classifier.copiedResult : t.classifier.copyResult}</span>
      </button>
      <p className="min-w-[150px] flex-1 leading-relaxed text-ink3">{privacy}</p>
    </div>
    <p ref={notice} role="status" className="mt-2 scroll-mb-3 text-ink2 empty:hidden">
      {status === 'selected' ? t.classifier.copySelected : status === 'failed' ? t.classifier.copyFailed : null}
    </p>
  </div>;
}
