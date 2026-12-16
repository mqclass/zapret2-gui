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
vm.runInNewContext(code, {
  exports: store.exports,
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
console.log('PASS network store: concurrent reads, save races, late responses, failure/retry and candidate order');
