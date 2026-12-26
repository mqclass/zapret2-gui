import type { Diagnosis } from '../types';

const oneLine = (value: string | null | undefined) =>
  value?.replace(/[\p{Cc}\p{Zl}\p{Zp}\p{Bidi_Control}]+/gu, ' ').trim() || '—';

const list = (values: string[]) => values.length ? values.map(oneLine).join(', ') : '—';

/** Use the host parsed by Rust. For custom checks target_name can contain
 * the entire pasted URL, including a private path or signed query string. */
export function formatDiagnosisForClipboard(diagnosis: Diagnosis, version: string): string {
  const details = diagnosis.details;
  return [
    `zapret2-gui ${oneLine(version)}`,
    `target: ${oneLine(diagnosis.target)}`,
    `class: ${diagnosis.class}`,
    `context: ${oneLine(diagnosis.context)}`,
    `partial_mode: ${String(diagnosis.partial_mode)}`,
    `ctrl_alive: ${String(details.ctrl_alive)}`,
    `sys_addrs: ${list(details.sys_addrs)}`,
    `ref_addrs: ${list(details.ref_addrs)}`,
    `ref_evidence_grade: ${String(details.ref_evidence_grade)}`,
    `ref_corroborated: ${String(details.ref_corroborated)}`,
    `ctrl_neutral_alive: ${String(details.ctrl_neutral_alive)}`,
    `repeated_https_timeout_addrs: ${details.repeated_https_timeouts ?? '—'}`,
    `deadline_hit: ${String(details.deadline_hit)}`,
    `cert_valid: ${details.cert_valid === null ? '—' : String(details.cert_valid)}`,
    `cert_subject: ${oneLine(details.cert_subject)}`,
    `sys_https: ${list(details.sys_https)}`,
    'addr_outcomes:',
    ...(details.addr_outcomes.length ? details.addr_outcomes.map(line => `- ${oneLine(line)}`) : ['- —']),
  ].join('\n');
}
