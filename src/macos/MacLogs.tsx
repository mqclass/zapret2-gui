import { useEffect, useState } from "react";
import { useI18n } from "../i18n";
import { formatErrorMessage } from "../utils/error";
import { mac } from "./api";
import { macCopy } from "./copy";
import { ErrorMessage } from "./MacFeedback";

export function MacLogs() {
  const { language } = useI18n();
  const copy = macCopy[language];
  const [lines, setLines] = useState<string[]>([]);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const [refresh, setRefresh] = useState(0);

  useEffect(() => {
    let disposed = false;
    let timer: number;
    async function load() {
      try {
        const entries = await mac.logs();
        if (!disposed) {
          setLines(entries);
          setError("");
        }
      } catch (error) {
        if (!disposed) setError(formatErrorMessage(error));
      } finally {
        if (!disposed) {
          setLoading(false);
          timer = window.setTimeout(load, 4000);
        }
      }
    }
    void load();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
    };
  }, [refresh]);

  return (
    <section className="t-card space-y-4 p-5 sm:p-6">
      <div className="flex items-center justify-between gap-3">
        <h2 className="text-lg font-semibold">{copy.logs}</h2>
        <button type="button" className="t-btn t-btn-ghost" disabled={loading} onClick={() => {
          setLoading(true);
          setRefresh((request) => request + 1);
        }}>
          {copy.refresh}
        </button>
      </div>
      {error && <ErrorMessage>{error}</ErrorMessage>}
      {lines.length > 0 ? (
        <pre tabIndex={0} className="max-h-[65vh] select-text overflow-auto whitespace-pre-wrap break-words rounded-control border border-line bg-cardin p-3 text-xs leading-6 text-ink2">
          {lines.join("\n")}
        </pre>
      ) : !error && (
        <p role="status" className="text-sm text-ink3">{loading ? copy.working : copy.noLogs}</p>
      )}
    </section>
  );
}
