import { invoke } from '@tauri-apps/api/core';
import { useSyncExternalStore } from 'react';
import type { EconomyMode, NetworkContext } from '../types';

let snapshot: NetworkContext | null = null;
const listeners = new Set<() => void>();
let pending: Promise<NetworkContext> | undefined;
let writing: Promise<NetworkContext> | undefined;
let revision = 0;

export function publishNetwork(value: NetworkContext): void {
  revision++;
  pending = undefined;
  if (JSON.stringify(value) === JSON.stringify(snapshot)) return;
  snapshot = value;
  listeners.forEach(listener => listener());
}

export function networkSnapshot(): NetworkContext | null { return snapshot; }

export function readNetwork(): Promise<NetworkContext> {
  if (writing) return writing;
  if (pending) return pending;
  const requested = revision;
  const task = invoke<NetworkContext>('get_network_context').then(value => {
    if (requested !== revision) return writing ?? snapshot ?? readNetwork();
    if (value) publishNetwork(value);
    return value;
  });
  pending = task;
  void task.finally(() => { if (pending === task) pending = undefined; }).catch(() => {});
  return task;
}

// Only the visible UI needs periodic network labels. The watchdog and manual
// commands still call readNetwork() directly, even when the UI is hidden.
export function watchVisibleNetwork(): () => void {
  let timer: number | undefined;
  function refresh() {
    if (!document.hidden) void readNetwork().catch(() => {});
  }
  function sync() {
    window.clearInterval(timer);
    if (document.hidden) return;
    refresh();
    timer = window.setInterval(refresh, 30_000);
  }
  document.addEventListener('visibilitychange', sync);
  sync();
  return () => {
    window.clearInterval(timer);
    document.removeEventListener('visibilitychange', sync);
  };
}

export function saveNetworkPreferences(preferences: {
  mode: EconomyMode; networkId: string | null; label: string | null; forget: boolean;
}): Promise<NetworkContext> {
  if (writing) return writing;
  revision++;
  pending = undefined;
  const task = invoke<NetworkContext>('set_network_preferences', preferences).then(value => {
    publishNetwork(value);
    return value;
  });
  writing = task;
  void task.finally(() => { if (writing === task) writing = undefined; }).catch(() => {});
  return task;
}

function subscribeNetwork(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function useNetwork(): NetworkContext | null {
  return useSyncExternalStore(subscribeNetwork, networkSnapshot);
}

export function preferCandidate(candidates: string[], network: NetworkContext | null, goal: 'youtube' | 'discord' | 'all' = 'all'): string[] {
  const id = network?.preferred_strategies?.[goal] ?? network?.preferred_strategy;
  return id && candidates.includes(id) ? [id, ...candidates.filter(candidate => candidate !== id)] : candidates;
}
