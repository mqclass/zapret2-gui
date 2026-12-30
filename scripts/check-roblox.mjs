// Offline tests only. No live Roblox calls and no local profile reads.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import ts from 'typescript';
import { diagnoseRoblox, formatRobloxReport, probeRobloxEndpoint, ROBLOX_ENDPOINTS } from './roblox-diagnostics.mjs';

let passed = 0;
async function check(name, action) {
  await action();
  console.log('PASS Roblox:', name);
  passed++;
}
const html = '<!doctype html><title>Roblox: Play</title><meta property="og:site_name" content="Roblox"><meta name="page-meta" data-internal-page-name="Landing"><script>const captcha = true;</script>';
const client = JSON.stringify({ version: '0.751.0.7511608', clientVersionUpload: 'version-dad5a61e875c45b3' });
const manifest = 'version-6552be68b05d41a5';
const bodies = [html, client, manifest];
const types = ['text/html', 'application/json', 'text/plain'];
const probe = (index, body = bodies[index], type = types[index], status = 200) => probeRobloxEndpoint(ROBLOX_ENDPOINTS[index], {
  fetchImpl: async () => new Response(body, { status, headers: { 'content-type': type } }),
});

await check('valid page, metadata and manifest; captcha scripts are not a block page', async () => {
  for (let i = 0; i < 3; i++) assert.equal((await probe(i)).status, 'received');
});
await check('HTTP 200 portal, challenge and JSON errors are not successes', async () => {
  for (const body of ['<title>Sign in to Wi-Fi</title>', html.replace('Roblox: Play', 'Roblox: Verify you are human'), '<title>Roblox</title>']) {
    assert.equal((await probe(0, body)).status, 'unexpected_content');
  }
  for (const body of ['{}', 'null', '[]', '{', JSON.stringify({ version: 'ok', clientVersionUpload: manifest })]) {
    assert.equal((await probe(1, body)).status, 'unexpected_content');
  }
  assert.equal((await probe(2, '<html>version-6552be68b05d41a5</html>')).status, 'unexpected_content');
});
await check('wrong content types and incomplete JSON are rejected', async () => {
  for (let i = 0; i < 3; i++) assert.equal((await probe(i, bodies[i], 'application/octet-stream')).status, 'unexpected_content');
  assert.equal((await probe(1, client.slice(0, -1))).status, 'unexpected_content');
  assert.equal((await probe(1, client, 'Application/JSON; charset=utf-8')).status, 'received');
});
await check('small object limits reject oversized data', async () => {
  for (const i of [1, 2]) assert.equal((await probe(i, bodies[i] + ' '.repeat(ROBLOX_ENDPOINTS[i].maxBytes))).status, 'too_large');
});
await check('HTML prefix is bounded and its stream is cancelled', async () => {
  let cancelled = false;
  const stream = new ReadableStream({
    start(controller) { controller.enqueue(new TextEncoder().encode(html + ' '.repeat(200000))); },
    cancel() { cancelled = true; },
  });
  const result = await probeRobloxEndpoint(ROBLOX_ENDPOINTS[0], { fetchImpl: async () => new Response(stream, { headers: { 'content-type': 'text/html' } }) });
  assert.equal(result.status, 'received');
  assert(cancelled);
});
await check('redirects and HTTP failures never become successes', async () => {
  for (const code of [301, 302, 307, 308]) assert.equal((await probe(0, '', 'text/html', code)).status, 'redirect');
  for (const code of [401, 403, 404, 500, 503]) assert.equal((await probe(0, html, 'text/html', code)).status, 'http_error');
});
await check('timeout and network errors are distinct and do not expose messages', async () => {
  for (const [name, status] of [['TimeoutError', 'timeout'], ['AbortError', 'timeout'], ['TypeError', 'network_error']]) {
    const result = await probeRobloxEndpoint(ROBLOX_ENDPOINTS[0], { fetchImpl: async () => { const error = new Error('private-token-and-user-path'); error.name = name; throw error; } });
    assert.equal(result.status, status);
    assert(!JSON.stringify(result).includes('private-token'));
    assert.equal(result.http_status, null);
  }
});
await check('body read failures do not pass on matching partial content', async () => {
  const stream = new ReadableStream({ start(controller) { controller.error(new TypeError('private-error')); } });
  const result = await probeRobloxEndpoint(ROBLOX_ENDPOINTS[1], { fetchImpl: async () => new Response(stream, { headers: { 'content-type': 'application/json' } }) });
  assert.equal(result.status, 'network_error');
  assert.equal(result.http_status, 200);
});
await check('only fixed HTTPS endpoints; no credentials or redirects', async () => {
  await assert.rejects(() => probeRobloxEndpoint({ ...ROBLOX_ENDPOINTS[0], url: 'https://example.com/' }), /Unknown/);
  for (const timeoutMs of [0, -1, 30001, NaN, '8000']) await assert.rejects(() => probeRobloxEndpoint(ROBLOX_ENDPOINTS[0], { timeoutMs }), /timeout/);
  await probeRobloxEndpoint(ROBLOX_ENDPOINTS[0], { fetchImpl: async (url, options) => {
    assert.equal(url, 'https://www.roblox.com/');
    assert.equal(options.credentials, 'omit');
    assert.equal(options.redirect, 'manual');
    assert.equal(options.cache, 'no-store');
    assert(options.signal instanceof AbortSignal);
    assert.deepEqual(Object.keys(options.headers), ['Accept']);
    return new Response(html, { headers: { 'content-type': 'text/html' } });
  } });
});
await check('six bounded attempts; no claims about UDP, login or FPS', async () => {
  let calls = 0;
  const report = await diagnoseRoblox({ fetchImpl: async url => {
    calls++;
    const index = ROBLOX_ENDPOINTS.findIndex(endpoint => endpoint.url === url);
    return new Response(bodies[index], { headers: { 'content-type': types[index] } });
  } });
  assert.equal(calls, 6);
  assert(report.endpoints.every(endpoint => endpoint.attempts.length === 2 && endpoint.attempts.every(attempt => attempt.status === 'received')));
  assert.equal(report.game_udp, 'not_tested');
  assert.equal(report.login, 'not_tested');
  assert.equal(report.fps, 'not_tested');
  assert.equal(report.route, 'current_connection_unverified');
  const text = formatRobloxReport(report);
  assert(text.includes('не к загрузке карты'));
  assert(text.includes('FPS не проверялись'));
  assert(!JSON.stringify(report).includes('dad5a61e875c45b3'));
});
await check('429 in either round stops all further requests', async () => {
  for (const stopAt of [1, 2, 3, 6]) {
    let calls = 0;
    const report = await diagnoseRoblox({ fetchImpl: async url => {
      const index = ROBLOX_ENDPOINTS.findIndex(endpoint => endpoint.url === url);
      return ++calls === stopAt ? new Response('private-limit-body', { status: 429 })
        : new Response(bodies[index], { headers: { 'content-type': types[index] } });
    } });
    assert.equal(calls, stopAt);
    assert(report.stopped_on_rate_limit);
    assert(formatRobloxReport(report).includes('дальнейшие запросы остановлены'));
    assert(!JSON.stringify(report).includes('private-limit-body'));
  }
});

const compile = path => ts.transpileModule(readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8'), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;
function frontend({ busy = false, comparison = false } = {}) {
  const exports = {}, calls = [], flags = [];
  let running = false;
  let resolve, reject;
  vm.runInNewContext(compile('utils/roblox.ts'), { exports, require(name) {
    if (name === '@tauri-apps/api/core') return { invoke: command => { calls.push(command); return new Promise((yes, no) => { resolve = yes; reject = no; }); } };
    if (name === './profileComparison') return { comparisonBusy: () => busy || running };
    if (name === './watchdog') return { isComparisonOpen: () => comparison, setProbeCycleRunning: value => { running = value; flags.push(value); } };
    throw Error(`Unexpected import ${name}`);
  } });
  return { api: exports, calls, flags, resolve: value => resolve(value), reject: value => reject(value) };
}
function locale(language) {
  const exports = {};
  vm.runInNewContext(compile(`i18n/${language}.ts`), { exports });
  return exports[language];
}

await check('frontend imports are inert; one click invokes only read-only IPC', async () => {
  const f = frontend();
  assert.deepEqual(f.calls, []);
  const pending = f.api.checkRoblox();
  assert.deepEqual(f.calls, ['check_roblox']);
  assert.deepEqual(f.flags, [true]);
  await assert.rejects(() => f.api.checkRoblox(), /PROBE_BUSY/);
  assert.equal(f.calls.length, 1);
  f.resolve({ endpoints: [] });
  await pending;
  assert.deepEqual(f.flags, [true, false]);
});
await check('busy tuning/comparison blocks Roblox without changing the engine', async () => {
  for (const options of [{ busy: true }, { comparison: true }]) {
    const f = frontend(options);
    await assert.rejects(() => f.api.checkRoblox(), /PROBE_BUSY/);
    assert.deepEqual(f.calls, []);
    assert.deepEqual(f.flags, []);
  }
});
await check('failed IPC always releases the shared probe flag', async () => {
  const f = frontend();
  const pending = f.api.checkRoblox();
  f.reject(new Error('ROBLOX_CONTEXT_CHANGED'));
  await assert.rejects(pending, /ROBLOX_CONTEXT_CHANGED/);
  assert.deepEqual(f.flags, [true, false]);
  assert.deepEqual(f.calls, ['check_roblox']);
});
await check('copied reports use only allowlisted labels and numbers in all languages', () => {
  const f = frontend();
  const report = { schema_version: 1, scope: 'private-scope', checked_at: 1, game_udp: 'private-game', login: 'private-login', fps: 'private-fps',
    stopped_on_rate_limit: true, account: 'private-account', endpoints: [
      { id: 'site', host: 'private-host', attempts: [{ status: 'received', http_status: 200, elapsed_ms: 42, body: 'private-token' }] },
      { id: 'client', attempts: [{ status: 'private-error', http_status: 'private-code', elapsed_ms: NaN }] },
      { id: 'private-endpoint', attempts: [] },
    ] };
  for (const language of ['ru', 'en', 'uk']) {
    const t = locale(language);
    const text = f.api.robloxReportText(report, t);
    assert(text.includes(t.roblox.unmeasured));
    assert(text.includes(t.roblox.route));
    assert(text.includes(t.roblox.rateLimit));
    assert(text.includes('HTTP 200'));
    assert(text.includes(t.roblox.notChecked));
    assert(!text.includes('private-'));
    assert(!text.includes('NaN'));
  }
});
await check('rendering the panel never starts IPC and always shows scope limits', () => {
  for (const language of ['ru', 'en', 'uk']) {
    const t = locale(language);
    const exports = {}, strings = [];
    const jsx = (type, props) => { strings.push(...[props.children].flat().filter(value => typeof value === 'string')); return null; };
    const imports = {
      react: { useEffect: effect => { effect(); }, useId: () => 'roblox-title', useRef: current => ({ current }), useState: value => [value, () => {}] },
      'react/jsx-runtime': { jsx, jsxs: jsx }, 'lucide-react': {},
      '../i18n': { useI18n: () => ({ t }) }, '../utils/roblox': { checkRoblox: () => { throw Error('Unexpected automatic IPC'); } }, './ReportCopy': {},
    };
    vm.runInNewContext(compile('components/RobloxDiagnostics.tsx'), { exports, require: name => imports[name] });
    exports.RobloxDiagnostics();
    assert(strings.includes(t.roblox.unmeasured));
    assert(strings.includes(t.roblox.safe));
  }
});
console.log(`${passed} Roblox diagnostic checks passed (offline)`);
