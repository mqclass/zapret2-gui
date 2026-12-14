import React from "react";
import { Check, Copy, Heart, X } from "lucide-react";
import { useI18n } from "../i18n";
import tonQr from "../../assets/support-ton.svg";
import tronQr from "../../assets/support-tron.svg";

const networks = [
  { id: "TON", label: "TON", qr: tonQr },
  { id: "TRON", label: "TRON (TRC-20)", qr: tronQr },
] as const;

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
  const [network, setNetwork] = React.useState<typeof networks[number]>(networks[0]);
  React.useLayoutEffect(() => {
    const panel = dialog.current!;
    panel.showModal();
    return () => panel.close();
  }, []);

  return (
    <dialog ref={dialog} aria-labelledby={title} onCancel={onClose} onKeyDown={event => event.stopPropagation()}
      className="modal-panel-enter m-auto max-h-[92vh] w-[min(440px,94vw)] overflow-y-auto rounded-card border border-linestrong bg-raise p-6 text-ink shadow-pop backdrop:bg-overlay">
      <div className="flex items-center gap-2.5">
        <Heart size={19} className="text-sun2" aria-hidden />
        <h2 id={title} className="text-base font-semibold">{support.title}</h2>
        <button type="button" aria-label={support.close} onClick={onClose} className="ml-auto rounded-control p-1.5 text-ink3 hover:bg-hovert hover:text-ink">
          <X size={17} aria-hidden />
        </button>
      </div>
      <p className="mt-2 text-[13px] leading-relaxed text-ink2">{support.description}</p>
      <div className="t-card-in mt-4 flex flex-col items-center gap-3 p-4">
        <fieldset className="w-full min-w-0">
          <legend className="mb-2 text-xs font-medium text-ink2">{support.network}</legend>
          <div className="grid grid-cols-2 gap-1 rounded-control border border-line bg-app p-1">
            {networks.map(option => (
              <label key={option.id} className="cursor-pointer">
                <input className="peer sr-only" type="radio" name={title} checked={option === network}
                  onChange={() => setNetwork(option)} value={option.id} />
                <span className="block rounded-control py-2 text-center text-xs font-medium text-ink3 hover:text-ink peer-checked:bg-sun2/10 peer-checked:text-sun2 peer-focus-visible:ring-2 peer-focus-visible:ring-sun2">
                  {option.label}
                </span>
              </label>
            ))}
          </div>
        </fieldset>
        <ReceiveAddress key={network.id} network={network} />
      </div>
      <p className="mt-4 text-xs leading-relaxed text-ink2">{support.hint.replace("{network}", network.label)}</p>
    </dialog>
  );
}

// Remount on switch so a pending copy or QR load cannot update the new network.
function ReceiveAddress({ network }: { network: typeof networks[number] }) {
  const { t: { support } } = useI18n();
  const address = __SUPPORT_ADDRESSES__[network.id];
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
    <img className="rounded-xl" src={network.qr} alt={`USDT · ${network.label}`} width={185} height={185} />
    <code dir="ltr" aria-live="polite"
      className={`max-w-full select-all break-all text-center font-mono text-[13px] leading-relaxed text-ink ${network.id === "TON" ? "w-[24ch]" : "w-[17ch]"}`}>
      {address}
    </code>
    <button type="button" className="t-btn t-btn-primary w-full" onClick={copyAddress}>
      {status === "copied" ? <Check size={15} aria-hidden /> : <Copy size={15} aria-hidden />}
      <span aria-live="polite">{status === "copied" ? support.copied : support.copy} · {network.id}</span>
    </button>
    {status === "manual" && <p role="alert" className="text-xs text-ink2">{support.manual}</p>}
  </>;
}
