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
const screenFunctions = ['screenStatusRank', 'compareScreenResults', 'measured', 'isViableScreen', 'selectFinalists',
  'statusScore', 'probeGoalScore', 'confirmsGoal', 'compareGoalResults'];
const screenDeclarations = screenSource.statements.filter(node => ts.isFunctionDeclaration(node) && screenFunctions.includes(node.name?.text));
assert.equal(screenDeclarations.length, screenFunctions.length);
const screenModule = { exports: {} };
vm.runInNewContext(ts.transpileModule(screenDeclarations.map(node => node.getText(screenSource)).join('\n')
  + '\nObject.assign(exports, { selectFinalists, probeGoalScore, confirmsGoal, compareGoalResults });', {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText, { exports: screenModule.exports, AUTO_TUNE_FINALIST_LIMIT: 8, AUTO_TUNE_DEFAULT_GOAL: 'all' });

const evidence = (scope, { count = 2, successCount = count, unstable = false } = {}) => ({
  schema_version: 1, measurement_scope: scope, attempt_count: count,
  success_count: successCount, median_ms: 50, mean_ms: 50, spread_ms: 0, unstable,
  attempt_messages: Array(count).fill(successCount === count ? 'fixture ok' : 'fixture partial'),
});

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
        youtube_status: statuses[0], discord_status: statuses[1], discord_cdn_status: statuses[2],
        youtube_evidence: evidence('youtube_web_body', { successCount: statuses[0] === 'operational' ? 2 : 0 }),
        discord_evidence: evidence('discord_gateway', { successCount: statuses[1] === 'operational' ? 2 : 0 }),
        discord_cdn_evidence: evidence('discord_cdn_image', { successCount: statuses[2] === 'operational' ? 2 : 0 }),
        youtube_ms: 50, discord_ms: 60, discord_cdn_ms: 70, average_ping_ms: 60,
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
  const screen = (id, youtube, discord, ytMs, discordMs, cdn = 'blocked', cdnMs = null) => ({
    strategy_id: id, engine_running: true, error: null,
    youtube_status: youtube, discord_status: discord, youtube_ms: ytMs, discord_ms: discordMs,
    youtube_evidence: evidence('youtube_web', { successCount: youtube === 'operational' ? 2 : 0 }),
    discord_evidence: evidence('discord_gateway', { successCount: discord === 'operational' ? 2 : 0 }),
    discord_cdn_status: cdn, discord_cdn_ms: cdnMs,
    discord_cdn_evidence: evidence('discord_cdn_image', { successCount: cdn === 'operational' ? 2 : 0 }),
  });
  const candidates = [
    screen('youtube-only', 'operational', 'blocked', 80, 1),
    screen('offline', 'blocked', 'blocked', 1, 1),
    screen('discord-only', 'blocked', 'operational', 1, 40),
    screen('cdn-only', 'blocked', 'blocked', null, null, 'operational', 50),
    screen('both', 'operational', 'operational', 300, 300),
  ];
  const finalists = screenModule.exports.selectFinalists(candidates);
  assert.deepEqual(Array.from(finalists, result => result.strategy_id), ['both', 'discord-only', 'cdn-only', 'youtube-only']);
  const failed = [
    { ...candidates[2], engine_running: false },
    { ...candidates[2], error: 'probe failed' },
    screen('not-measured', 'checking', 'checking', null, null),
  ];
  assert.equal(screenModule.exports.selectFinalists(failed).length, 0);
  assert.equal(screenModule.exports.selectFinalists(Array.from({ length: 20 }, (_, i) => ({ ...candidates[2], strategy_id: String(i) }))).length, 8);
});

const goals = screenModule.exports;
const probe = (id, youtube, discord, cdn = discord, ms = [100, 100, 100]) => ({
  strategy_id: id, engine_running: true, error: null,
  youtube_status: youtube, discord_status: discord, discord_cdn_status: cdn,
  youtube_evidence: evidence('youtube_web_body', { successCount: youtube === 'operational' ? 2 : 0 }),
  discord_evidence: evidence('discord_gateway', { successCount: discord === 'operational' ? 2 : 0 }),
  discord_cdn_evidence: evidence('discord_cdn_image', { successCount: cdn === 'operational' ? 2 : 0 }),
  youtube_ms: ms[0], discord_ms: ms[1], discord_cdn_ms: ms[2],
});
const matrix = [
  probe('youtube-only', 'operational', 'blocked'),
  probe('discord-only', 'blocked', 'operational'),
  probe('both', 'operational', 'operational'),
  probe('neither', 'blocked', 'blocked'),
  probe('cdn-only', 'blocked', 'blocked', 'operational'),
];
for (const goal of ['youtube', 'discord', 'all']) {
  await check(`${goal}: screening, score and quick completion respect the service matrix`, () => {
    const expected = goal === 'youtube' ? [2, 0, 2, 0, 0] : goal === 'discord' ? [0, 4, 4, 0, 2] : [2, 4, 6, 0, 2];
    const maximum = goal === 'youtube' ? 2 : goal === 'discord' ? 4 : 6;
    for (let i = 0; i < matrix.length; i++) {
      const row = matrix[i];
      assert.equal(goals.probeGoalScore(row, goal), expected[i]);
      assert.equal(goals.confirmsGoal(row, goal), expected[i] === maximum);
      assert.equal(goals.selectFinalists([row], 8, goal).length, expected[i] > 0 ? 1 : 0);
    }
    const irrelevant = goal === 'youtube' ? matrix[1] : goal === 'discord' ? matrix[0] : matrix[3];
    const ranked = [...matrix].sort((a, b) => goals.compareGoalResults(a, b, goal));
    assert.equal(goals.probeGoalScore(ranked[0], goal), maximum);
    assert.equal(goals.selectFinalists([irrelevant], 8, goal).length, 0);
  });
}
await check('partial success never completes a quick search for that goal', () => {
  const partial = probe('partial', 'degraded', 'operational', 'degraded');
  for (const goal of ['youtube', 'discord', 'all']) {
    assert.equal(goals.confirmsGoal(partial, goal), false);
    assert(goals.probeGoalScore(partial, goal) > 0);
  }
  assert.equal(goals.confirmsGoal(matrix[4], 'discord'), false);
  for (const invalid of [{ ...matrix[2], engine_running: false }, { ...matrix[2], error: 'NETWORK_CHANGED' }]) {
    for (const goal of ['youtube', 'discord', 'all']) {
      assert.equal(goals.confirmsGoal(invalid, goal), false);
      assert.equal(goals.selectFinalists([invalid], 8, goal).length, 0);
      assert(goals.compareGoalResults(matrix[0], invalid, goal) < 0);
    }
  }
});
await check('an unstable all-green sample cannot end quick mode', () => {
  const unstable = probe('unstable', 'operational', 'operational', 'operational');
  unstable.youtube_evidence = evidence('youtube_web_body', { unstable: true });
  assert.equal(goals.confirmsGoal(unstable, 'youtube'), false);
  assert.equal(goals.confirmsGoal(unstable, 'discord'), true);
  unstable.discord_cdn_evidence = evidence('discord_cdn_image', { unstable: true });
  assert.equal(goals.confirmsGoal(unstable, 'discord'), false);
  assert.equal(goals.confirmsGoal(unstable, 'all'), false);
  const incompleteEvidence = probe('incomplete', 'operational', 'operational', 'operational');
  incompleteEvidence.youtube_evidence = evidence('youtube_web_body', { count: 2, successCount: 1 });
  assert.equal(goals.confirmsGoal(incompleteEvidence, 'youtube'), false);
});
await check('ranking ignores latency of unrelated and blocked services', () => {
  const ytFast = probe('yt-fast', 'operational', 'operational', 'operational', [20, 1000, 1000]);
  const discFast = probe('discord-fast', 'operational', 'operational', 'operational', [1000, 20, 20]);
  assert(goals.compareGoalResults(ytFast, discFast, 'youtube') < 0);
  assert(goals.compareGoalResults(ytFast, discFast, 'discord') > 0);
  const slow = probe('slow', 'operational', 'blocked', 'blocked', [80, 1, 1]);
  const fast = probe('fast', 'blocked', 'operational', 'blocked', [1, 40, 1]);
  assert(goals.compareGoalResults(fast, slow, 'all') < 0);
  assert.equal(goals.selectFinalists([ytFast, discFast], 1, 'youtube')[0].strategy_id, 'yt-fast');
  assert.equal(goals.selectFinalists([ytFast, discFast], 1, 'discord')[0].strategy_id, 'discord-fast');
});

console.log(`${checked} auto-tune checks passed`);
