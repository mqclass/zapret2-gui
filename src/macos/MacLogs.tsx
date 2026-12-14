import { useCallback, useRef, useState } from "react";
import { useI18n } from "../i18n";
import { formatErrorMessage } from "../utils/error";
import { mac } from "./api";
import { macCopy } from "./copy";
import { ErrorMessage } from "./MacFeedback";
import { useVisiblePoll } from "./useVisiblePoll";

export function MacLogs() {
  const { language } = useI18n();
  const copy = macCopy[language];
  const [text, setText] = useState("");
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const pending = useRef(false);
  const load = useCallback(async () => {
    if (pending.current) return;
    pending.current = true;
    try {
      const next = (await mac.logs()).join("\n");
      setText(previous => previous === next ? previous : next);
      setError("");
    } catch (error) {
      setError(formatErrorMessage(error));
    } finally {
      pending.current = false;
      setLoading(false);
    }
  }, []);
  useVisiblePoll(load, 4000);

  return (
    <section className="t-card space-y-4 p-5 sm:p-6">
      <div className="flex items-center justify-between gap-3">
        <h2 className="text-lg font-semibold">{copy.logs}</h2>
        <button type="button" className="t-btn t-btn-ghost" disabled={loading} onClick={() => {
          setLoading(true);
          void load();
        }}>
          {copy.refresh}
        </button>
      </div>
      {error && <ErrorMessage>{error}</ErrorMessage>}
      {text ? (
        <pre tabIndex={0} className="max-h-[65vh] select-text overflow-auto whitespace-pre-wrap break-words rounded-control border border-line bg-cardin p-3 text-xs leading-6 text-ink2">
          {text}
        </pre>
      ) : !error && (
        <p role="status" className="text-sm text-ink3">{loading ? copy.working : copy.noLogs}</p>
      )}
    </section>
  );
}
