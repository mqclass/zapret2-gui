import React, { useState } from "react";
import { LuaStrategy, SupervisorState } from "../types";
import {
  Sliders,
  FileCode,
  Check,
  Sparkles,
  HelpCircle,
  Plus,
  Pencil,
  Trash2,
  Play,
  Square,
  Zap,
  Loader2,
  Layers,
  Cpu,
  Wrench,
  Search,
  LayoutGrid,
  List,
  X,
} from "lucide-react";
import { useI18n } from "../i18n";
import { handleSpotlightMove } from "./SpotlightCard";
import { CustomProfileModal } from "./CustomProfileModal";
import { CustomConfigGateModal } from "./CustomConfigGateModal";
import { ConfigGuideModal } from "./ConfigGuideModal";
import { GoalPicker } from "./GoalPicker";

interface StrategySelectorProps {
  strategies: LuaStrategy[];
  selectedStrategyId: string;
  activeStrategyId: string | null;
  supervisorState: SupervisorState;
  onSelectStrategy: (id: string) => void;
  onStartStrategy: (id: string) => void;
  onStopStrategy: () => void;
  onSaveCustomProfile: (strategy: LuaStrategy) => Promise<void>;
  onDeleteCustomProfile: (id: string) => Promise<void>;
  disabled?: boolean;
  /** Simple variant only: jump to the full list (expert mode). */
  onShowAllStrategies?: () => void;
  /** Simple variant only: switch the shell to expert mode (the
      «Свой конфиг» gate's "go to Expert" button). */
  onShowExpert?: () => void;
  /**
   * Redesign stage 3: "full" is the old card grid with category tabs
   * and technical details; "simple" is a compact grouped list in
   * plain words — name + active mark. (The full description used to
   * sit in the simple row too, but in the two-column grid it
   * truncated to useless stubs — it lives in the expert cards and
   * in the row's hover tooltip instead.)
   */
  variant?: "full" | "simple";
}

type TabType = "all" | "flowseal" | "zapret2" | "custom";

const viewKey = 'zapret2.expert.presetView';

export const StrategySelector: React.FC<StrategySelectorProps> = React.memo(
  ({
    strategies,
    selectedStrategyId,
    activeStrategyId,
    supervisorState,
    onSelectStrategy,
    onStartStrategy,
    onStopStrategy,
    onSaveCustomProfile,
    onDeleteCustomProfile,
    disabled = false,
    variant = "full",
    onShowAllStrategies,
    onShowExpert,
  }) => {
    const { t } = useI18n();
    const isSimple = variant === "simple";

    const [activeTab, setActiveTab] = useState<TabType>("flowseal");
    const [rows, setRows] = useState(() => {
      try { return localStorage.getItem(viewKey) === 'rows'; } catch { return false; }
    });
    const [query, setQuery] = useState("");
    const search = query.trim().toLowerCase();
    const matches = React.useMemo(() => {
      if (!search) return strategies;
      const words = search.split(/\s+/);
      return strategies.filter(s => {
        const text = [s.name, s.id, s.description, s.filename, s.engine].join(" ").toLowerCase();
        return words.every(word => text.includes(word));
      });
    }, [strategies, search]);
    const [isGuideOpen, setIsGuideOpen] = useState(false);
    const [isCustomModalOpen, setIsCustomModalOpen] = useState(false);
    const [isCustomGateOpen, setIsCustomGateOpen] = useState(false);
    const [editingStrategy, setEditingStrategy] = useState<LuaStrategy | null>(null);

    const getFriendlyDescription = (strat: LuaStrategy) => {
      if (strat.id === "antidpi" || strat.filename.includes("antidpi")) {
        return t.strategies.friendlyAntidpi;
      }
      if (strat.id === "auto" || strat.filename.includes("auto")) {
        return t.strategies.friendlyAuto;
      }
      return strat.description || t.strategies.friendlyCustom;
    };

    const filteredStrategies = matches.filter((strat) => {
      if (search) return true;
      if (activeTab === "all") return true;
      if (activeTab === "flowseal") return strat.category === "flowseal" || strat.engine === "winws";
      if (activeTab === "zapret2") return strat.category === "zapret2" && strat.engine === "winws2";
      if (activeTab === "custom") return strat.category === "custom";
      return true;
    });

    // Creating a custom profile is an expert action: in the simple
    // view both entry points (the wizard's «Свой конфиг» goal and the
    // header's "add" button) show the gate instead of the expert modal.
    const handleCreateCustom = () => {
      if (isSimple) {
        setIsCustomGateOpen(true);
        return;
      }
      setEditingStrategy(null);
      setIsCustomModalOpen(true);
    };

    const handleEditCustom = (strat: LuaStrategy, e: React.MouseEvent) => {
      e.stopPropagation();
      setEditingStrategy(strat);
      setIsCustomModalOpen(true);
    };

    const handleDeleteCustom = async (id: string, e: React.MouseEvent) => {
      e.stopPropagation();
      if (window.confirm(t.strategies.deleteCustomConfirm)) {
        await onDeleteCustomProfile(id);
      }
    };

    // Simple variant: compact grouped rows, one line per strategy.
    // Families in display order: Flowseal, zapret2, kinlay0 set, custom.
    // Imported kinlay0 strategies carry "kinlay0-" ids and live in the
    // zapret2 category on the backend — they get their own group here.
    const simpleGroups: { label: string; items: LuaStrategy[] }[] = [
      {
        label: t.presetsTab.familyFlowseal,
        items: matches.filter((s) => s.category === "flowseal"),
      },
      {
        label: t.presetsTab.familyZapret2,
        items: matches.filter(
          (s) => s.category === "zapret2" && !s.id.startsWith("kinlay0-")
        ),
      },
      {
        label: t.presetsTab.familyKinlay0,
        items: matches.filter((s) => s.id.startsWith("kinlay0-")),
      },
      {
        label: t.strategies.tabCustom,
        items: matches.filter((s) => s.category === "custom"),
      },
    ].filter((g) => g.items.length > 0);

    // The simple view must fit 1050x760 without scrolling, so each
    // family shows at most three rows here — a hard cap, in every
    // state. The active and the selected strategy always stay
    // visible: when they sit past the cap they take the last slots.
    // (A filter that merely *adds* them past the cap would let a
    // diverged active/selected pair grow a family to five rows and
    // push the tab over the viewport.) The hidden remainder is one
    // click away in expert mode.
    const SIMPLE_PER_FAMILY = 3;
    const visibleSimpleGroups = isSimple && !search
      ? simpleGroups.map((g) => {
          const pinned = g.items.filter(s => s.id === activeStrategyId || s.id === selectedStrategyId);
          const rest = g.items.filter(s => !pinned.includes(s)).slice(0, SIMPLE_PER_FAMILY - pinned.length);
          const shown = g.items.filter(s => pinned.includes(s) || rest.includes(s));
          return { ...g, items: shown };
        })
      : simpleGroups;
    const emptyMessage = search ? t.palette.noResults : t.strategies.noStrategiesInTab;
    const hiddenSimpleCount = isSimple
      ? simpleGroups.reduce((n, g) => n + g.items.length, 0) -
        visibleSimpleGroups.reduce((n, g) => n + g.items.length, 0)
      : 0;

    const renderRow = (strat: LuaStrategy) => {
      const isSelected = selectedStrategyId === strat.id;
      const isActive = supervisorState === "running" && activeStrategyId === strat.id;
      const isTransitioning =
        supervisorState === "starting" || supervisorState === "stopping";
      const isStartingThis =
        supervisorState === "starting" && selectedStrategyId === strat.id;
      const isStoppingThis =
        supervisorState === "stopping" && activeStrategyId === strat.id;
      const isBypassRunning = supervisorState === "running";
      const isCustom = strat.category === "custom";
      return (
        <div
          key={strat.id}
          onClick={() => { if (!disabled) onSelectStrategy(strat.id); }}
          onDoubleClick={(e) => {
            if (disabled || isTransitioning || (e.target as Element).closest('button:not([aria-pressed])')) return;
            if (isActive) {
              onStopStrategy();
            } else {
              onStartStrategy(strat.id);
            }
          }}
          onMouseMove={handleSpotlightMove}
          className={`spotlight-card flex items-center gap-2.5 rounded-panel border px-3 py-1 cursor-pointer transition-all ${
            isActive
              ? "active-strat-card border-emerald-500/60 bg-okwash shadow-sm"
              : isSelected
              ? "border-accent-line bg-accent-wash shadow-sm"
              : "border-line bg-cardin hover:border-linestrong hover:bg-hovert"
          } ${isTransitioning ? "opacity-75" : ""}`}
        >
          <span
            className={`h-2 w-2 shrink-0 rounded-full ${
              isActive
                ? "active-strat-dot bg-emerald-400 animate-pulse"
                : isSelected
                ? "bg-accent"
                : "bg-ink5"
            }`}
          />
          {/* One line: name (+ active badge) only. The description
              used to follow after an em dash, but in the two-column
              grid it truncated to useless stubs ("Альтернативная ст…",
              "Д…"). Names already carry the meaning (family headers +
              descriptive names); the full text is in the expert cards
              and in the hover tooltip below. */}
          <button type="button" disabled={disabled} aria-pressed={isSelected}
            className="min-w-0 flex-1 cursor-pointer truncate text-left"
            title={`${strat.name} — ${getFriendlyDescription(strat)}`}
          >
            <span className="text-xs font-semibold text-ink">{strat.name}</span>
            {!isSimple && <span className="block truncate text-[11px] text-ink3">{getFriendlyDescription(strat)}</span>}
          </button>
          {!isSimple && <span className="font-mono text-[10px] text-ink4">{strat.engine}</span>}
          {/* The active badge lives OUTSIDE the truncating name box:
              inside it, a very long custom-config name pushed the
              badge past the edge and clipped it. */}
          {isActive && (
            <span className="active-strat-pill shrink-0 whitespace-nowrap rounded-chip bg-emerald-500/20 border border-emerald-500/50 px-1.5 py-0.5 text-[9px] font-bold text-emerald-300">
              {t.strategies.cardActive}
            </span>
          )}
          {/* Same recommended mark as the expert cards (flowseal-alt):
              the one orienting badge in the simple list. Hidden while
              the strategy is active — the active badge says it all. */}
          {!isActive && strat.id === "flowseal-alt" && (
            <span className="shrink-0 whitespace-nowrap rounded-chip bg-accent-wash border border-accent-line px-1.5 py-0.5 text-[9px] font-bold text-accent-soft">
              {t.strategies.badgeRecommended}
            </span>
          )}
          {/* Simple rows offer delete only: editing a custom profile
              opens the expert modal, so it stays an expert action. */}
          {isCustom && (
            <span className="flex items-center gap-0.5 shrink-0">
              {!isSimple && <button type="button" disabled={disabled || isTransitioning}
                className="cursor-pointer rounded-control p-1 text-ink4 hover:text-ink"
                onClick={e => handleEditCustom(strat, e)} title={t.strategies.editCustom}>
                <Pencil size={14}/>
              </button>}
              <button
                type="button"
                onClick={(e) => handleDeleteCustom(strat.id, e)}
                disabled={disabled || isTransitioning}
                className="p-1 rounded-control text-ink4 hover:text-rose-400 hover:bg-rose-500/10 transition-colors cursor-pointer"
                title={t.strategies.deleteCustom}
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            </span>
          )}
          {isActive ? (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onStopStrategy();
              }}
              disabled={disabled || isTransitioning}
              className="shrink-0 rounded-panel bg-rose-500/15 border border-rose-500/35 hover:bg-rose-500/25 text-rose-300 px-2.5 py-0.5 text-[11px] font-bold transition-all cursor-pointer disabled:opacity-50"
            >
              {isStoppingThis ? t.controls.stopping : t.strategies.cardStop}
            </button>
          ) : isBypassRunning ? (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onStartStrategy(strat.id);
              }}
              disabled={disabled || isTransitioning}
              className="shrink-0 rounded-panel bg-accent-fill hover:bg-accent text-ink px-2.5 py-0.5 text-[11px] font-bold transition-all cursor-pointer disabled:opacity-50"
            >
              {isStartingThis ? t.controls.starting : t.strategies.cardSwitch}
            </button>
          ) : (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onStartStrategy(strat.id);
              }}
              disabled={disabled || isTransitioning}
              className={`shrink-0 rounded-panel px-2.5 py-0.5 text-[11px] font-bold transition-all cursor-pointer disabled:opacity-50 ${
                isSelected
                  ? "bg-accent-fill hover:bg-accent text-ink"
                  : "bg-raise hover:bg-hovert text-ink2 border border-line"
              }`}
            >
              {isStartingThis ? t.controls.starting : t.strategies.cardStart}
            </button>
          )}
        </div>
      );
    };

    return (
      <div className="space-y-4">
        {/* Goal picker: plain-language entry point for ordinary users */}
        <GoalPicker
          strategies={strategies}
          selectedStrategyId={selectedStrategyId}
          disabled={disabled}
          onSelectStrategy={onSelectStrategy}
          onStartStrategy={onStartStrategy}
          onCustomGoal={handleCreateCustom}
          compact
        />
      <div className="t-card p-3">
        {/* Header with Title and Modals Triggers */}
        <div className="flex flex-wrap items-center justify-between gap-2.5 mb-2">
          <div className="flex items-center gap-2">
            <Sliders className="h-4 w-4 text-accent" />
            <h2 className="text-sm font-semibold text-ink">{t.strategies.title}</h2>
            <span className="text-xs text-ink4">
              ({strategies.length} {t.strategies.discovered})
            </span>
          </div>

          <div className="flex items-center gap-2">
            {!isSimple && (
              <button
                type="button"
                onClick={() => setIsGuideOpen(true)}
                className="guide-btn flex items-center gap-1.5 rounded-control border border-linestrong bg-raise/80 px-2.5 py-1 text-xs font-medium text-emerald-400 hover:bg-linestrong hover:text-emerald-300 transition-colors cursor-pointer"
              >
                <HelpCircle className="h-3.5 w-3.5" />
                <span>{t.strategies.configGuideBtn}</span>
              </button>
            )}

            <button
              type="button"
              disabled={disabled}
              onClick={handleCreateCustom}
              className="flex items-center gap-1.5 rounded-control border border-accent-line bg-accent-wash px-2.5 py-1 text-xs font-semibold text-accent-soft hover:bg-accent-wash hover:text-ink transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
            >
              <Plus className="h-3.5 w-3.5" />
              <span>{t.strategies.addCustomBtn}</span>
            </button>
          </div>
        </div>

        <div className="mb-3 flex items-center gap-2 rounded-control border border-line bg-cardin px-3 py-2 text-ink4 focus-within:border-accent-line">
          <Search size={15} aria-hidden />
          <input type="text" value={query} onChange={e => setQuery(e.target.value)}
            onKeyDown={e => { if (e.key === 'Escape') setQuery(''); }}
            aria-label={t.strategies.findPreset} placeholder={t.strategies.findPreset}
            className="min-w-0 flex-1 bg-transparent text-xs text-ink placeholder:text-ink4" />
          {search && <span role="status" className="font-mono text-[10px]">{matches.length}/{strategies.length}</span>}
          {query && <button type="button" onClick={() => setQuery('')} aria-label={t.strategies.clearSearch} className="cursor-pointer hover:text-ink"><X size={15} /></button>}
          {!isSimple && <div className="flex gap-1 border-l border-line pl-2">
            {(['grid', 'rows'] as const).map(view => {
              const Icon = view === 'rows' ? List : LayoutGrid;
              return <button key={view} type="button" aria-pressed={rows === (view === 'rows')}
                aria-label={t.expert[view]} title={t.expert[view]}
                className="cursor-pointer rounded-md p-1.5 hover:text-ink aria-pressed:bg-accent-wash aria-pressed:text-accent-soft"
                onClick={() => {
                  setRows(view === 'rows');
                  try { localStorage.setItem(viewKey, view); } catch { /* session only */ }
                }}><Icon size={15}/></button>;
            })}
          </div>}
        </div>
        {isSimple ? (
          <div className="space-y-3">
            {/* One orienting line instead of per-strategy descriptions
                (rejected in stage 3): the auto-pick lives on the main
                tab, so the hint points there. */}
            <p className="text-[11px] text-ink4 leading-snug px-1">
              {matches.length ? t.strategies.simpleHint : emptyMessage}
            </p>
            {/* No family headers here: "Flowseal" / "zapret2" / "Набор
                kinlay0" mean nothing to an ordinary user, and the
                groups only exist to cap the visible rows. */}
            {visibleSimpleGroups.map((g) => (
              <div key={g.label}>
                <div className="grid grid-cols-1 md:grid-cols-2 gap-1.5">
                  {g.items.map(renderRow)}
                </div>
              </div>
            ))}
            {hiddenSimpleCount > 0 && onShowAllStrategies && (
              <button
                type="button"
                onClick={onShowAllStrategies}
                className="w-full rounded-panel border border-line bg-raise px-3 py-1.5 text-xs font-medium text-ink3 hover:bg-hovert hover:text-ink transition-colors cursor-pointer"
              >
                {t.strategies.showAllSimple.replace(
                  "{count}",
                  String(hiddenSimpleCount),
                )}
              </button>
            )}
          </div>
        ) : (
          <>
        {/* Category Tabs */}
        {!search && <div className="flex items-center gap-1.5 border-b border-line pb-3 mb-4 overflow-x-auto text-xs">
          <button
            type="button"
            onClick={() => setActiveTab("flowseal")}
            className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 font-medium transition-all cursor-pointer shrink-0 ${
              activeTab === "flowseal"
                ? "bg-hovert text-ink border border-linestrong shadow-sm"
                : "text-ink4 hover:text-ink2 hover:bg-raise"
            }`}
          >
            <Sparkles className="h-3.5 w-3.5 text-accent" />
            <span>{t.strategies.tabFlowseal}</span>
          </button>
          <button
            type="button"
            onClick={() => setActiveTab("zapret2")}
            className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 font-medium transition-all cursor-pointer shrink-0 ${
              activeTab === "zapret2"
                ? "bg-hovert text-ink border border-linestrong shadow-sm"
                : "text-ink4 hover:text-ink2 hover:bg-raise"
            }`}
          >
            <Cpu className="h-3.5 w-3.5 text-accent" />
            <span>{t.strategies.tabZapret2}</span>
          </button>
          <button
            type="button"
            onClick={() => setActiveTab("custom")}
            className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 font-medium transition-all cursor-pointer shrink-0 ${
              activeTab === "custom"
                ? "bg-hovert text-ink border border-linestrong shadow-sm"
                : "text-ink4 hover:text-ink2 hover:bg-raise"
            }`}
          >
            <Wrench className="h-3.5 w-3.5 text-accent" />
            <span>{t.strategies.tabCustom}</span>
          </button>
          <button
            type="button"
            onClick={() => setActiveTab("all")}
            className={`flex items-center gap-1.5 rounded-control px-3 py-1.5 font-medium transition-all cursor-pointer shrink-0 ${
              activeTab === "all"
                ? "bg-hovert text-ink border border-linestrong shadow-sm"
                : "text-ink4 hover:text-ink2 hover:bg-raise"
            }`}
          >
            <Layers className="h-3.5 w-3.5 text-ink4" />
            <span>{t.strategies.tabAll}</span>
          </button>
        </div>}

        {/* Strategies Cards Grid */}
        {filteredStrategies.length === 0 ? (
          <div className="py-8 text-center text-xs text-ink5">
            {emptyMessage}
          </div>
        ) : rows ? (
          <div className="space-y-1.5">{filteredStrategies.map(renderRow)}</div>
        ) : (
          <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,230px),1fr))] gap-2.5">
            {filteredStrategies.map((strat, idx) => {
              const isSelected = selectedStrategyId === strat.id;
              const isActive = supervisorState === "running" && activeStrategyId === strat.id;
              const isTransitioning = supervisorState === "starting" || supervisorState === "stopping";
              const isStartingThis = supervisorState === "starting" && selectedStrategyId === strat.id;
              const isStoppingThis = supervisorState === "stopping" && activeStrategyId === strat.id;
              const isBypassRunning = supervisorState === "running";
              const friendlyDesc = getFriendlyDescription(strat);
              const isRecommended = strat.id === "flowseal-alt";
              const isUltimate = strat.id === "zapret2-ru-ultimate";
              const is4k = strat.id === "flowseal-alt11";
              const isFlowseal = strat.engine === "winws";
              const isCustom = strat.category === "custom";

              let cardStyle = "border-line bg-card text-ink3 hover:border-linestrong hover:bg-hovert";
              if (isActive) {
                cardStyle = "active-strat-card border-emerald-500/60 bg-okwash text-ink shadow-sm ring-1 ring-emerald-500/30";
              } else if (isSelected) {
                cardStyle = "border-accent-line bg-accent-wash text-ink shadow-sm ring-1 ring-accent-line";
              }

              return (
                <div
                  key={strat.id}
                  onClick={() => { if (!disabled) onSelectStrategy(strat.id); }}
                  onDoubleClick={(e) => {
                    if (disabled || isTransitioning || (e.target as Element).closest('button')) return;
                    if (isActive) {
                      onStopStrategy();
                    } else {
                      onStartStrategy(strat.id);
                    }
                  }}
                  onMouseMove={handleSpotlightMove}
                  className={`spotlight-card relative flex flex-col justify-between rounded-card border p-4 text-left transition-all duration-200 cursor-pointer min-h-[175px] stagger-item hover-lift ${cardStyle} ${
                    isTransitioning ? "opacity-75" : ""
                  }`}
                  style={{ "--stagger-i": Math.min(idx, 11) } as React.CSSProperties}
                >
                  {/* Top Content: Title, Badges, Description, Filename */}
                  <div>
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div
                        className={`flex flex-1 items-start gap-2.5 ${
                          isActive ? "min-w-[170px]" : "min-w-0"
                        }`}
                      >
                        <div
                          className={`mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-control border ${
                            isActive
                              ? "active-strat-tile bg-emerald-500/15 border-emerald-500/30 text-emerald-400"
                              : isSelected
                              ? "selected-strat-tile bg-violet-500/15 border-violet-500/30 text-violet-400"
                              : isCustom
                              ? "bg-amber-500/15 border-amber-500/30 text-amber-400"
                              : "bg-raise border-line text-ink4"
                          }`}
                        >
                          <FileCode className="h-4 w-4" />
                        </div>
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5 flex-wrap">
                            <span className="text-xs font-bold truncate text-ink" title={strat.name}>
                              {strat.name}
                            </span>
                            {isUltimate && (
                              <span className="flex items-center gap-0.5 rounded-chip bg-violet-500/20 border border-violet-500/40 px-1.5 py-0.5 text-[9px] font-bold text-violet-300 shrink-0">
                                <Sparkles className="h-2.5 w-2.5" />
                                <span>{t.strategies.flagshipBadge}</span>
                              </span>
                            )}
                            {isRecommended && (
                              <span className="rec-pill flex items-center gap-0.5 rounded-chip bg-emerald-500/20 border border-emerald-500/40 px-1.5 py-0.5 text-[9px] font-bold text-emerald-300 shrink-0">
                                <Sparkles className="h-2.5 w-2.5" />
                                <span>{t.strategies.badgeRecommended}</span>
                              </span>
                            )}
                            {is4k && (
                              <span className="flex items-center gap-0.5 rounded-chip bg-purple-500/20 border border-purple-500/40 px-1.5 py-0.5 text-[9px] font-bold text-purple-300 shrink-0">
                                <span>{t.strategies.badge4k}</span>
                              </span>
                            )}
                            <span
                              className={`rounded-chip px-1.5 py-0.5 text-[9px] font-mono font-medium shrink-0 ${
                                isFlowseal
                                  ? "bg-indigo-500/15 border border-indigo-500/30 text-indigo-300"
                                  : "bg-fuchsia-500/15 border border-fuchsia-500/30 text-fuchsia-300"
                              }`}
                            >
                              {isFlowseal ? t.strategies.engineFlowseal : t.strategies.engineZapret2}
                            </span>
                          </div>
                          <div className="text-[11px] text-ink4 mt-1 line-clamp-2 leading-relaxed min-h-[32px]">
                            {friendlyDesc}
                          </div>
                          <div className="text-[10px] font-mono text-ink5 mt-1 truncate">
                            {strat.filename}
                          </div>
                        </div>
                      </div>

                      {/* Status indicator on top right */}
                      <div className="flex items-center gap-1.5 shrink-0 ml-auto">
                        {isActive && (
                          <span className="active-strat-pill flex items-center gap-1.5 rounded-full bg-emerald-500/20 border border-emerald-500/50 px-2 py-0.5 text-[10px] font-bold text-emerald-300">
                            <span className="active-strat-dot h-1.5 w-1.5 rounded-full bg-emerald-400 animate-pulse"></span>
                            <span>{t.strategies.cardActive}</span>
                          </span>
                        )}
                        {!isActive && isSelected && (
                          <div className="selected-strat-check flex h-4 w-4 items-center justify-center rounded-full bg-violet-500 text-ink">
                            <Check className="h-2.5 w-2.5" />
                          </div>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* Bottom Action Footer */}
                  <div className="mt-3 pt-3 border-t t-divider flex items-center justify-between gap-2">
                    {/* Left: Custom Actions or Strategy ID Badge */}
                    <div className="flex items-center gap-1 min-w-0">
                      {isCustom ? (
                        <div className="flex items-center gap-1">
                          <button
                            type="button"
                            onClick={(e) => handleEditCustom(strat, e)}
                            disabled={disabled || isTransitioning}
                            className="p-1.5 rounded-control text-ink4 hover:text-violet-300 hover:bg-raise transition-colors cursor-pointer"
                            title={t.strategies.editCustom}
                          >
                            <Pencil className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            onClick={(e) => handleDeleteCustom(strat.id, e)}
                            disabled={disabled || isTransitioning}
                            className="p-1.5 rounded-control text-ink4 hover:text-rose-400 hover:bg-rose-500/10 transition-colors cursor-pointer"
                            title={t.strategies.deleteCustom}
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      ) : null}
                    </div>

                    {/* Right: 1-Click Action Buttons */}
                    <div className="shrink-0">
                      {isActive ? (
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onStopStrategy();
                          }}
                          disabled={disabled || isTransitioning}
                          className="flex items-center gap-1.5 rounded-panel bg-rose-500/15 border border-rose-500/35 hover:bg-rose-500/25 text-rose-300 px-3 py-1.5 text-xs font-bold transition-all active:scale-95 cursor-pointer disabled:opacity-50"
                          title={t.controls.stop}
                        >
                          {isStoppingThis ? (
                            <>
                              <Loader2 className="h-3 w-3 animate-spin" />
                              <span>{t.controls.stopping}</span>
                            </>
                          ) : (
                            <>
                              <Square className="h-3 w-3 fill-current" />
                              <span>{t.strategies.cardStop}</span>
                            </>
                          )}
                        </button>
                      ) : isBypassRunning ? (
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onStartStrategy(strat.id);
                          }}
                          disabled={disabled || isTransitioning}
                          className="flex items-center gap-1.5 rounded-panel bg-ink hover:bg-accent-soft text-app px-3 py-1.5 text-xs font-medium transition-colors cursor-pointer disabled:opacity-50"
                          title={t.strategies.cardSwitch}
                        >
                          {isStartingThis ? (
                            <>
                              <Loader2 className="h-3 w-3 animate-spin" />
                              <span>{t.controls.starting}</span>
                            </>
                          ) : (
                            <>
                              <Zap className="h-3 w-3 fill-current" />
                              <span>{t.strategies.cardSwitch}</span>
                            </>
                          )}
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onStartStrategy(strat.id);
                          }}
                          disabled={disabled || isTransitioning}
                          className={`flex items-center gap-1.5 rounded-panel px-3 py-1.5 text-xs font-bold transition-all active:scale-95 cursor-pointer disabled:opacity-50 ${
                            isSelected
                              ? "bg-accent-fill hover:bg-accent text-ink shadow-md shadow-orange-600/25"
                              : "bg-raise hover:bg-hovert text-ink2 border border-line"
                          }`}
                          title={t.strategies.cardStart}
                        >
                          {isStartingThis ? (
                            <>
                              <Loader2 className="h-3 w-3 animate-spin" />
                              <span>{t.controls.starting}</span>
                            </>
                          ) : (
                            <>
                              <Play className="h-3 w-3 fill-current" />
                              <span>{t.strategies.cardStart}</span>
                            </>
                          )}
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
          </>
        )}

        {/* Modals */}
        <CustomProfileModal
          isOpen={isCustomModalOpen}
          onClose={() => setIsCustomModalOpen(false)}
          onSave={onSaveCustomProfile}
          editingStrategy={editingStrategy}
        />

        <CustomConfigGateModal
          isOpen={isCustomGateOpen}
          onClose={() => setIsCustomGateOpen(false)}
          onGoExpert={() => {
            setIsCustomGateOpen(false);
            onShowExpert?.();
          }}
        />

        <ConfigGuideModal
          isOpen={isGuideOpen}
          onClose={() => setIsGuideOpen(false)}
        />
      </div>
      </div>
    );
  }
);
