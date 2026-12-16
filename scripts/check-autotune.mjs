// Run the real watchdog cycle against an isolated engine model. No network,
// native processes, settings files or changes to the user's connection.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import ts from 'typescript';

const read = path => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const compile = path => ts.transpileModule(read(path), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const errorCode = compile('src/utils/error.ts');
const cycleCode = compile('src/utils/watchdog.ts');
// Exercise the actual modal's pure screening rules, without loading React.
const screenSource = ts.createSourceFile('AutoTuneModal.tsx', read('src/components/AutoTuneModal.tsx'), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
const screenFunctions = ['screenStatusRank', 'compareScreenResults', 'measured', 'isViableScreen', 'selectFinalists'];
const screenDeclarations = screenSource.statements.filter(node => ts.isFunctionDeclaration(node) && screenFunctions.includes(node.name?.text));
assert.equal(screenDeclarations.length, screenFunctions.length);
const screenModule = { exports: {} };
vm.runInNewContext(ts.transpileModule(screenDeclarations.map(node => node.getText(screenSource)).join('\n') + '\nexports.selectFinalists = selectFinalists;', {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText, { exports: screenModule.exports, AUTO_TUNE_FINALIST_LIMIT: 8 });

function fixture({ outcomes = {}, installed = ['a', 'current', 'b'], onProbe, onList, networkError } = {}) {
  let state = {
    engine_revision: 7, state: 'running', pid: 1,
    active_strategy: 'current', active_custom_args: false,
  };
  const trigger = { ...state };
  let pid = 1;
  const probes = [], starts = [];
  let cancelled = false;
  const snapshot = () => ({ ...state });
  const invoke = async (command, args) => {
    if (command === 'list_strategies') {
      await onList?.(() => state.engine_revision++);
      return installed.map(id => ({ id, category: 'zapret2' }));
    }
    if (command === 'get_supervisor_status') {
      return { supervisor: snapshot(), engine_revision: state.engine_revision };
    }
    if (command === 'start_supervisor' || command === 'probe_strategy') {
      assert.deepEqual({ ...args.expected }, state, 'request must own the current process');
      const id = args.strategyId;
      state = { ...state, state: 'running', pid: ++pid, active_strategy: id };
      if (command === 'start_supervisor') { starts.push(id); return; }
      probes.push(id);
      await onProbe?.(id, {
        cancel: () => { cancelled = true; },
        intervene: () => { state.engine_revision++; state.active_strategy = 'manual'; },
      });
      const statuses = outcomes[id] ?? ['degraded', 'degraded', 'operational'];
      if (statuses === null) return null;
      const points = status => status === 'operational' ? 2 : status === 'degraded' ? 1 : 0;
      return {
        strategy_id: id, strategy_name: id, engine_pid: state.pid,
        engine_running: !networkError || id !== 'a', error: id === 'a' ? networkError ?? null : null,
        youtube_status: statuses[0], discord_status: statuses[1], voice_status: statuses[2],
        youtube_ms: 50, discord_ms: 60, voice_ms: 70, average_ping_ms: 60,
        score: statuses.reduce((sum, status) => sum + points(status), 0),
      };
    }
    throw new Error(`Unexpected command ${command}`);
  };
  const error = { exports: {} };
  vm.runInNewContext(errorCode, { exports: error.exports });
  const cycle = { exports: {} };
  vm.runInNewContext(cycleCode, {
    exports: cycle.exports, console: { error() {}, warn() {} }, setTimeout,
    require(name) {
      if (name === '@tauri-apps/api/core') return { invoke };
      if (name === './error') return error.exports;
      throw new Error(`Unexpected import ${name}`);
    },
  });
  const api = cycle.exports;
  return {
    api, probes, starts, snapshot,
    run: () => api.runHeadlessAutoTune({ candidates: installed, trigger, isCancelled: () => cancelled }),
  };
}

let checked = 0;
async function check(name, run) {
  await run();
  checked++;
  console.log(`PASS ${name}`);
}

await check('recovered present stops the search before any alternative', async () => {
  const f = fixture({ outcomes: { current: ['operational', 'operational', 'operational'] } });
  const result = await f.run();
  assert.deepEqual(f.probes, ['current']);
  assert.deepEqual(f.starts, []);
  assert.equal(result.restore.state, 'restored');
  assert.equal(f.snapshot().active_strategy, 'current');
  assert.equal(f.api.isProbeCycleRunning(), false);
});

await check('both relevant services passing ends the search even if CDN fails', async () => {
  const f = fixture({ outcomes: { a: ['operational', 'operational', 'blocked'] } });
  const result = await f.run();
  assert.deepEqual(f.probes, ['current', 'a']);
  assert.deepEqual(f.starts, ['current']);
  assert.equal(result.restore.state, 'restored');
  assert.equal(f.api.pickWinner(result.results).strategy_id, 'a');
});

await check('partial scores still explore all installed candidates', async () => {
  const f = fixture({ outcomes: { a: ['operational', 'blocked', 'operational'] } });
  const result = await f.run();
  assert.deepEqual(f.probes, ['current', 'a', 'b']);
  assert.equal(result.results.length, 3);
  assert.equal(result.restore.state, 'restored');
});

await check('manual intervention wins over restoration and the candidate score', async () => {
  const f = fixture({ onProbe: (id, controls) => { if (id === 'a') controls.intervene(); } });
  assert.equal(await f.run(), null);
  assert.deepEqual(f.starts, []);
  assert.equal(f.snapshot().active_strategy, 'manual');
  assert.equal(f.api.isProbeCycleRunning(), false);
});

await check('cancel after one measurement restores without starting another', async () => {
  const f = fixture({ onProbe: (id, controls) => { if (id === 'a') controls.cancel(); } });
  const result = await f.run();
  assert.deepEqual(f.probes, ['current', 'a']);
  assert.deepEqual(f.starts, ['current']);
  assert.equal(result.restore.state, 'restored');
});

await check('changed engine during candidate discovery causes no launch', async () => {
  const f = fixture({ onList: intervene => intervene() });
  assert.equal(await f.run(), null);
  assert.deepEqual(f.probes, []);
  assert.equal(f.api.isProbeCycleRunning(), false);
});

await check('overlapping cycles cannot restart or measure the shared engine', async () => {
  let release;
  let entered;
  const waiting = new Promise(resolve => { entered = resolve; });
  const held = new Promise(resolve => { release = resolve; });
  const f = fixture({ onProbe: async id => { if (id === 'current') { entered(); await held; } } });
  const first = f.run();
  await waiting;
  assert.equal(await f.run(), null);
  assert.deepEqual(f.probes, ['current']);
  release();
  assert.equal((await first).restore.state, 'restored');
  assert.equal(f.api.isProbeCycleRunning(), false);
});

await check('an absent present preset is not added to the installed pool', async () => {
  const f = fixture({ installed: ['a', 'b'], outcomes: { a: ['operational', 'operational', 'operational'] } });
  assert.equal((await f.run()).restore.state, 'restored');
  assert.deepEqual(f.probes, ['a']);
});

for (const networkError of ['NETWORK_CHANGED', 'NETWORK_CONFIGURATION_CHANGED', 'NETWORK_UNAVAILABLE']) {
  await check(`${networkError} discards scores and restores the process launched by the cycle`, async () => {
    const f = fixture({ networkError });
    const result = await f.run();
    assert.deepEqual(f.probes, ['current', 'a']);
    assert.deepEqual(f.starts, ['current']);
    assert.equal(result.results.length, 0);
    assert.equal(result.restore.state, 'restored');
    assert.equal(f.snapshot().active_strategy, 'current');
  });
}

await check('screening retains Discord when YouTube is unavailable, and the reverse', async () => {
  const screen = (id, youtube, discord, ytMs, discordMs) => ({
    strategy_id: id, engine_running: true, error: null,
    youtube_status: youtube, discord_status: discord, youtube_ms: ytMs, discord_ms: discordMs,
  });
  const candidates = [
    screen('youtube-only', 'operational', 'blocked', 80, 1),
    screen('offline', 'blocked', 'blocked', 1, 1),
    screen('discord-only', 'blocked', 'operational', 1, 40),
    screen('both', 'operational', 'operational', 300, 300),
  ];
  const finalists = screenModule.exports.selectFinalists(candidates);
  assert.deepEqual(Array.from(finalists, result => result.strategy_id), ['both', 'discord-only', 'youtube-only']);
  const failed = [
    { ...candidates[2], engine_running: false },
    { ...candidates[2], error: 'probe failed' },
    screen('not-measured', 'checking', 'checking', null, null),
  ];
  assert.equal(screenModule.exports.selectFinalists(failed).length, 0);
  assert.equal(screenModule.exports.selectFinalists(Array.from({ length: 20 }, (_, i) => ({ ...candidates[2], strategy_id: String(i) }))).length, 8);
});

console.log(`${checked} auto-tune checks passed`);
