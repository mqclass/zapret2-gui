// Exercise the production helpers against an isolated IPC model. No native
// commands, network traffic, settings writes or changes to the real engine.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import ts from 'typescript';

const compile = file => ts.transpileModule(readFileSync(new URL(`../src/utils/${file}.ts`, import.meta.url), 'utf8'), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const code = Object.fromEntries(['error', 'watchdog', 'profileComparison', 'engineActions'].map(name => [name, compile(name)]));

function fixture({ stop = 'ok', start = 'ok', onRead, onStop, onStart, onSave, onInstall } = {}) {
  let state = { state: 'running', pid: 52, active_strategy: 'preset', active_custom_args: false, engine_revision: 7 };
  const expected = { ...state };
  let reads = 0, fresh = true, unavailable = false;
  const calls = [], applied = [];
  const snapshot = () => ({ ...state });
  const manual = id => {
    state = { ...state, engine_revision: state.engine_revision + 1, state: id ? 'running' : 'stopped',
      active_strategy: id, pid: id ? (state.pid ?? 52) + 1 : null };
  };
  const controls = { manual, set: values => { state = { ...state, ...values }; },
    offline: () => { unavailable = true; }, stale: () => { fresh = false; } };
  const verify = expected => {
    if (expected && Object.keys(state).some(key => state[key] !== expected[key])) throw new Error('ENGINE_CHANGED');
  };
  const invoke = async (command, args) => {
    if (command === 'get_supervisor_status') {
      await onRead?.(++reads, controls);
      if (unavailable) throw new Error('SVC_UNREACHABLE');
      return { supervisor: snapshot(), engine_revision: state.engine_revision, supervisor_fresh: fresh };
    }
    calls.push(command);
    if (command === 'install_update') {
      assert.equal(args.expected.state, 'stopped');
      await onInstall?.(controls, args);
      verify(args.expected);
      throw new Error('UPDATE_PACKAGE_INCOMPLETE');
    }
    if (command === 'set_split_tunnel_mode') {
      return onSave ? onSave(controls) : { split_tunnel_mode: args.mode };
    }
    if (command === 'stop_supervisor') {
      await onStop?.(controls);
      verify(args?.expected);
      if (!args?.expected) state.engine_revision++;
      if (stop === 'failed') throw new Error('stop failed');
      if (stop === 'ignored') return;
      applied.push(command);
      state = { ...state, state: 'stopped', pid: null, active_strategy: null };
      if (stop === 'offline') unavailable = true;
      if (stop === 'lostReply') throw new Error('response lost');
      return;
    }
    if (command === 'start_supervisor') {
      await onStart?.(controls);
      if (calls.includes('stop_supervisor')) assert(args?.expected, 'a settings restart must carry its confirmed stop');
      verify(args.expected);
      if (!args?.expected) state.engine_revision++;
      if (start === 'failed') throw new Error('start failed');
      if (start === 'dll') throw new Error('ENGINE_DLL_INIT_FAILED');
      if (start !== 'ignored') {
        applied.push(command);
        state = { ...state, state: 'running', pid: 53, active_strategy: args.strategyId ?? 'preset', active_custom_args: !!args.customArgs };
      }
      return;
    }
    throw new Error(`Unexpected IPC ${command}`);
  };
  const loaded = {};
  function load(name) {
    if (loaded[name]) return loaded[name];
    const exports = loaded[name] = {};
    vm.runInNewContext(code[name], { exports, setTimeout, require(path) {
      if (path === '@tauri-apps/api/core') return { invoke };
      if (path === './network') return { readNetwork: () => { throw new Error('Unexpected network read'); } };
      const dependency = path.replace('./', '');
      if (dependency in code) return load(dependency);
      throw new Error(`Unexpected import ${path}`);
    } });
    return exports;
  }
  return { api: load('engineActions'), watchdog: load('watchdog'), expected, snapshot, calls, applied, ...controls };
}

let count = 0;
async function check(name, action) {
  await action();
  count++;
  console.log(`PASS ${name}`);
}

await check('losing the service during a transition releases the UI without claiming the engine stopped', () => {
  const f = fixture();
  for (const state of ['starting', 'stopping', 'running', 'stopped']) {
    const stale = f.api.displayEngine({ ...f.expected, state }, false);
    assert.equal(stale.state, 'error');
    assert.equal(stale.last_engine_error, 'service_unavailable');
    assert.equal(stale.pid, null);
    assert.equal(stale.active_strategy, null);
  }
  assert.equal(f.api.displayEngine(null, false).state, 'error');
  assert.equal(f.api.displayEngine({ ...f.expected, state: 'stopped', pid: null }, true).state, 'stopped');
  assert.equal(f.api.displayEngine(f.expected, true).pid, 52);
  assert.deepEqual(f.calls, []);
});
await check('manual launch confirms the selected profile or the default before success', async () => {
  for (const id of ['other', null]) {
    const f = fixture();
    const current = await f.api.startAndConfirm(id);
    assert.equal(current.active_strategy, id ?? 'preset');
    assert.equal(current.engine_revision, 8);
    assert.deepEqual(f.calls, ['start_supervisor']);
  }
});
await check('a pending child exiting during startup never confirms the launch', async () => {
  const f = fixture({ onRead: (n, c) => c.set(n === 1 ? { capture_state: 'pending', uptime_secs: 0 }
    : { state: 'stopped', pid: null, active_strategy: null, capture_state: null }) });
  await assert.rejects(f.api.startAndConfirm('other'), /APPLY_UNCONFIRMED/);
  assert.deepEqual(f.calls, ['start_supervisor']);
});
await check('pending capture becomes ready without a second launch', async () => {
  let reads;
  const f = fixture({ onRead: (n, c) => { reads = n; c.set({ capture_state: n === 1 ? 'pending' : 'ready', uptime_secs: 0 }); } });
  assert.equal((await f.api.startAndConfirm('other')).pid, 53);
  assert.equal(reads, 2);
  assert.deepEqual(f.calls, ['start_supervisor']);
});
await check('a DLL error cannot cause a second GUI start', async () => {
  const f = fixture({ start: 'dll' });
  await assert.rejects(f.api.startAndConfirm('other'), /ENGINE_DLL_INIT_FAILED/);
  assert.equal(f.snapshot().active_strategy, 'preset');
  assert.deepEqual(f.calls, ['start_supervisor']);
});
await check('positive start replies require the right live process and profile', async () => {
  for (const onRead of [(_, c) => c.offline(), (_, c) => c.set({ pid: null }), (_, c) => c.set({ active_custom_args: true }),
    (_, c) => c.manual('manual'), (_, c) => c.stale()]) {
    const f = fixture({ onRead });
    await assert.rejects(f.api.startAndConfirm('other'), /APPLY_UNCONFIRMED/);
    assert.deepEqual(f.calls, ['start_supervisor']);
  }
  await assert.rejects(fixture({ start: 'ignored' }).api.startAndConfirm('other'), /APPLY_UNCONFIRMED/);
});
await check('one-off arguments require an actual custom run', async () => {
  const f = fixture();
  assert.equal((await f.api.startAndConfirm('preset', undefined, ['example'])).active_custom_args, true);
  await assert.rejects(fixture({ start: 'ignored' }).api.startAndConfirm('preset', undefined, ['example']), /APPLY_UNCONFIRMED/);
});
await check('manual stop confirms the live stopped state', async () => {
  const f = fixture();
  const stopped = await f.api.stopAndConfirm();
  assert.equal(stopped.state, 'stopped');
  assert.equal(stopped.engine_revision, 8);
  assert.deepEqual(f.calls, ['stop_supervisor']);
});
await check('a successful reply without a stop cannot claim success', async () => {
  const f = fixture({ stop: 'ignored' });
  await assert.rejects(f.api.stopAndConfirm(), /STOP_UNCONFIRMED/);
  assert.equal(f.snapshot().state, 'running');
  assert.deepEqual(f.calls, ['stop_supervisor']);
});
await check('a failed stop preserves the running state and the service error', async () => {
  const f = fixture({ stop: 'failed' });
  await assert.rejects(f.api.stopAndConfirm(), /stop failed/);
  assert.equal(f.snapshot().state, 'running');
  assert.deepEqual(f.applied, []);
});
await check('a lost stop reply is confirmed without repeating the request', async () => {
  const f = fixture({ stop: 'lostReply' });
  assert.equal((await f.api.stopAndConfirm()).state, 'stopped');
  assert.deepEqual(f.calls, ['stop_supervisor']);
});
await check('an unavailable service cannot confirm a stop', async () => {
  const f = fixture({ stop: 'offline' });
  await assert.rejects(f.api.stopAndConfirm(), /STOP_UNCONFIRMED/);
  assert.deepEqual(f.calls, ['stop_supervisor']);
});
await check('cached stopped status cannot confirm a stop', async () => {
  const f = fixture({ onRead: (_, c) => c.stale() });
  await assert.rejects(f.api.stopAndConfirm(), /STOP_UNCONFIRMED/);
  assert.deepEqual(f.calls, ['stop_supervisor']);
});
await check('settings restart uses guarded stop and start for the captured profile', async () => {
  const f = fixture();
  await f.api.restartAfterSetting(f.expected);
  assert.deepEqual(f.applied, ['stop_supervisor', 'start_supervisor']);
  assert.equal(f.snapshot().active_strategy, 'preset');
  assert.equal(f.snapshot().engine_revision, 7);
  assert.equal(f.snapshot().pid, 53);
});
await check('a manual action while saving settings prevents automatic restart', async () => {
  for (const id of ['other', 'preset', null]) {
    const f = fixture();
    f.manual(id);
    await f.api.restartAfterSetting(f.expected);
    assert.deepEqual(f.calls, []);
    assert.equal(f.snapshot().active_strategy, id);
  }
});
await check('a replaced process or custom run is never restarted using old settings context', async () => {
  for (const changed of [{ pid: 53 }, { active_custom_args: true }]) {
    const f = fixture();
    f.set(changed);
    await f.api.restartAfterSetting(f.expected);
    assert.deepEqual(f.calls, []);
  }
});
await check('manual stop just before guarded stop takes priority', async () => {
  const f = fixture({ onStop: c => c.manual(null) });
  await f.api.restartAfterSetting(f.expected);
  assert.deepEqual(f.applied, []);
  assert.equal(f.snapshot().state, 'stopped');
});
await check('manual start between stop and restart is never overwritten', async () => {
  const f = fixture({ onStart: c => c.manual('manual') });
  await f.api.restartAfterSetting(f.expected);
  assert.deepEqual(f.applied, ['stop_supervisor']);
  assert.equal(f.snapshot().active_strategy, 'manual');
});
await check('unconfirmed or failed stop never leads to a settings restart', async () => {
  for (const [stop, error] of [['ignored', /STOP_UNCONFIRMED/], ['failed', /stop failed/], ['offline', /STOP_UNCONFIRMED/]]) {
    const f = fixture({ stop });
    await assert.rejects(f.api.restartAfterSetting(f.expected), error);
    assert.deepEqual(f.calls, ['stop_supervisor']);
  }
});
await check('settings restart recovers a lost stop response without a second stop', async () => {
  const f = fixture({ stop: 'lostReply' });
  await f.api.restartAfterSetting(f.expected);
  assert.deepEqual(f.calls, ['stop_supervisor', 'start_supervisor']);
});
await check('settings start also requires a fresh confirmation', async () => {
  const f = fixture({ start: 'ignored' });
  await assert.rejects(f.api.restartAfterSetting(f.expected), /APPLY_UNCONFIRMED/);
  assert.equal(f.snapshot().state, 'stopped');
});
await check('a manual stop after automatic start remains stopped', async () => {
  const f = fixture({ onRead: (n, c) => { if (n === 3) c.manual(null); } });
  await f.api.restartAfterSetting(f.expected);
  assert.equal(f.snapshot().state, 'stopped');
  assert.deepEqual(f.calls, ['stop_supervisor', 'start_supervisor']);
});

await check('only a running preset with a reported mode gets an active badge', () => {
  const { api, expected } = fixture();
  for (const mode of ['game_mode', 'strict', 'full']) {
    const status = { ...expected, split_tunnel_applied_mode: mode };
    assert.equal(api.appliedTunnelMode(api.displayEngine(status, true)), mode);
    assert.equal(api.appliedTunnelMode(api.displayEngine(status, false)), null);
    assert.equal(api.appliedTunnelMode({ ...status, active_custom_args: true }), null);
    assert.equal(api.appliedTunnelMode({ ...status, state: 'stopped' }), null);
  }
  assert.equal(api.appliedTunnelMode(expected), null);
  assert.equal(api.appliedTunnelMode({ ...expected, split_tunnel_applied_mode: 'future' }), null);
});
await check('save only never interrupts the running engine', async () => {
  const f = fixture(), saved = [];
  await f.api.saveTunnelMode('game_mode', mode => saved.push(mode));
  assert.deepEqual(saved, ['game_mode']);
  assert.deepEqual(f.calls, ['set_split_tunnel_mode']);
  assert.deepEqual(f.snapshot(), f.expected);
});
await check('mode restart saves once and confirms both engine actions', async () => {
  const f = fixture();
  await f.api.saveTunnelMode('game_mode', () => assert.equal(f.calls.length, 1), f.expected);
  assert.deepEqual(f.calls, ['set_split_tunnel_mode', 'stop_supervisor', 'start_supervisor']);
  assert.equal(f.snapshot().active_strategy, 'preset');
  assert.equal(f.snapshot().pid, 53);
});
await check('stale mode confirmation cannot change the saved mode or affect any process', async () => {
  for (const changed of [{ engine_revision: 8 }, { pid: 71 }, { active_custom_args: true }, { active_strategy: 'manual' }]) {
    const f = fixture();
    f.set(changed);
    await assert.rejects(f.api.saveTunnelMode('strict', assert.fail, f.expected), /ENGINE_CHANGED/);
    assert.deepEqual(f.calls, []);
  }
});
await check('a wrong or missing settings reply cannot trigger a restart', async () => {
  for (const reply of [null, {}, { split_tunnel_mode: 'full' }]) {
    const f = fixture({ onSave: () => reply });
    await assert.rejects(f.api.saveTunnelMode('game_mode', assert.fail, f.expected), /MODE_UNCONFIRMED/);
    assert.deepEqual(f.calls, ['set_split_tunnel_mode']);
  }
});
await check('manual changes during mode save cancel a pending restart', async () => {
  const f = fixture({ onSave: c => { c.manual(null); return { split_tunnel_mode: 'strict' }; } });
  await f.api.saveTunnelMode('strict', () => {}, f.expected);
  assert.deepEqual(f.calls, ['set_split_tunnel_mode']);
  assert.equal(f.snapshot().state, 'stopped');
});
await check('a probe or auto-tune modal blocks mode changes', async () => {
  for (const lock of ['setProbeCycleRunning', 'setAutoTuneModalOpenFlag']) {
    const f = fixture();
    f.watchdog[lock](true);
    await assert.rejects(f.api.saveTunnelMode('full', assert.fail, f.expected), /PROBE_BUSY/);
    assert.deepEqual(f.calls, []);
  }
});

await check('the download can never interrupt a new process or a manual stop', async () => {
  for (const next of ['preset', 'new', null]) {
    const f = fixture();
    const initial = await f.api.captureUpdateRun();
    f.manual(next);
    await assert.rejects(f.api.installDownloadedUpdate(initial), /ENGINE_CHANGED/);
    assert.deepEqual(f.calls, []);
    assert.equal(f.snapshot().active_strategy, next);
  }
});
await check('an update refuses changed PID, strategy or revision even when the other fields match', async () => {
  for (const changed of [{ pid: 56 }, { active_strategy: 'another' }, { engine_revision: 8 }]) {
    const f = fixture();
    const initial = await f.api.captureUpdateRun();
    f.set(changed);
    await assert.rejects(f.api.installDownloadedUpdate(initial), /ENGINE_CHANGED/);
    assert.deepEqual(f.calls, []);
  }
});
await check('a manual switch after the last read wins at the stop command itself', async () => {
  for (const next of ['manual', null]) {
    const f = fixture({ onStop: c => c.manual(next) });
    await assert.rejects(f.api.installDownloadedUpdate(f.expected), /ENGINE_CHANGED/);
    assert.deepEqual(f.calls, ['stop_supervisor']);
    assert.deepEqual(f.applied, []);
    assert.equal(f.snapshot().active_strategy, next);
    assert.equal(f.watchdog.isProbeCycleRunning(), false);
  }
});
await check('applying game mode during download keeps the restarted profile running', async () => {
  const f = fixture();
  f.set({ active_strategy: 'flowseal-fake-tls-auto' });
  const initial = await f.api.captureUpdateRun();
  await f.api.saveTunnelMode('game_mode', mode => assert.equal(mode, 'game_mode'), initial);
  const restarted = f.snapshot();
  assert.notEqual(restarted.pid, initial.pid);
  assert.equal(restarted.active_strategy, initial.active_strategy);
  await assert.rejects(f.api.installDownloadedUpdate(initial), /ENGINE_CHANGED/);
  assert.deepEqual(f.snapshot(), restarted);
  assert.deepEqual(f.calls, ['set_split_tunnel_mode', 'stop_supervisor', 'start_supervisor']);
});
await check('game mode cannot be saved or restart a profile in the middle of update handoff', async () => {
  const f = fixture({ onInstall: async () => {
    await assert.rejects(f.api.saveTunnelMode('game_mode', assert.fail, f.expected), /PROBE_BUSY/);
  } });
  await assert.rejects(f.api.installDownloadedUpdate(f.expected), error =>
    error.recovery === 'restored' && error.message === 'UPDATE_PACKAGE_INCOMPLETE');
  assert.deepEqual(f.calls, ['stop_supervisor', 'install_update', 'start_supervisor']);
  assert.equal(f.snapshot().active_strategy, 'preset');
});
await check('only the profile actually stopped is handed off for resume or rollback', async () => {
  for (const id of ['custom-zip', null]) {
    let handoff;
    const f = fixture({ onInstall: (_, args) => { handoff = args; } });
    f.manual(id);
    await assert.rejects(f.api.installDownloadedUpdate(f.snapshot()), /UPDATE_PACKAGE_INCOMPLETE/);
    assert.equal(handoff.resumeStrategy, id);
    assert.equal(handoff.expected.pid, null);
    assert.equal(handoff.expected.engine_revision, 8);
    assert.equal(f.snapshot().active_strategy, id);
  }
});
await check('updates leave custom arguments, transitions and ongoing checks alone', async () => {
  for (const changed of [{ active_custom_args: true }, { state: 'starting' }, { state: 'stopping' }, { state: 'stopped', pid: 52 }, { state: 'error' }, { pid: null }]) {
    const f = fixture();
    f.set(changed);
    await assert.rejects(f.api.captureUpdateRun(), /ENGINE_RUNNING/);
    assert.deepEqual(f.calls, []);
  }
  const f = fixture();
  f.watchdog.setProbeCycleRunning(true);
  await assert.rejects(f.api.installDownloadedUpdate(f.expected), /PROBE_BUSY/);
  assert.equal(f.watchdog.isProbeCycleRunning(), true);
  assert.deepEqual(f.calls, []);
});
await check('an unconfirmed stop prevents installation and automatic recovery', async () => {
  for (const stop of ['offline', 'failed', 'ignored']) {
    const f = fixture({ stop });
    await assert.rejects(f.api.installDownloadedUpdate(f.expected), /STOP_UNCONFIRMED|stop failed/);
    assert.deepEqual(f.calls, ['stop_supervisor']);
    assert.equal(f.watchdog.isProbeCycleRunning(), false);
  }
});
await check('installation failure restores only a process stopped by this update', async () => {
  for (const stop of ['ok', 'lostReply']) {
    const f = fixture({ stop });
    await assert.rejects(f.api.installDownloadedUpdate(f.expected), error =>
      error.recovery === 'restored' && error.message === 'UPDATE_PACKAGE_INCOMPLETE');
    assert.deepEqual(f.calls, ['stop_supervisor', 'install_update', 'start_supervisor']);
    assert.equal(f.snapshot().active_strategy, 'preset');
    assert.equal(f.snapshot().pid, 53);
    assert.equal(f.watchdog.isProbeCycleRunning(), false);
  }
  const idle = fixture();
  idle.manual(null);
  await assert.rejects(idle.api.installDownloadedUpdate(idle.snapshot()), /UPDATE_PACKAGE_INCOMPLETE/);
  assert.deepEqual(idle.calls, ['install_update']);
  assert.equal(idle.snapshot().state, 'stopped');
});
await check('manual actions during an update win, including another stop while stopped', async () => {
  for (const id of ['manual', null]) {
    const f = fixture({ onInstall: c => c.manual(id) });
    await assert.rejects(f.api.installDownloadedUpdate(f.expected), error => error.recovery === 'changed');
    assert.deepEqual(f.calls, ['stop_supervisor', 'install_update']);
    assert.equal(f.snapshot().active_strategy, id);
  }
});
await check('a manual action between recovery checks and start is protected by the revision', async () => {
  const f = fixture({ onStart: c => c.manual('manual') });
  await assert.rejects(f.api.installDownloadedUpdate(f.expected), error => error.recovery === 'changed');
  assert.deepEqual(f.applied, ['stop_supervisor']);
  assert.equal(f.snapshot().active_strategy, 'manual');
});
await check('failed recovery never claims success or hides the original install error', async () => {
  for (const options of [{ start: 'ignored' }, { start: 'failed' }, { onInstall: c => c.offline() }]) {
    const f = fixture(options);
    await assert.rejects(f.api.installDownloadedUpdate(f.expected), error =>
      error.recovery === 'failed' && error.message === 'UPDATE_PACKAGE_INCOMPLETE');
    assert.equal(f.snapshot().state, 'stopped');
    assert.equal(f.watchdog.isProbeCycleRunning(), false);
  }
});

console.log(`${count} engine action checks passed`);
