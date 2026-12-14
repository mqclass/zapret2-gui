import { createContext, useCallback, useContext, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { LogEntry } from '../types';
import { formatErrorMessage } from './error';

const LIMIT = 1000;
type LegacyClear = { boundary: number; event: boolean; response: boolean };

function append(previous: LogEntry[], batch: LogEntry[]) {
  if (!batch.length) return previous;
  if (batch.length >= LIMIT) return batch.slice(-LIMIT);
  return previous.slice(Math.max(0, previous.length + batch.length - LIMIT)).concat(batch);
}

const legacyKey = (line: LogEntry) => `${line.timestamp}\0${line.level}\0${line.message}`;

// The IPC subscription survives navigation between log views. Only the panels
// displaying entries subscribe to snapshots, not the shell or the dashboard.
function createLogStore() {
  let entries: LogEntry[] = [];
  const listeners = new Set<() => void>();
  return {
    read: () => entries,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    update(change: (previous: LogEntry[]) => LogEntry[]) {
      const next = change(entries);
      if (next === entries) return;
      entries = next;
      listeners.forEach(listener => listener());
    },
  };
}

export const EngineLogContext = createContext<ReturnType<typeof createLogStore> | null>(null);

export function useLogEntries() {
  const store = useContext(EngineLogContext);
  if (!store) throw new Error('Missing EngineLogContext');
  return useSyncExternalStore(store.subscribe, store.read);
}

// The service owns the ring. Listen only while a view consumes it and catch up
// once after subscribing, including on a switch from local to remote execution.
export function useEngineLogs(visible: boolean, onError: (message: string) => void) {
  const [logStore] = useState(createLogStore);
  const setLogs = logStore.update;
  const [isRefreshingLogs, setRefreshing] = useState(false);
  const request = useRef(0);
  const source = useRef(0);
  const cleared = useRef<number | null>(null);
  const newest = useRef(0);
  const localId = useRef(0);
  const pending = useRef<LogEntry[]>([]);
  const legacyClears = useRef<LegacyClear[]>([]);

  // Arrival order belongs to the GUI. A replacement service can have a
  // smaller sequence than the one we last saw before hiding the window.
  const identify = useCallback((entry: LogEntry) => ({
    ...entry, id: ++localId.current,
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
      // Service sequences are comparable only within one source. A snapshot
      // after resume replaces every row we had before this request, even if
      // the service was replaced while hidden and its counter went backwards.
      const end = snapshot[snapshot.length - 1]?.sequence ?? start;
      const snapshotLines = new Set(snapshot.filter(line => line.sequence == null).map(legacyKey));
      const after = (line: LogEntry) => line.id != null && line.id > firstId &&
        (line.sequence != null ? line.sequence > end : !snapshotLines.has(legacyKey(line)));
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
  }, [identify, onError, setLogs]);

  const applyClear = useCallback((through: number | null, legacyBoundary = localId.current) => {
    // The event and command reply use different connections. Either can win.
    if (through != null && cleared.current != null && through <= cleared.current) return;
    cleared.current = through;
    newest.current = Math.max(newest.current, through ?? 0);
    request.current++;
    setRefreshing(false);
    const keep = through == null
      ? (line: LogEntry) => line.id != null && line.id > legacyBoundary
      : (line: LogEntry) => line.sequence != null && line.sequence > through;
    pending.current = pending.current.filter(keep);
    setLogs(previous => previous.filter(keep));
  }, [setLogs]);

  useEffect(() => {
    if (!visible) return;
    let unsubscribe: (() => void) | undefined;
    const sync = () => {
      if (document.hidden) {
        unsubscribe?.();
        unsubscribe = undefined;
        setRefreshing(false);
        return;
      }
      if (unsubscribe) return;
      // A source change may have happened while there were no listeners.
      // Keep the displayed rows until the catch-up request succeeds.
      newest.current = 0;
      cleared.current = null;
      let disposed = false;
      let timer: number | undefined;
      let catchUp: number | undefined;
      let streaming = false;
      const reset = () => {
        if (disposed) return;
        window.clearTimeout(catchUp);
        source.current++;
        newest.current = 0;
        cleared.current = null;
        pending.current = [];
        legacyClears.current = [];
        setLogs(() => []);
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
        listen<number | null>('logs-cleared', ({ payload }) => {
          if (disposed) return;
          if (payload != null) {
            applyClear(payload);
            return;
          }
          // Legacy batches and clears share an ordered event stream. When the
          // event wins, discard even lines queued since the click. A later
          // reply must not clear the following batch a second time.
          const clear = legacyClears.current.find(item => !item.event);
          if (clear) {
            clear.event = true;
            if (clear.response) legacyClears.current = legacyClears.current.filter(item => item !== clear);
            else applyClear(null);
          } else {
            applyClear(null);
          }
        }),
        listen('logs-source-changed', reset),
      ];
      const before = request.current;
      void Promise.all(subscriptions).then(async () => {
        if (disposed) return;
        streaming = true;
        const waitForService = await invoke<boolean>('set_log_stream_active', { active: true });
        if (disposed || request.current !== before) return;
        if (!waitForService) return refresh();
        // A broken event connection must not strand the viewer. A later
        // successful subscription will catch up again from the service ring.
        catchUp = window.setTimeout(() => {
          if (!disposed && request.current === before) void refresh();
        }, 1500);
      }).catch(err => { if (!disposed) onError(formatErrorMessage(err)); });
      unsubscribe = () => {
        disposed = true;
        source.current++;
        request.current++;
        window.clearTimeout(timer);
        window.clearTimeout(catchUp);
        if (streaming) void invoke('set_log_stream_active', { active: false }).catch(console.error);
        pending.current = [];
        legacyClears.current = [];
        for (const sub of subscriptions) void sub.then(off => off()).catch(console.error);
      };
    };
    sync();
    document.addEventListener('visibilitychange', sync);
    return () => {
      document.removeEventListener('visibilitychange', sync);
      unsubscribe?.();
    };
  }, [visible, identify, refresh, applyClear, onError, setLogs]);

  const handleRefreshLogs = useCallback(() => refresh(true), [refresh]);
  const handleClearLogs = useCallback(async () => {
    const origin = source.current;
    const legacy: LegacyClear = { boundary: localId.current, event: false, response: false };
    legacyClears.current.push(legacy);
    if (legacyClears.current.length > 16) legacyClears.current.shift();
    try {
      const through = await invoke<number | null>('clear_logs');
      if (origin !== source.current) return;
      legacy.response = true;
      if (through != null) {
        applyClear(through);
      } else if (!legacy.event) {
        applyClear(null, legacy.boundary);
      }
      if (legacy.event || through != null) legacyClears.current = legacyClears.current.filter(item => item !== legacy);
    } catch (err) {
      legacyClears.current = legacyClears.current.filter(item => item !== legacy);
      if (origin === source.current) onError(formatErrorMessage(err));
    }
  }, [applyClear, onError]);

  const addWarning = useCallback((message: string) => {
    const entry = identify({ timestamp: Math.floor(Date.now() / 1000), level: 'warn', message });
    setLogs(previous => append(previous, [entry]));
  }, [identify, setLogs]);

  return { logStore, handleRefreshLogs, isRefreshingLogs, handleClearLogs, addWarning };
}
