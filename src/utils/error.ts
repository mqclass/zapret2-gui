import type { Translations } from '../i18n/types';

/** Keep raw service errors for diagnostics, outside the profile dialogs. */
export function profileCheckError(err: unknown, t: Translations): string {
  const message = formatErrorMessage(err);
  const { diagnostics } = t;
  if (message.includes('SVC_UNREACHABLE')) return diagnostics.serviceUnavailable;
  if (message.includes('ADMIN_REQUIRED')) return t.adminGate.message;
  if (message.startsWith('NETWORK_')) return t.network.changed;
  switch (message) {
    case 'ENGINE_DLL_INIT_FAILED': return t.controls.dllInitFailed;
    case 'STOP_UNCONFIRMED': return t.controls.stopUnconfirmed;
    case 'ENGINE_CHANGED': return diagnostics.comparison.changed;
    case 'APPLY_UNCONFIRMED': return diagnostics.comparison.unconfirmed;
    case 'MODE_UNCONFIRMED': return t.splitTunnel.saveError;
    case 'PROBE_BUSY': return diagnostics.autoTuneBusy;
    case 'PROBE_RATE_LIMITED': return diagnostics.probeRateLimited;
    case 'VIDEO_BUSY': return t.speedtest.busy;
    case 'VIDEO_CONTEXT_CHANGED': return t.speedtest.contextChanged;
    case 'PROBE_ENGINE_EXITED': return diagnostics.autoTuneEngineExited;
    case 'RESTORE_FAILED': return diagnostics.autoTuneRestoreFailed;
    default: return message;
  }
}

export function formatErrorMessage(err: unknown): string {
  if (typeof err === "string") return err;
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "object" && err !== null) {
    if ("message" in err && typeof err.message === "string" && err.message) {
      return err.message;
    }
    try {
      const str = JSON.stringify(err);
      if (str && str !== "{}") return str;
    } catch {
      // ignore serialization error
    }
  }
  return String(err || "Неизвестная ошибка выполнения");
}
