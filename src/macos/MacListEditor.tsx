import { useCallback, useEffect, useState } from "react";
import { useI18n } from "../i18n";
import { formatErrorMessage } from "../utils/error";
import { mac } from "./api";
import { macCopy } from "./copy";
import { Confirmation, ErrorMessage } from "./MacFeedback";

type Action = "save" | "update" | "reset";

export function MacListEditor() {
  const { language } = useI18n();
  const copy = macCopy[language];
  const [saved, setSaved] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState("");
  const [confirmed, setConfirmed] = useState<Action | null>(null);
  const [busy, setBusy] = useState(true);
  const [replace, setReplace] = useState<"update" | "reset" | null>(null);

  const load = useCallback(async () => {
    setBusy(true);
    setError("");
    try {
      const contents = await mac.getList();
      setSaved(contents);
      setDraft(contents);
    } catch (error) {
      setError(formatErrorMessage(error));
    } finally {
      setBusy(false);
    }
  }, []);

  useEffect(() => { void load(); }, [load]);

  async function changeList(action: Action) {
    setReplace(null);
    setError("");
    setConfirmed(null);
    setBusy(true);
    try {
      let contents: string;
      if (action === "save") {
        await mac.saveList(draft);
        contents = draft;
      } else {
        contents = await (action === "update" ? mac.updateList() : mac.resetList());
      }
      setSaved(contents);
      setDraft(contents);
      setConfirmed(action);
    } catch (error) {
      setError(formatErrorMessage(error));
    } finally {
      setBusy(false);
    }
  }

  const confirmations = { save: copy.listSaved, update: copy.listUpdated, reset: copy.listRestored };
  return (
    <section className="t-card space-y-4 p-5 sm:p-6">
      <label htmlFor="mac-domains" className="block text-lg font-semibold">{copy.listTitle}</label>
      <p id="mac-domains-hint" className="text-sm leading-relaxed text-ink3">{copy.listHint}</p>
      <textarea
        id="mac-domains"
        aria-describedby="mac-domains-hint"
        className="min-h-56 w-full resize-y select-text rounded-control border border-line bg-cardin p-3 font-mono text-sm leading-6 text-ink"
        autoCapitalize="none"
        spellCheck={false}
        value={draft}
        disabled={busy || saved === null}
        onChange={(event) => {
          setDraft(event.target.value);
          setConfirmed(null);
        }}
      />
      <div className="flex flex-wrap gap-2">
        <button type="button" className="t-btn t-btn-primary" disabled={busy || replace !== null || saved === null || draft === saved} onClick={() => void changeList("save")}>
          {copy.listSave}
        </button>
        <button type="button" className="t-btn t-btn-ghost" disabled={busy || replace !== null || saved === null} onClick={() => setReplace("update")}>
          {copy.listUpdate}
        </button>
        <button type="button" className="t-btn t-btn-ghost" disabled={busy || replace !== null || saved === null} onClick={() => setReplace("reset")}>
          {copy.listReset}
        </button>
      </div>
      {replace && (
        <Confirmation
          message={copy.listReplace}
          label={replace === "update" ? copy.listUpdate : copy.listReset}
          cancel={() => setReplace(null)}
          confirm={() => void changeList(replace)}
        />
      )}
      {busy && <p role="status" className="text-sm text-ink3">{copy.working}</p>}
      {error && <ErrorMessage retry={saved === null ? () => void load() : undefined}>{error}</ErrorMessage>}
      {confirmed && <p role="status" className="text-sm text-accent-soft">{confirmations[confirmed]}</p>}
    </section>
  );
}
