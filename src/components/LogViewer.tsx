import React, { useState, useEffect, useRef, useMemo } from "react";
import { useVirtualizer } from '@tanstack/react-virtual';
import { LogEntry } from "../types";
import {
  Terminal,
  Trash2,
  ArrowDown,
  Search,
  FolderOpen,
  Copy,
  Check,
  RefreshCw,
} from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import { notifyUser } from "../utils/notify";
import { formatLogTime, formatLogsForClipboard } from "../utils/diagnosticLog";
import { isTelegramLog } from "../utils/telegramLog";

interface LogViewerProps {
  logs: LogEntry[];
  onClearLogs: () => void;
  onRefreshLogs?: () => void;
  isRefreshing?: boolean;
  fullHeight?: boolean;
}

const DISPLAY_LIMIT = 800;
const levelStyles: Record<LogEntry["level"], string> = {
  stderr: "text-rose-400 bg-rose-500/10 border-rose-500/20",
  error: "text-rose-400 bg-rose-500/10 border-rose-500/20",
  warn: "text-amber-400 bg-amber-500/10 border-amber-500/20",
  info: "text-accent bg-accent-wash border-accent-line",
  tgproxy: "text-accent bg-accent-wash border-accent-line",
  stdout: "text-emerald-400 bg-emerald-500/10 border-emerald-500/20",
};

// A batch normally replaces only a few of the visible rows. Keep the date
// formatting and the other rows out of the hot path, including on refresh.
const LogRow = React.memo(({ timestamp, level, message }: LogEntry) => (
  <div className="flex items-start gap-2.5 py-1 hover:bg-raise rounded-chip px-1.5 transition-colors">
    <span className="text-ink5 shrink-0 select-none font-mono">{formatLogTime(timestamp)}</span>
    <span className={`rounded-chip border px-1.5 py-0.5 text-[9px] uppercase font-bold shrink-0 ${levelStyles[level] ?? levelStyles.stdout}`}>
      {level}
    </span>
    <span className="text-ink2 break-all select-text font-mono">{message}</span>
  </div>
));

export const LogViewer: React.FC<LogViewerProps> = React.memo(
  ({ logs, onClearLogs, onRefreshLogs, isRefreshing = false, fullHeight = false }) => {
    const { t } = useI18n();
    const [filterLevel, setFilterLevel] = useState<string>("all");
    const [searchTerm, setSearchTerm] = useState<string>("");
    const [autoScroll, setAutoScroll] = useState<boolean>(true);
    const [copied, setCopied] = useState<boolean>(false);
    const logContainerRef = useRef<HTMLDivElement>(null);
    const copiedTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

    // Clear the "copied" reset timer on unmount.
    useEffect(() => {
      return () => {
        if (copiedTimerRef.current) {
          clearTimeout(copiedTimerRef.current);
        }
      };
    }, []);

    const { filteredCount, displayLogs } = useMemo(() => {
      const term = searchTerm.trim().toLowerCase();
      const filtered = !term && filterLevel === "all" ? logs : logs.filter(log =>
        (filterLevel === "tgproxy" ? isTelegramLog(log) : filterLevel === "all" || log.level === filterLevel) &&
        (!term || log.message.toLowerCase().includes(term))
      );
      return {
        filteredCount: filtered.length,
        displayLogs: filtered.length > DISPLAY_LIMIT ? filtered.slice(-DISPLAY_LIMIT) : filtered,
      };
    }, [logs, filterLevel, searchTerm]);

    const getItemKey = React.useCallback((index: number) => {
      const log = displayLogs[index];
      return log.sequence ?? `local-${log.id ?? index}`;
    }, [displayLogs]);
    const rows = useVirtualizer<HTMLDivElement, HTMLDivElement, string | number>({
      count: displayLogs.length,
      getScrollElement: () => logContainerRef.current,
      getItemKey,
      estimateSize: () => 28,
      overscan: 6,
      paddingStart: 14,
      paddingEnd: 14,
      // Preserve the reader's line only in manual mode. An anchor correction
      // during ring rollover would compete with the explicit scrollToEnd below.
      anchorTo: autoScroll ? 'start' : 'end',
      scrollEndThreshold: 2,
    });
    const lastRow = displayLogs[displayLogs.length - 1];
    React.useLayoutEffect(() => {
      // The virtualizer retains measurements by key after ring rollover.
      // Keep live heights so pruning cannot shift wrapped lines under a reader.
      if (rows.itemSizeCache.size > DISPLAY_LIMIT * 2) {
        const live = new Set<string | number>(displayLogs.map((_, index) => getItemKey(index)));
        for (const key of rows.itemSizeCache.keys()) {
          if (!live.has(key)) rows.itemSizeCache.delete(key);
        }
      }
    }, [rows, displayLogs, getItemKey]);
    React.useLayoutEffect(() => {
      // A new tail need not change the count when the buffer is full.
      if (autoScroll && lastRow) rows.scrollToEnd();
    }, [rows, lastRow, displayLogs.length, autoScroll]);

    const handleOpenFolder = async () => {
      try {
        await invoke<string>("open_logs_folder");
      } catch (e) {
        // Previously this failed silently (console only), so a broken
        // button looked identical to a working one. Surface it.
        console.error("Failed to open logs folder:", e);
        await notifyUser(
          t.logs.openFolderErrorTitle,
          t.logs.openFolderErrorBody.replace("{error}", String(e))
        );
      }
    };

    const handleCopyLogs = async () => {
      try {
        await navigator.clipboard.writeText(formatLogsForClipboard(logs));
        setCopied(true);
        if (copiedTimerRef.current) {
          clearTimeout(copiedTimerRef.current);
        }
        copiedTimerRef.current = setTimeout(() => setCopied(false), 2000);
      } catch (e) {
        console.error("Failed to copy logs:", e);
      }
    };

    return (
      <div className="flex flex-col rounded-card border border-line bg-card p-4 shadow-xl ">
        {/* Header & Controls */}
        <div className="flex flex-wrap items-center justify-between gap-3 mb-3.5">
          <div className="flex items-center gap-2.5">
            <div className="flex h-7 w-7 items-center justify-center rounded-control bg-emerald-500/10 border border-emerald-500/25 text-emerald-400">
              <Terminal className="h-4 w-4" />
            </div>
            <h2 className="text-sm font-bold text-ink">{t.logs.title}</h2>
            <span className="rounded-chip bg-raise border border-line px-2 py-0.5 text-[11px] font-mono text-ink3">
              {filteredCount !== logs.length && `${filteredCount} / `}{logs.length} {t.logs.lines}
            </span>
            {filteredCount > DISPLAY_LIMIT && (
              <span className="text-[10px] text-ink5">
                ({t.logs.showingLatest.replace("{count}", String(DISPLAY_LIMIT))})
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {/* Search Box */}
            <div className="relative">
              <Search className="absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-ink5" />
              <input
                type="text"
                value={searchTerm}
                onChange={(e) => setSearchTerm(e.target.value)}
                aria-label={t.logs.searchPlaceholder}
                placeholder={t.logs.searchPlaceholder}
                className="h-8 w-36 rounded-panel border border-line bg-cardin pl-8 pr-2.5 text-xs text-ink2 placeholder-ink5 focus:border-accent-line focus:outline-none transition-all"
              />
            </div>

            {/* Level Filter */}
            <select
              aria-label={t.logs.allLevels}
              value={filterLevel}
              onChange={(e) => setFilterLevel(e.target.value)}
              className="h-8 rounded-panel border border-line bg-cardin px-2.5 text-xs text-ink3 focus:border-accent-line focus:outline-none cursor-pointer"
            >
              <option value="all">{t.logs.allLevels}</option>
              <option value="stdout">stdout</option>
              <option value="stderr">stderr</option>
              <option value="info">info</option>
              <option value="warn">warn</option>
              <option value="error">error</option>
              <option value="tgproxy">{t.logs.telegramFilter}</option>
            </select>

            {/* Manual Refresh Button */}
            {onRefreshLogs && (
              <button
                type="button"
                onClick={onRefreshLogs}
                disabled={isRefreshing}
                className="flex h-8 items-center gap-1.5 rounded-panel border border-line bg-cardin px-2.5 text-xs text-ink3 hover:bg-hovert hover:text-ink transition-all cursor-pointer disabled:opacity-50"
                title={t.logs.refreshTitle}
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 text-accent ${isRefreshing ? "animate-spin" : ""}`}
                />
                <span>{t.logs.refreshShort}</span>
              </button>
            )}

            {/* Open Logs Folder */}
            <button
              type="button"
              onClick={handleOpenFolder}
              className="flex h-8 items-center gap-1.5 rounded-panel border border-line bg-cardin px-2.5 text-xs text-ink3 hover:bg-hovert hover:text-ink transition-all cursor-pointer"
              title={t.logs.openFolder}
            >
              <FolderOpen className="h-3.5 w-3.5 text-accent" />
              <span>{t.logs.openFolder}</span>
            </button>

            {/* Copy Logs */}
            <button
              type="button"
              onClick={handleCopyLogs}
              className="flex h-8 items-center gap-1.5 rounded-panel border border-line bg-cardin px-2.5 text-xs text-ink3 hover:bg-hovert hover:text-ink transition-all cursor-pointer"
              title={t.logs.copyAll}
            >
              {copied ? (
                <Check className="h-3.5 w-3.5 text-emerald-400" />
              ) : (
                <Copy className="h-3.5 w-3.5 text-ink4" />
              )}
              <span>{copied ? t.logs.copiedSuccess : t.logs.copyAll}</span>
            </button>

            {/* Auto Scroll toggle */}
            <button
              type="button"
              onClick={() => setAutoScroll(!autoScroll)}
              aria-pressed={autoScroll}
              className={`flex h-8 items-center gap-1.5 rounded-panel border px-2.5 text-xs transition-all cursor-pointer ${
                autoScroll
                  ? "border-accent-line bg-accent-wash text-accent-soft"
                  : "border-line bg-cardin text-ink4 hover:text-ink2 hover:bg-raise"
              }`}
              title={t.logs.autoScroll}
            >
              <ArrowDown className={`h-3 w-3 ${autoScroll ? "text-accent" : ""}`} />
              <span>{t.logs.autoScroll}</span>
            </button>

            {/* Clear Logs */}
            <button
              type="button"
              onClick={onClearLogs}
              className="flex h-8 items-center gap-1.5 rounded-panel border border-line bg-cardin px-2.5 text-xs text-ink4 hover:bg-rose-500/15 hover:border-rose-500/30 hover:text-rose-300 transition-all cursor-pointer"
              title={t.logs.clear}
            >
              <Trash2 className="h-3.5 w-3.5" />
              <span>{t.logs.clear}</span>
            </button>
          </div>
        </div>

        {/* Terminal Display */}
        <div
          ref={logContainerRef}
          className={`${
            fullHeight ? "h-[calc(100vh-210px)] min-h-[460px]" : "h-72"
          } overflow-y-auto [overflow-anchor:none] rounded-panel border border-line bg-cardin px-3.5 font-mono text-[11px] leading-relaxed shadow-inner select-text`}
        >
          {displayLogs.length === 0 ? (
            <div className="flex flex-col h-full items-center justify-center text-center p-6 space-y-2">
              <div className="flex h-12 w-12 items-center justify-center rounded-card bg-raise border border-line text-ink5">
                <Terminal className="h-6 w-6" />
              </div>
              <p className="text-xs font-semibold text-ink4">{logs.length ? t.palette.noResults : t.logs.emptyTitle}</p>
              {!logs.length && <p className="text-[11px] text-ink5 max-w-sm">
                {t.logs.emptyDesc}
              </p>}
              {!logs.length && onRefreshLogs && (
                <button
                  type="button"
                  onClick={onRefreshLogs}
                  disabled={isRefreshing}
                  className="mt-2 flex items-center gap-1.5 rounded-control border border-accent-line bg-accent-wash px-3 py-1 text-xs font-semibold text-accent-soft hover:bg-accent-fill/20 transition-all cursor-pointer"
                >
                  <RefreshCw className="h-3.5 w-3.5" />
                  <span>{t.logs.refreshNow}</span>
                </button>
              )}
            </div>
          ) : (
            <div className="relative" style={{ height: rows.getTotalSize() }}>
              {rows.getVirtualItems().map(row => {
                const log = displayLogs[row.index];
                return <div key={row.key} data-index={row.index} ref={rows.measureElement}
                  className="absolute inset-x-0" style={{ top: row.start }}>
                  <LogRow timestamp={log.timestamp} level={log.level} message={log.message} />
                </div>;
              })}
            </div>
          )}
        </div>
      </div>
    );
  }
);
