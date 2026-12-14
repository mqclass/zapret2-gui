import { useCallback, useEffect, useRef, useState } from "react";
import { Globe2, LayoutDashboard, Terminal } from "lucide-react";
import { HeroOrb } from "../components/HeroOrb";
import { ZapretLogo } from "../components/ZapretLogo";
import { SupportButton } from "../components/SupportButton";
import { I18nProvider, useI18n } from "../i18n";
import type { Language } from "../i18n/types";
import { formatErrorMessage } from "../utils/error";
import { mac, type MacStatus, type MacStrategy } from "./api";
import { macCopy } from "./copy";
import { Confirmation, ErrorMessage } from "./MacFeedback";
import { MacListEditor } from "./MacListEditor";
import { MacLogs } from "./MacLogs";
import { useVisiblePoll } from "./useVisiblePoll";

type View = "overview" | "lists" | "logs";
type Action = "engine" | "install" | "uninstall" | "autostart";

const tabs = [
  { id: "overview", icon: LayoutDashboard },
  { id: "lists", icon: Globe2 },
  { id: "logs", icon: Terminal },
] as const;

function MacAppContent() {
  const { language, setLanguage } = useI18n();
  const copy = macCopy[language];
  const [view, setView] = useState<View>("overview");
  const [listsOpened, setListsOpened] = useState(false);
  const [status, setStatus] = useState<MacStatus | null>(null);
  const [statusError, setStatusError] = useState("");
  const [strategies, setStrategies] = useState<MacStrategy[]>([]);
  const [strategyError, setStrategyError] = useState("");
  const [selectedId, setSelectedId] = useState("");
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [autostartError, setAutostartError] = useState("");
  const [busy, setBusy] = useState<Action | null>(null);
  const [actionError, setActionError] = useState("");
  const [installer, setInstaller] = useState<"install" | "uninstall" | null>(null);
  const [confirmRemoval, setConfirmRemoval] = useState(false);
  const statusRequest = useRef(0);

  const refreshStatus = useCallback(async () => {
    const request = ++statusRequest.current;
    try {
      const next = await mac.status();
      if (request === statusRequest.current) {
        setStatus(prev => prev && prev.helperInstalled === next.helperInstalled &&
          prev.running === next.running && prev.strategy === next.strategy &&
          prev.version === next.version && prev.error === next.error ? prev : next);
        setStatusError("");
      }
    } catch (error) {
      if (request === statusRequest.current) setStatusError(formatErrorMessage(error));
    }
  }, []);

  const loadStrategies = useCallback(async () => {
    try {
      setStrategies(await mac.strategies());
      setStrategyError("");
    } catch (error) {
      setStrategyError(formatErrorMessage(error));
    }
  }, []);

  const loadAutostart = useCallback(async () => {
    try {
      setAutostart(await mac.getAutostart());
      setAutostartError("");
    } catch (error) {
      setAutostartError(formatErrorMessage(error));
    }
  }, []);

  useVisiblePoll(refreshStatus, 2000, true);

  useEffect(() => {
    void loadStrategies();
    void loadAutostart();
  }, [loadStrategies, loadAutostart]);

  const helperInstalled = status?.helperInstalled ?? false;
  const helperOnline = helperInstalled && status?.version != null;
  const running = status?.running ?? false;
  const active = strategies.find((strategy) => strategy.id === status?.strategy);
  const selected = strategies.find((strategy) => strategy.id === selectedId) ?? active ?? strategies[0];
  const canControl = helperOnline && !statusError && busy === null;
  const installerPending = installer === "install" ? !helperOnline : installer === "uninstall" && helperInstalled;

  useEffect(() => {
    if (installer && !installerPending) setInstaller(null);
    if (!helperInstalled) setConfirmRemoval(false);
  }, [helperInstalled, installer, installerPending]);

  async function run(action: Action, operation: () => Promise<void>) {
    setBusy(action);
    setActionError("");
    try {
      await operation();
    } catch (error) {
      setActionError(formatErrorMessage(error));
    } finally {
      await refreshStatus();
      setBusy(null);
    }
  }

  function openInstaller(action: "install" | "uninstall") {
    setConfirmRemoval(false);
    void run(action, async () => {
      await (action === "install" ? mac.installHelper() : mac.uninstallHelper());
      setInstaller(action);
    });
  }

  return (
    <div className="app-bg h-screen overflow-y-auto" data-engine={running ? "on" : "off"} lang={language}>
      <header className="border-b border-line bg-sidebar/80">
        <div className="mx-auto flex max-w-5xl flex-wrap items-center justify-between gap-x-6 gap-y-3 px-6 py-4">
          <div className="flex items-center gap-2.5">
            <ZapretLogo className="h-8 w-8" />
            <h1 className="text-lg font-bold text-ink">zapret2</h1>
          </div>
          <nav aria-label="zapret2" className="order-last flex w-full flex-wrap gap-1 sm:order-none sm:w-auto">
            {tabs.map(({ id, icon: Icon }) => (
              <button
                key={id}
                type="button"
                aria-current={view === id ? "page" : undefined}
                className={`t-btn ${view === id ? "t-btn-accent-soft" : "t-btn-ghost"}`}
                onClick={() => {
                  if (id === "lists") setListsOpened(true);
                  setView(id);
                }}
              >
                <Icon size={16} aria-hidden="true" />
                {copy[id]}
              </button>
            ))}
          </nav>
          <select
            value={language}
            aria-label={copy.language}
            className="rounded-control border border-line bg-card px-2.5 py-1.5 text-sm text-ink"
            onChange={(event) => setLanguage(event.target.value as Language)}
          >
            <option value="ru">Русский</option>
            <option value="en">English</option>
            <option value="uk">Українська</option>
          </select>
        </div>
      </header>

      <main className="mx-auto max-w-5xl space-y-5 px-6 py-6">
        {statusError && <ErrorMessage retry={() => void refreshStatus()}>{statusError}</ErrorMessage>}
        {view === "overview" && (
          <>
            {actionError && <ErrorMessage>{actionError}</ErrorMessage>}
            {status?.error && status.error !== actionError && <ErrorMessage>{status.error}</ErrorMessage>}
            <div className="grid items-start gap-5 md:grid-cols-[minmax(0,1.35fr)_minmax(0,1fr)]">
              <section className="t-card space-y-5 p-5 sm:p-6" aria-labelledby="mac-engine-title">
                <div className="flex flex-wrap items-baseline justify-between gap-2">
                  <h2 id="mac-engine-title" className="text-lg font-semibold">tpws</h2>
                  <p role="status" className={`text-sm font-medium ${running ? "text-accent-soft" : "text-ink3"}`}>
                    {helperInstalled && !helperOnline ? copy.offline : status ? (running ? copy.running : copy.stopped) : statusError ? "—" : copy.checking}
                  </p>
                </div>
                <p className="text-sm leading-relaxed text-ink3">{copy.scope}</p>
                <HeroOrb
                  compact
                  state={busy === "engine" ? "connecting" : running ? "connected" : "idle"}
                  disabled={!canControl || (!running && !selected)}
                  label={busy === "engine" ? copy.working : running ? copy.stop : copy.start}
                  onToggle={() => {
                    if (running) void run("engine", mac.stop);
                    else if (selected) void run("engine", () => mac.start(selected.id));
                  }}
                />
                {strategyError && <ErrorMessage retry={() => void loadStrategies()}>{strategyError}</ErrorMessage>}
                {selected && (
                  <div className="space-y-2.5">
                    <label className="block text-sm font-semibold" htmlFor="mac-strategy">{copy.strategy}</label>
                    <select
                      id="mac-strategy"
                      className="w-full rounded-control border border-line bg-cardin px-3 py-2 text-sm"
                      aria-describedby="mac-strategy-description"
                      value={selected.id}
                      disabled={busy !== null}
                      onChange={(event) => setSelectedId(event.target.value)}
                    >
                      {strategies.map((strategy) => <option key={strategy.id} value={strategy.id}>{strategy.name}</option>)}
                    </select>
                    <p id="mac-strategy-description" className="text-sm leading-relaxed text-ink3">{selected.description}</p>
                    {running && (
                      <div className="flex flex-wrap items-center justify-between gap-3">
                        {status?.strategy && <p className="text-sm text-ink3">{copy.activeStrategy} · {active?.name ?? status.strategy}</p>}
                        <button type="button" className="t-btn t-btn-accent-soft" disabled={!canControl} onClick={() => void run("engine", () => mac.start(selected.id))}>
                          {copy.switchStrategy}
                        </button>
                      </div>
                    )}
                  </div>
                )}
              </section>

              <div className="space-y-5">
                <section className="t-card space-y-3 p-5" aria-labelledby="mac-helper-title">
                  <h2 id="mac-helper-title" className="text-base font-semibold">{copy.service}</h2>
                  {helperInstalled ? (
                    <>
                      <p className="text-sm text-ink3">{copy.installed}{status?.version && ` · ${status.version}`}</p>
                      {confirmRemoval ? (
                        <Confirmation
                          message={copy.uninstallConfirm}
                          label={copy.uninstall}
                          cancel={() => setConfirmRemoval(false)}
                          confirm={() => openInstaller("uninstall")}
                        />
                      ) : (
                        <button type="button" className="t-btn t-btn-ghost" disabled={busy !== null} onClick={() => setConfirmRemoval(true)}>
                          {copy.uninstall}
                        </button>
                      )}
                    </>
                  ) : (
                    <>
                      <p className="text-sm leading-relaxed text-ink3">{copy.installHint}</p>
                      <button type="button" className="t-btn t-btn-primary" disabled={busy !== null || !status} onClick={() => openInstaller("install")}>
                        {copy.install}
                      </button>
                    </>
                  )}
                  {installerPending && (
                    <p role="status" className="text-sm text-accent-soft">{installer === "install" ? copy.installOpened : copy.uninstallOpened}</p>
                  )}
                </section>

                <section className="t-card space-y-2 p-5">
                  <label className="flex cursor-pointer items-center justify-between gap-4">
                    <span className="text-sm font-semibold">{copy.autoStart}</span>
                    <input
                      type="checkbox"
                      className="h-4 w-4 accent-accent"
                      checked={autostart ?? false}
                      disabled={autostart === null || busy !== null}
                      aria-describedby="mac-autostart-hint"
                      onChange={(event) => {
                        const enabled = event.target.checked;
                        void run("autostart", async () => {
                          await mac.setAutostart(enabled);
                          await loadAutostart();
                        });
                      }}
                    />
                  </label>
                  <p id="mac-autostart-hint" className="text-sm leading-relaxed text-ink3">{copy.autoStartHint}</p>
                  {autostartError && <ErrorMessage retry={() => void loadAutostart()}>{autostartError}</ErrorMessage>}
                </section>

                <aside className="t-card space-y-2 p-5">
                  <h2 className="text-sm font-semibold">{copy.unavailable}</h2>
                  <p className="text-sm leading-relaxed text-ink3">{copy.unsupported}</p>
                </aside>
                <SupportButton className="t-btn t-btn-ghost" />
              </div>
            </div>
          </>
        )}

        {/* Delay reading the list until first use, then preserve unsaved edits. */}
        {listsOpened && <div hidden={view !== "lists"}>
          <MacListEditor />
        </div>}
        {view === "logs" && (
          helperOnline ? <MacLogs /> : (
            <section className="t-card space-y-3 p-5 sm:p-6">
              <h2 className="text-lg font-semibold">{copy.logs}</h2>
              <p className="text-sm text-ink3">{helperInstalled ? copy.offline : copy.installHint}</p>
            </section>
          )
        )}
      </main>
    </div>
  );
}

export default function MacApp() {
  return <I18nProvider><MacAppContent /></I18nProvider>;
}
