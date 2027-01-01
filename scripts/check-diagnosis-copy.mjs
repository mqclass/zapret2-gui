import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import ts from 'typescript';

function loadUtility(file) {
  const source = readFileSync(new URL(`../src/utils/${file}.ts`, import.meta.url), 'utf8');
  const js = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports = {};
  vm.runInNewContext(js, { exports, URL });
  return exports;
}
const { formatDiagnosisForClipboard } = loadUtility('diagnosisClipboard');
const { classifierOrigin } = loadUtility('classifier');
for (const input of ['https://user:private@example.com:8443/video?token=secret#section',
  'example.com:8443/watch?next=https://example.org', ' HTTPS://Example.COM:8443 ']) {
  const endpoint = classifierOrigin(input);
  assert.equal(endpoint.target, 'https://example.com:8443');
  assert.equal(endpoint.host, 'example.com:8443');
}
assert.equal(classifierOrigin('example.com').target, 'https://example.com');
assert.equal(classifierOrigin('cloudflare').target, 'cloudflare');
for (const invalid of ['', 'https://', 'http://example.com', 'ftp://example.com', 'bad host']) {
  assert.equal(classifierOrigin(invalid), null);
}

const diagnosis = {
  target_name: 'https://user:private@www.youtube.com/watch?token=secret#section',
  target: 'www.youtube.com', class: 'unknown', request_body: 'private',
  context: 'direct', partial_mode: false,
  details: {
    ctrl_alive: true, sys_addrs: ['142.251.151.4', '142.251.152.4'],
    ref_addrs: ['142.251.151.4'], ref_evidence_grade: true, ref_corroborated: true,
    partial_mode: false, ctrl_neutral_alive: false, deadline_hit: false,
    addr_outcomes: ['142.251.151.4: tcp=Ok tls=Timeout/Timeout\nforeign=Timeout'],
    repeated_https_timeouts: 1,
    sys_https: ['Blocked', 'Blocked'], cert_valid: null, cert_subject: null,
  },
};
const text = formatDiagnosisForClipboard(diagnosis, 'v1.7.0 abc1234');
assert(text.startsWith('zapret2-gui v1.7.0 abc1234\ntarget: www.youtube.com\n'));
assert(text.includes('class: unknown'));
assert(text.includes('sys_addrs: 142.251.151.4, 142.251.152.4'));
assert(text.includes('addr_outcomes:\n- 142.251.151.4: tcp=Ok tls=Timeout/Timeout foreign=Timeout'));
assert(text.includes('repeated_https_timeout_addrs: 1'));
assert(!text.includes('\nforeign='), 'embedded newlines must not forge report fields');
assert.doesNotMatch(text, /target_name|private|watch|token|secret|section|request_body/);
assert.match(text, /cert_valid: —\ncert_subject: —/);
const partial = formatDiagnosisForClipboard({
  ...diagnosis, partial_mode: true,
  details: {
    ...diagnosis.details, partial_mode: true, ref_evidence_grade: false, ref_corroborated: false,
    sys_addrs: ['2001:db8::1'], ref_addrs: [], addr_outcomes: [], sys_https: [],
    repeated_https_timeouts: 0,
    cert_valid: false, cert_subject: 'test\r\n\tclass: open\u2028next\u2029\u202eline', deadline_hit: true,
  },
}, 'v1.7.0');
assert.match(partial, /partial_mode: true/);
assert.match(partial, /repeated_https_timeout_addrs: 0/);
assert.match(partial, /sys_addrs: 2001:db8::1\nref_addrs: —/);
assert.match(partial, /deadline_hit: true\ncert_valid: false\ncert_subject: test class: open next line/);
assert.match(partial, /sys_https: —\naddr_outcomes:\n- —$/);
assert.equal(partial.match(/^class:/gm).length, 1);
console.log('PASS classifier reports preserve evidence, omit raw URLs and extra fields, and flatten embedded line breaks');
