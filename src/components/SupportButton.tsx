import React from "react";
import { Check, Copy, Heart, X } from "lucide-react";
import { useI18n } from "../i18n";
import ton from "../../assets/support-ton.svg";
import tron from "../../assets/support-tron.svg";
import ethereum from "../../assets/support-ethereum.svg";
import litecoin from "../../assets/support-litecoin.svg";
import solana from "../../assets/support-solana.svg";

const qr = { ton, tron, ethereum, litecoin, solana };
const options = __SUPPORT_ADDRESSES__;
type Option = typeof options[number];
const optionId = ({ asset, network }: Option) => `${asset}-${network}`;

export function SupportButton({ className }: { className: string }) {
  const { t: { support } } = useI18n();
  const [open, setOpen] = React.useState(false);

  return <>
    <button type="button" className={className} aria-haspopup="dialog" onClick={() => setOpen(true)}>
      <Heart size={16} strokeWidth={1.75} className="shrink-0 text-sun2" aria-hidden />
      {support.title}
    </button>
    {open && <SupportDialog onClose={() => setOpen(false)} />}
  </>;
}

function SupportDialog({ onClose }: { onClose: () => void }) {
  const { t: { support } } = useI18n();
  const dialog = React.useRef<HTMLDialogElement>(null);
  const title = React.useId();
  const [selected, setSelected] = React.useState(options[0]);
  React.useLayoutEffect(() => {
    const panel = dialog.current!;
    panel.showModal();
    return () => panel.close();
  }, []);

  return (
    <dialog ref={dialog} aria-labelledby={title} onCancel={onClose} onKeyDown={event => event.stopPropagation()}
      className="modal-panel-enter m-auto max-h-[95vh] w-[min(488px,94vw)] overflow-y-auto rounded-card border border-linestrong bg-raise p-5 text-ink shadow-pop backdrop:bg-overlay">
      <div className="flex items-center gap-2.5">
        <Heart size={19} className="text-sun2" aria-hidden />
        <h2 id={title} className="text-base font-semibold">{support.title}</h2>
        <button type="button" aria-label={support.close} onClick={onClose} className="ml-auto rounded-control p-1.5 text-ink3 hover:bg-hovert hover:text-ink">
          <X size={17} aria-hidden />
        </button>
      </div>
      <p className="mt-2 text-[13px] leading-relaxed text-ink2">{support.description}</p>
      <div className="t-card-in mt-3 flex flex-col items-center gap-3 p-3">
        <fieldset className="w-full min-w-0">
          <legend className="mb-2 text-xs font-medium text-ink2">{support.network} · xRocket</legend>
          <div className="grid grid-cols-3 max-[455px]:grid-cols-2 gap-1.5">
            {options.map(option => (
              <label key={optionId(option)} className="cursor-pointer">
                <input className="peer sr-only" type="radio" name={title} checked={option === selected}
                  onChange={() => setSelected(option)} value={optionId(option)} />
                <span className="flex h-full flex-col justify-center rounded-control border border-line bg-app px-1 py-1.5 text-center text-xs text-ink2 hover:text-ink peer-checked:border-sun2/50 peer-checked:bg-sun2/10 peer-checked:text-sun2 peer-focus-visible:ring-2 peer-focus-visible:ring-sun2">
                  <strong className="font-semibold">{option.asset}</strong>
                  <span className="text-[11px]">{option.label}</span>
                </span>
              </label>
            ))}
          </div>
        </fieldset>
        <ReceiveAddress key={optionId(selected)} option={selected} />
      </div>
      <p className="mt-3 text-xs leading-relaxed text-ink2">{support.hint}</p>
    </dialog>
  );
}

// Remount on switch so a pending copy or QR load cannot update the new network.
function ReceiveAddress({ option }: { option: Option }) {
  const { t: { support } } = useI18n();
  const { address, asset, network, label, minimum } = option;
  const [status, setStatus] = React.useState<"idle" | "copied" | "manual">("idle");
  React.useEffect(() => {
    if (status !== "copied") return;
    const timer = window.setTimeout(() => setStatus("idle"), 2000);
    return () => window.clearTimeout(timer);
  }, [status]);

  async function copyAddress() {
    try {
      await navigator.clipboard.writeText(address);
      setStatus("copied");
    } catch {
      setStatus("manual");
    }
  }
  return <>
    <div className="flex w-full flex-wrap justify-between gap-1 text-xs text-ink2" aria-live="polite">
      <span>{asset} · {label}</span>
      <span>{support.minimum} <strong className="text-sun2">{minimum} {asset}</strong></span>
    </div>
    <img className="rounded-xl" src={qr[network]} alt={`QR · ${asset} · ${label}`} width={185} height={185} />
    <code dir="ltr" aria-live="polite"
      className="w-[24ch] max-w-full select-all break-all text-balance text-center font-mono text-[13px] leading-relaxed text-ink">
      {address}
    </code>
    <button type="button" className="t-btn t-btn-primary w-full" onClick={copyAddress}>
      {status === "copied" ? <Check size={15} aria-hidden /> : <Copy size={15} aria-hidden />}
      <span aria-live="polite">{status === "copied" ? support.copied : support.copy} · {asset} · {label}</span>
    </button>
    {status === "manual" && <p role="alert" className="text-xs text-ink2">{support.manual}</p>}
  </>;
}
