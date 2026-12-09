import type { ReactNode } from "react";
import { useI18n } from "../i18n";
import { macCopy } from "./copy";

export function ErrorMessage({ children, retry }: { children: ReactNode; retry?: () => void }) {
  const { language } = useI18n();
  return (
    <div role="alert" className="flex flex-wrap items-center gap-2.5 rounded-control border border-danger-line bg-danger-wash px-3 py-2 text-sm text-ink">
      <span className="select-text break-words">{children}</span>
      {retry && <button type="button" className="t-btn t-btn-ghost" onClick={retry}>{macCopy[language].retry}</button>}
    </div>
  );
}

interface ConfirmationProps {
  message: string;
  label: string;
  cancel: () => void;
  confirm: () => void;
}

export function Confirmation({ message, label, cancel, confirm }: ConfirmationProps) {
  const { language } = useI18n();
  return (
    <div className="space-y-2.5 rounded-control border border-danger-line bg-danger-wash p-3">
      <p className="text-sm leading-relaxed text-ink2" role="status">{message}</p>
      <div className="flex flex-wrap gap-2">
        <button type="button" className="t-btn t-btn-ghost" onClick={cancel}>{macCopy[language].cancel}</button>
        <button type="button" className="t-btn t-btn-danger" onClick={confirm}>{label}</button>
      </div>
    </div>
  );
}
