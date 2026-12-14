import type { LogEntry } from '../types';

export const formatLogTime = (epochSeconds: number) =>
  new Date(epochSeconds * 1000).toTimeString().slice(0, 8);

// Both viewers copy the full buffer, regardless of the filter or visible rows.
export const formatLogsForClipboard = (logs: LogEntry[]) => logs.map(log =>
  `[${formatLogTime(log.timestamp)}] [${log.level.toUpperCase()}] ${sanitizeDiagnosticLog(log.message)}`
).join('\n');

/** Apply the same conservative redaction as the exported diagnostic bundle. */
export function sanitizeDiagnosticLog(message: string): string {
  // Truncation can leave only part of a key, below the normal match length.
  if (message.endsWith(' … [truncated]')) return '[redacted]';
  const lower = message.toLowerCase();
  if (lower.includes('bypass parameters:') || lower.includes('tg://') ||
      /(?:secret|token|api_key|api-key|password)=|authorization:|bearer\s/i.test(message) ||
      /(?:^|[^a-f0-9])[a-f0-9]{32,}(?:$|[^a-f0-9])/i.test(message)) {
    return '[redacted]';
  }

  const line = message.replace(/[\r\n]/g, ' ');
  const path = /[a-z]:(?!\/\/)[\\/]|\\\\|\/(?:home|Users)\//i.exec(line);
  return path ? `${line.slice(0, path.index)}[path]` : line;
}
