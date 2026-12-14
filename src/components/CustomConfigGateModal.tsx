import React from "react";
import { Settings2, X } from "lucide-react";
import { useI18n } from "../i18n";

interface CustomConfigGateModalProps {
  isOpen: boolean;
  onClose: () => void;
  /** Switch the shell to expert mode (the host owns the state). */
  onGoExpert: () => void;
}

/**
 * Simple-view gate for the «Свой конфиг» goal: the custom-profile
 * modal is fully expert (engine picker, raw launch args), so the
 * simple wizard shows this short interstitial instead — plain words
 * and an explicit way into the expert view. The expert view opens
 * CustomProfileModal directly, as before.
 */
export const CustomConfigGateModal: React.FC<CustomConfigGateModalProps> = ({
  isOpen,
  onClose,
  onGoExpert,
}) => {
  const { t } = useI18n();
  const dialog = React.useRef<HTMLDialogElement>(null);
  const titleId = React.useId();
  React.useLayoutEffect(() => {
    const panel = dialog.current;
    if (!isOpen || !panel) return;
    panel.showModal();
    return () => panel.close();
  }, [isOpen]);

  // Let the browser restore focus to the launcher before React removes the dialog.
  const dismiss = () => {
    dialog.current?.close();
    onClose();
  };

  if (!isOpen) return null;

  return (
    <dialog ref={dialog} aria-labelledby={titleId} onCancel={dismiss} onKeyDown={event => event.stopPropagation()}
      className="m-auto w-full max-w-md rounded-card border border-linestrong bg-raise p-6 text-ink shadow-pop backdrop:bg-overlay modal-panel-enter">
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="flex h-5 w-5 shrink-0 items-center justify-center text-sun2">
              <Settings2 className="h-5 w-5" />
            </div>
            <h2 id={titleId} className="text-base font-semibold text-ink">{t.strategies.customGateTitle}</h2>
          </div>
          <button
            type="button"
            onClick={dismiss}
            className="rounded-control p-1.5 text-ink4 hover:bg-hovert hover:text-ink2 cursor-pointer"
            aria-label={t.strategies.customGateCancel}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <p className="mt-4 text-sm leading-relaxed text-ink3">
          {t.strategies.customGateText}
        </p>

        <div className="mt-5 flex justify-end gap-2">
          <button type="button" onClick={dismiss} className="t-btn t-btn-ghost">
            {t.strategies.customGateCancel}
          </button>
          <button type="button" onClick={onGoExpert} className="t-btn t-btn-primary">
            {t.strategies.customGateGoExpert}
          </button>
        </div>
    </dialog>
  );
};
