import type { LogEntry } from '../types';

// The bridge keeps its original severity when the supervisor forwards it.
export function isTelegramLog(log: LogEntry) {
  return log.level === 'tgproxy' || log.message.startsWith('[tg-bridge]');
}
