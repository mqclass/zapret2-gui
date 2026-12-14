import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { LogEntry } from '../types';
import { formatErrorMessage } from './error';

const LIMIT = 1000;

function append(previous: LogEntry[], batch: LogEntry[]) {
  if (!batch.length) return previous;
  if (batch.length >= LIMIT) return batch.slice(-LIMIT);
  return previous.slice(Math.max(0, previous.length + batch.length - LIMIT)).concat(batch);
}

// The service owns the ring. Listen only while a view consumes it and catch up
// once after subscribing, including on a switch from local to remote execution.
export function useEngineLogs(visible: boolean, onError: (message: string) => void) {
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [isRefreshingLogs, setRefreshing] = useState(false);
  const request = useRef(0);
  const source = useRef(0);
  const cleared = useRef<number | null>(null);
  const newest = useRef(0);
  const localId = useRef(0);
  const pending = useRef<LogEntry[]>([]);

  // Arrival order belongs to the GUI. A replacement service can have a
  // smaller sequence than the one we last saw before hiding the window.
  const identify = useCallback((entry: LogEntry) => ({
    ...entry, id: --localId.current,
  }), []);

  const refresh = useCallback(async (manual = false) => {
    const revision = ++request.current;
    const start = newest.current;
    const firstId = localId.current;
    setRefreshing(manual);
    try {
      const result = await invoke<LogEntry[]>('get_logs');
      if (revision !== request.current) return;
      const snapshot = result.slice(-LIMIT).map(identify);
      // A snapshot can arrive after a live batch has already been rendered.
      // For an empty ring, keep only events received since the request began.
      const end = snapshot[snapshot.length - 1]?.sequence ?? start;
      const after = (line: LogEntry) => line.id != null && line.id < firstId &&
        (line.sequence != null ? line.sequence > end : !snapshot.length);
      newest.current = Math.max(newest.current, end);
      pending.current = pending.current.filter(after);
      setLogs(previous => append(snapshot, previous.filter(after)));
    } catch (err) {
      if (revision !== request.current) return;
      if (manual) onError(formatErrorMessage(err));
      else console.error('Failed to load logs:', err);
    } finally {
      if (revision === request.current) setRefreshing(false);
    }
  }, [identify, onError]);

  const applyClear = useCallback((through: number | null) => {
    // The event and command reply use different connections. Either can win.
    if (through != null && cleared.current != null && through <= cleared.current) return;
    cleared.current = through;
    newest.current = Math.max(newest.current, through ?? 0);
    request.current++;
    setRefreshing(false);
    const keep = (line: LogEntry) => through != null && line.sequence != null && line.sequence > through;
    pending.current = pending.current.filter(keep);
    setLogs(previous => previous.filter(keep));
  }, []);

  useEffect(() => {
    if (!visible) return;
    let unsubscribe: (() => void) | undefined;
    const sync = () => {
      if (document.hidden) {
        unsubscribe?.();
        unsubscribe = undefined;
        return;
      }
      if (unsubscribe) return;
      // A source change may have happened while there were no listeners.
      // Keep the displayed rows until the catch-up request succeeds.
      newest.current = 0;
      cleared.current = null;
      let disposed = false;
      let timer: number | undefined;
      const reset = () => {
        if (disposed) return;
        source.current++;
        newest.current = 0;
        cleared.current = null;
        pending.current = [];
        setLogs([]);
        void refresh();
      };
      const subscriptions = [
        listen<LogEntry[]>('log-batch', ({ payload }) => {
          if (disposed || document.hidden) return;
          const buffer = pending.current;
          for (const entry of payload) {
            // One ordered writer per source. Avoid scanning the whole ring
            // or constructing a Set of 1000 entries for every small batch.
            if (entry.sequence != null) {
              if (entry.sequence <= newest.current) continue;
              newest.current = entry.sequence;
            }
            buffer.push(identify(entry));
          }
          if (buffer.length > LIMIT) buffer.splice(0, buffer.length - LIMIT);
          if (!buffer.length || timer !== undefined) return;
          timer = window.setTimeout(() => {
            timer = undefined;
            const batch = pending.current;
            pending.current = [];
            if (batch.length) setLogs(previous => append(previous, batch));
          }, 200);
        }),
        listen<number | null>('logs-cleared', ({ payload }) => { if (!disposed) applyClear(payload); }),
        listen('logs-source-changed', reset),
      ];
      const before = request.current;
      void Promise.all(subscriptions).then(() => {
        if (!disposed && request.current === before) void refresh();
      }).catch(err => { if (!disposed) onError(formatErrorMessage(err)); });
      unsubscribe = () => {
        disposed = true;
        source.current++;
        request.current++;
        window.clearTimeout(timer);
        pending.current = [];
        for (const sub of subscriptions) void sub.then(off => off()).catch(console.error);
      };
    };
    sync();
    document.addEventListener('visibilitychange', sync);
    return () => {
      document.removeEventListener('visibilitychange', sync);
      unsubscribe?.();
    };
  }, [visible, identify, refresh, applyClear, onError]);

  const handleRefreshLogs = useCallback(() => refresh(true), [refresh]);
  const handleClearLogs = useCallback(async () => {
    const origin = source.current;
    try {
      const through = await invoke<number | null>('clear_logs');
      if (origin === source.current) applyClear(through);
    } catch (err) {
      onError(formatErrorMessage(err));
    }
  }, [applyClear, onError]);

  const addWarning = useCallback((message: string) => {
    const entry = identify({ timestamp: Math.floor(Date.now() / 1000), level: 'warn', message });
    setLogs(previous => append(previous, [entry]));
  }, [identify]);

  return { logs, handleRefreshLogs, isRefreshingLogs, handleClearLogs, addWarning };
}
