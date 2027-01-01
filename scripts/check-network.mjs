// Real frontend store with deferred IPC: no OS/network/settings changes.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import ts from 'typescript';

const code = ts.transpileModule(readFileSync(new URL('../src/utils/network.ts', import.meta.url), 'utf8'), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const calls = [];
const store = { exports: {} };
const visibility = new EventTarget();
visibility.hidden = true;
const intervals = new Map();
let nextTimer = 0;
vm.runInNewContext(code, {
  exports: store.exports,
  document: visibility,
  window: {
    setInterval(callback, ms) {
      assert.equal(ms, 30_000);
      intervals.set(++nextTimer, callback);
      return nextTimer;
    },
    clearInterval(id) { intervals.delete(id); },
  },
  require(name) {
    if (name === 'react') return { useSyncExternalStore() {} };
    if (name === '@tauri-apps/api/core') return { invoke: (command, args) => new Promise((resolve, reject) => calls.push({ command, args, resolve, reject })) };
    throw new Error(`Unexpected import ${name}`);
  },
});
const api = store.exports;
const original = { id: 'home', label: 'Home', economy_mode: 'auto', economy: false, preferred_strategy: 'orbit' };
const updated = { ...original, economy_mode: 'on', economy: true };

const first = api.readNetwork();
assert.equal(api.readNetwork(), first, 'concurrent reads share IPC');
const save = api.saveNetworkPreferences({ mode: 'on', networkId: 'home', label: null, forget: false });
assert.equal(api.readNetwork(), save, 'reads while saving await the new preferences');
assert.equal(calls.length, 2);
calls[0].resolve(original);
calls[1].resolve(updated);
assert.equal(await first, updated, 'a pre-save response cannot supply stale economy to callers');
assert.equal(await save, updated);
assert.equal(api.networkSnapshot(), updated);

const slow = api.readNetwork();
api.publishNetwork({ ...updated, id: 'hotspot' });
calls[2].resolve(original);
assert.equal((await slow).id, 'hotspot');
assert.equal(api.networkSnapshot().id, 'hotspot');

const failing = api.saveNetworkPreferences({ mode: 'off', networkId: 'hotspot', label: null, forget: false });
calls[3].reject(new Error('disk failed'));
await assert.rejects(failing, /disk failed/);
assert.equal(api.networkSnapshot().economy, true, 'failed saves do not pretend success');
const retry = api.readNetwork();
calls[4].resolve(updated);
assert.equal(await retry, updated, 'a failed write must not block future refreshes');
assert.deepEqual(Array.from(api.preferCandidate(['a', 'orbit', 'b'], updated)), ['orbit', 'a', 'b']);
assert.deepEqual(Array.from(api.preferCandidate(['a', 'b'], updated)), ['a', 'b']);
const perService = { ...updated, preferred_strategy: null, preferred_strategies: { youtube: 'a', discord: 'b' } };
assert.deepEqual(Array.from(api.preferCandidate(['orbit', 'a', 'b'], perService, 'youtube')), ['a', 'orbit', 'b']);
assert.deepEqual(Array.from(api.preferCandidate(['orbit', 'a', 'b'], perService, 'discord')), ['b', 'orbit', 'a']);
assert.deepEqual(Array.from(api.preferCandidate(['orbit', 'a', 'b'], perService, 'all')), ['orbit', 'a', 'b']);
assert.deepEqual(Array.from(api.preferCandidate(['a', 'orbit', 'b'], updated, 'discord')), ['orbit', 'a', 'b'], 'legacy full successes work for each goal');

const beforeWatch = calls.length;
const stopWatching = api.watchVisibleNetwork();
assert.equal(intervals.size, 0, 'no periodic UI work at tray startup');
assert.equal(calls.length, beforeWatch);
function show(visible) {
  visibility.hidden = !visible;
  visibility.dispatchEvent(new Event('visibilitychange'));
}
show(true);
show(true);
assert.equal(intervals.size, 1, 'only one timer after repeated visibility events');
assert.equal(calls.length, beforeWatch + 1, 'immediate refresh shares pending IPC');
const tick = [...intervals.values()][0];
show(false);
assert.equal(intervals.size, 0);
calls.at(-1).resolve(updated);
await new Promise(resolve => setImmediate(resolve));
tick();
assert.equal(calls.length, beforeWatch + 1, 'a queued callback skips hidden UI');
show(true);
assert.equal(calls.length, beforeWatch + 2, 'refresh immediately on return');
calls.at(-1).resolve(original);
await new Promise(resolve => setImmediate(resolve));
stopWatching();
show(false);
show(true);
assert.equal(intervals.size, 0, 'unmount removes the timer and the listener');
assert.equal(calls.length, beforeWatch + 2);

// Run the actual watchdog hook against a fake timer and a changing route.
// No Tauri, OS networking, actual timers or engine operations are involved.
const hook = ts.transpileModule(readFileSync(new URL('../src/utils/useWatchdog.ts', import.meta.url), 'utf8'), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
async function watchdog(routes, rateLimited = false) {
  const events = [];
  const run = { state: 'running', active_strategy: 'a', pid: 1, engine_revision: 1 };
  const exports = {};
  let timer;
  const no = () => false;
  const imports = {
    react: { useEffect: callback => callback(), useRef: current => ({ current }) },
    '../i18n': { useI18n: () => ({ t: {} }) },
    '../components/DiagnosticsCard': { AUTO_TUNE_CANDIDATES: ['a', 'b'] },
    './notify': { notifyUser: no }, './error': { formatErrorMessage: String },
    './network': { readNetwork: async () => {
      const tunnel_route = routes.shift();
      assert.equal(typeof tunnel_route, 'boolean');
      return { ...original, tunnel_route };
    } },
    '@tauri-apps/api/core': { invoke: async command => {
      events.push(command);
      return { youtube: { status: 'blocked', http_status: rateLimited ? 429 : null }, discord: { status: 'operational' } };
    } },
    './watchdog': {
      isAutoTuneModalOpen: no, isComparisonOpen: no, isClassifierModalOpen: no, isProbeCycleRunning: no,
      runningPreset: () => true, sameRun: () => true, liveStatus: async () => run, degradedServices: () => ['youtube'],
      runHeadlessAutoTune: async () => {
        events.push('tune');
        return { results: [{ strategy_id: 'b' }], restore: { state: 'restored', run } };
      },
      pickWinner: rows => rows[0], ytDiscScore: () => 2, probeYtDiscScore: () => 4,
    },
  };
  vm.runInNewContext(hook, { exports, require: name => imports[name], window: { setInterval: callback => { timer = callback; } },
    console: { warn: () => events.push('error'), error: () => events.push('error') } });
  exports.useWatchdog({ enabled: true, intervalMinutes: 15, networkId: 'home', strategies: [], onApplyStrategy: async () => events.push('apply') });
  await new Promise(resolve => setImmediate(resolve));
  timer();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(routes.length, 0);
  return events;
}
assert.deepEqual(await watchdog([true, true]), []);
assert.deepEqual(await watchdog([false, false], true), ['refresh_probes', 'refresh_probes']);
assert.deepEqual(await watchdog([false, false, true]), ['refresh_probes', 'refresh_probes']);
assert.deepEqual(await watchdog([false, false, false, true]), ['refresh_probes', 'refresh_probes', 'tune']);
assert.deepEqual(await watchdog([false, false, false, false]), ['refresh_probes', 'refresh_probes', 'tune', 'apply']);

// Exercise the card without starting warp-cli. Only a disconnected client
// with a clear route check may offer Connect; a pending action is read-only.
const card = ts.transpileModule(readFileSync(new URL('../src/components/WarpCard.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;
function warpButtons(status) {
  const exports = {};
  const buttonTexts = [];
  const jsx = (type, props) => {
    if (type === 'button') buttonTexts.push(...[props.children].flat().filter(child => typeof child === 'string'));
    return null;
  };
  const imports = {
    'react/jsx-runtime': { jsx, jsxs: jsx },
    react: { useState: value => [value === 'unknown' ? status : value], useEffect() {}, useRef: current => ({ current }) },
    '../i18n': { useI18n: () => ({ t: { appSplit: {}, warp: { connect: 'connect', disconnect: 'disconnect', install: 'install' } } }) },
    '../utils/network': { useNetwork: () => ({ tunnel_route: status === 'conflict' }) },
  };
  vm.runInNewContext(card, { exports, require: name => imports[name] ?? {} });
  exports.WarpCard();
  return buttonTexts;
}
for (const status of ['unknown', 'conflict', 'unchecked', 'pending']) assert.deepEqual(warpButtons(status), []);
for (const status of ['connected', 'dnsonly', 'unverified']) assert.deepEqual(warpButtons(status), ['disconnect']);
assert.deepEqual(warpButtons('disconnected'), ['connect']);
assert.deepEqual(warpButtons('missing'), ['install']);
console.log('PASS network store, candidate order, VPN changes during watchdog checks and WARP controls');
