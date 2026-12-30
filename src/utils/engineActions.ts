import { invoke } from '@tauri-apps/api/core';
import type { AppSettings, EngineSnapshot, EngineViewStatus, SplitTunnelMode, SupervisorStatus } from '../types';
import { formatErrorMessage } from './error';
import { isAutoTuneModalOpen, isClassifierModalOpen, isComparisonOpen, isProbeCycleRunning, liveStatus, runningPreset, sameRun, setProbeCycleRunning, type RunningPreset } from './watchdog';
import { confirmProfileStart } from './profileComparison';

// The service can exit after emitting Stopping, before emitting Stopped.
// A cached heartbeat must not keep controls busy or claim a live process.
export function displayEngine(status: SupervisorStatus | null, fresh: boolean): EngineViewStatus {
  if (!fresh || !status) {
    return { state: 'error', pid: null, active_strategy: null, last_engine_error: 'service_unavailable' };
  }
  const { state, pid, active_strategy, active_custom_args, last_engine_error, split_tunnel_applied_mode } = status;
  return { state, pid, active_strategy, active_custom_args, last_engine_error, split_tunnel_applied_mode };
}

export async function startAndConfirm(strategyId: string | null, expected?: EngineSnapshot, args?: string[]) {
  const customArgs = args?.length ? args : null;
  await invoke('start_supervisor', { strategyId, customArgs, expected });
  return confirmProfileStart(strategyId, expected, !!customArgs);
}

// A reply is not proof that the process stopped. Read again even when the
// reply was lost, but never repeat a stop against a possibly new process.
export async function stopAndConfirm(expected?: EngineSnapshot): Promise<EngineSnapshot> {
  let failure: unknown;
  try {
    await invoke('stop_supervisor', expected ? { expected } : undefined);
  } catch (error) {
    if (formatErrorMessage(error) === 'ENGINE_CHANGED') throw error;
    failure = error;
  }
  const current = await liveStatus().catch(() => { throw failure ?? new Error('STOP_UNCONFIRMED'); });
  if (expected && current.engine_revision !== expected.engine_revision) throw new Error('ENGINE_CHANGED');
  if (current.state !== 'stopped') throw failure ?? new Error('STOP_UNCONFIRMED');
  return current;
}

// Capture expected before saving a setting. A later manual stop/start wins,
// including a stop of an already-stopped process or reselecting the same ID.
export async function restartAfterSetting(expected: RunningPreset): Promise<void> {
  try {
    if (!sameRun(await liveStatus(), expected)) return;
    const stopped = await stopAndConfirm(expected);
    await startAndConfirm(expected.active_strategy, stopped);
  } catch (error) {
    if (formatErrorMessage(error) !== 'ENGINE_CHANGED') throw error;
  }
}

// The user's consent to interrupt a particular process must not carry over
// to a different launch while a large archive is downloading.
export async function captureUpdateRun(): Promise<EngineSnapshot> {
  const run = await liveStatus();
  if (isProbeCycleRunning() || isAutoTuneModalOpen() || isClassifierModalOpen() || isComparisonOpen()) {
    throw new Error('PROBE_BUSY');
  }
  if (!runningPreset(run) && (run.state !== 'stopped' || run.pid != null || run.active_custom_args)) {
    throw new Error('ENGINE_RUNNING');
  }
  return run;
}

export class UpdateInstallError extends Error {
  constructor(cause: unknown, readonly recovery: 'restored' | 'changed' | 'failed') {
    super(formatErrorMessage(cause));
  }
}

export async function installDownloadedUpdate(initial: EngineSnapshot): Promise<never> {
  const current = await captureUpdateRun();
  if (!sameRun(current, initial)) throw new Error('ENGINE_CHANGED');
  // From here to handoff only explicit manual actions may take priority.
  setProbeCycleRunning(true);
  try {
    const stopped = runningPreset(current) ? await stopAndConfirm(current) : current;
    try {
      await invoke('install_update', {
        expected: stopped,
        resumeStrategy: runningPreset(current) ? current.active_strategy : null,
      });
      // A successful handoff terminates this GUI, so any reply is a failure.
      throw new Error('UPDATE_NOT_APPLIED');
    } catch (cause) {
      if (!runningPreset(current)) throw cause;
      let recovery: UpdateInstallError['recovery'];
      try {
        const after = await liveStatus();
        if (!sameRun(after, stopped)) recovery = 'changed';
        else {
          await startAndConfirm(current.active_strategy, stopped);
          recovery = 'restored';
        }
      } catch (error) {
        recovery = formatErrorMessage(error) === 'ENGINE_CHANGED' ? 'changed' : 'failed';
      }
      throw new UpdateInstallError(cause, recovery);
    }
  } finally {
    setProbeCycleRunning(false);
  }
}

export function appliedTunnelMode(status: EngineViewStatus): SplitTunnelMode | null {
  const mode = status.split_tunnel_applied_mode;
  if (status.state !== 'running' || status.active_custom_args) return null;
  return mode === 'game_mode' || mode === 'full' || mode === 'strict' ? mode : null;
}

// The confirmation belongs to the process seen when the user selected a mode.
// A saved preference may outlive that process. Never restart its successor.
export async function saveTunnelMode(mode: SplitTunnelMode, saved: (value: SplitTunnelMode) => void,
  expected?: EngineSnapshot): Promise<void> {
  const busy = () => isProbeCycleRunning() || isAutoTuneModalOpen();
  if (busy()) throw new Error('PROBE_BUSY');
  if (expected && (!runningPreset(expected) || !sameRun(await liveStatus(), expected))) throw new Error('ENGINE_CHANGED');
  if (busy()) throw new Error('PROBE_BUSY');
  const updated = await invoke<AppSettings>('set_split_tunnel_mode', { mode });
  if (updated?.split_tunnel_mode !== mode) throw new Error('MODE_UNCONFIRMED');
  saved(mode);
  if (expected && runningPreset(expected) && !busy()) await restartAfterSetting(expected);
}
