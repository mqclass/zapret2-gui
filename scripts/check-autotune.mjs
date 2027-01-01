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
const comparisonCode = compile('src/utils/profileComparison.ts');
const locales = ['ru', 'en', 'uk'].map(lang => {
  const exports = {};
  vm.runInNewContext(compile(`src/i18n/${lang}.ts`), { exports });
  return exports[lang];
});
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

function fixture({ outcomes = {}, installed = ['a', 'current', 'b'], onProbe, onList, networkError, stopped = false, video, stopMode,
  statusError = false, captureState, fresh = true, initialNetwork = 'home', tunnelRoute = () => false, restoreError } = {}) {
  let state = {
    engine_revision: 7, state: 'running', pid: 1,
    active_strategy: 'current', active_custom_args: false,
  };
  if (stopped) state = { ...state, state: 'stopped', pid: null, active_strategy: null };
  const trigger = { ...state };
  let pid = 1;
  const probes = [], starts = [], stops = [];
  const comparisons = [], progress = [];
  let now = 0;
  const abort = new AbortController();
  let networkId = initialNetwork;
  let cancelled = false;
  let exiting = false;
  const snapshot = () => ({ ...state });
  const invoke = async (command, args) => {
    if (command === 'list_strategies') {
      await onList?.(() => state.engine_revision++);
      return installed.map(id => ({ id, category: 'zapret2' }));
    }
    if (command === 'get_supervisor_status') {
      if (statusError) throw new Error('SVC_UNREACHABLE');
      if (exiting) {
        exiting = false;
        const supervisor = { ...state, capture_state: 'exited' };
        state = { ...state, state: 'stopped', pid: null, active_strategy: null };
        return { supervisor, engine_revision: state.engine_revision };
      }
      return { supervisor: { ...snapshot(), capture_state: captureState }, supervisor_fresh: fresh, engine_revision: state.engine_revision };
    }
    if (command === 'stop_supervisor') {
      now += 80;
      assert.deepEqual({ ...args.expected }, state);
      stops.push(state.pid);
      if (stopMode === 'failed') throw new Error('stop failed');
      if (stopMode === 'ignored') return;
      state = { ...state, state: 'stopped', pid: null, active_strategy: null };
      if (stopMode === 'lostReply') throw new Error('response lost');
      if (stopMode === 'manualStart') {
        state = { ...state, engine_revision: state.engine_revision + 1, state: 'running', pid: ++pid, active_strategy: 'manual' };
      }
      return;
    }
    if (command === 'start_supervisor' || command === 'probe_strategy') {
      assert.deepEqual({ ...args.expected }, state, 'request must own the current process');
      const id = args.strategyId;
      if (args.reuseRunning) assert.equal(id, state.active_strategy);
      else state = { ...state, state: 'running', pid: ++pid, active_strategy: id };
      if (args.comparison) comparisons.push({ id, reuse: args.reuseRunning, video: args.checkVideo });
      if (command === 'start_supervisor') {
        now += 120;
        starts.push(id);
        if (restoreError) {
          state = { ...state, state: 'error', pid: null, active_strategy: null };
          throw new Error(restoreError);
        }
        return;
      }
      now += 200;
      probes.push(id);
      await onProbe?.(id, {
        cancel: () => { cancelled = true; abort.abort(); },
        switchNetwork: () => { networkId = 'mobile'; },
        intervene: () => { state.engine_revision++; state.active_strategy = 'manual'; },
        exit: () => { exiting = true; },
        stop: () => { state.engine_revision++; exiting = true; },
      });
      const statuses = outcomes[id] ?? ['degraded', 'degraded', 'operational'];
      if (statuses === null) return null;
      const points = status => status === 'operational' ? 2 : status === 'degraded' ? 1 : 0;
      return {
        strategy_id: id, strategy_name: id, engine_pid: exiting ? null : state.pid,
        youtube_video: args.checkVideo ? { status: video?.(id, probes.length) ?? 'received' } : null,
        engine_running: !exiting && (!networkError || id !== 'a'),
        error: exiting ? 'PROBE_ENGINE_EXITED' : id === 'a' ? networkError ?? null : null,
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
  const comparison = { exports: {} };
  vm.runInNewContext(comparisonCode, { exports: comparison.exports, performance: { now: () => now }, require(name) {
    if (name === '@tauri-apps/api/core') return { invoke };
    if (name === './watchdog') return api;
    if (name === './network') return { readNetwork: async () => ({ id: networkId, tunnel_route: tunnelRoute() }) };
    throw new Error(`Unexpected import ${name}`);
  } });
  return {
    api, probes, starts, stops, snapshot, comparisons, progress, rules: comparison.exports,
    compare: (ids = ['a', 'b'], checkVideo = true, notify = event => progress.push({ ...event })) =>
      comparison.exports.compareProfiles(trigger, ids, checkVideo, abort.signal, notify),
    run: () => api.runHeadlessAutoTune({ candidates: installed, trigger, isCancelled: () => cancelled }),
  };
}

let checked = 0;
async function check(name, run) {
  await run();
  checked++;
  console.log(`PASS ${name}`);
}

await check('comparison and tuning localize service outages without exposing transport details', () => {
  const api = {};
  vm.runInNewContext(errorCode, { exports: api });
  for (const t of locales) {
    const msg = 'SVC_UNREACHABLE: private pipe details';
    const expected = t.diagnostics.serviceUnavailable;
    assert(expected?.includes('zapret2'));
    for (const err of [msg, new Error(msg), { message: msg }, `probe: ${msg}`]) {
      assert.equal(api.profileCheckError(err, t), expected);
    }
    assert.equal(api.profileCheckError('ADMIN_REQUIRED', t), t.adminGate.message);
    assert.equal(api.profileCheckError('ENGINE_DLL_INIT_FAILED', t), t.controls.dllInitFailed);
    assert.match(t.controls.dllInitFailed, /0xC0000142/);
    assert.equal(api.profileCheckError('RESTORE_FAILED', t), t.diagnostics.autoTuneRestoreFailed);
    assert.equal(api.profileCheckError('ENGINE_CHANGED', t), t.diagnostics.comparison.changed);
    assert.equal(api.profileCheckError('NETWORK_CHANGED', t), t.network.changed);
    assert.equal(api.profileCheckError('other error', t), 'other error');
    assert.equal(api.formatErrorMessage(msg), msg);
  }
});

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

await check('exit before the monitor tick discards the score and permits the next candidate', async () => {
  const f = fixture({ outcomes: { a: ['operational', 'operational', 'operational'] },
    onProbe: (id, controls) => { if (id === 'a') controls.exit(); } });
  const result = await f.run();
  assert.deepEqual(f.probes, ['current', 'a', 'b']);
  assert.notEqual(f.api.pickWinner(result.results)?.strategy_id, 'a');
  assert.equal(result.restore.state, 'restored');
});

await check('cancel during a failed launch restores the baseline', async () => {
  const f = fixture({ onProbe: (id, controls) => { if (id === 'a') { controls.exit(); controls.cancel(); } } });
  assert.equal((await f.run()).restore.state, 'restored');
  assert.deepEqual(f.starts, ['current']);
  assert.deepEqual(f.probes, ['current', 'a']);
});

await check('manual stop during a failed launch prevents restoration and further checks', async () => {
  const f = fixture({ onProbe: (id, controls) => { if (id === 'a') controls.stop(); } });
  assert.equal(await f.run(), null);
  assert.deepEqual(f.probes, ['current', 'a']);
  assert.deepEqual(f.starts, []);
  assert.equal(f.snapshot().state, 'stopped');
});

await check('comparison skips a crashed candidate and keeps the original running profile', async () => {
  const f = fixture({ onProbe: (id, controls) => { if (id === 'a') controls.exit(); } });
  const result = await f.compare();
  assert.deepEqual(f.probes, ['current', 'current', 'a', 'b', 'b']);
  assert.equal(f.rules.outcome(result.rows[1], 'web'), 'unknown');
  assert.equal(result.restored.active_strategy, 'current');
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

for (const networkError of ['NETWORK_CHANGED', 'NETWORK_CONFIGURATION_CHANGED', 'NETWORK_UNAVAILABLE', 'PROBE_RATE_LIMITED']) {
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
  youtube_video: { status: 'received' },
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

await check('a fast homepage cannot confirm YouTube or win over a complete video sample', () => {
  const working = probe('video', 'operational', 'operational');
  for (const status of ['interrupted', 'unreachable', 'unavailable', 'adaptive', 'slow', 'rejected', 'unexpected',
    'connect_timeout', 'connect_failed', 'response_timeout', 'read_timeout', 'truncated', 'recovered', 'rate_limited', null]) {
    const pageOnly = { ...working, youtube_ms: 1, youtube_video: status ? { status } : null };
    for (const goal of ['youtube', 'all']) {
      assert.equal(goals.confirmsGoal(pageOnly, goal), false);
      assert(goals.compareGoalResults(working, pageOnly, goal) < 0);
      assert(goals.probeGoalScore(working, goal) > goals.probeGoalScore(pageOnly, goal));
    }
    assert.equal(goals.confirmsGoal(pageOnly, 'discord'), true);
    assert.equal(goals.compareGoalResults(working, pageOnly, 'discord'), 0);
  }
});
await check('a slower stable candidate outranks an unstable low-latency result', () => {
  const working = probe('stable', 'operational', 'operational');
  const flaky = { ...working, youtube_ms: 3, youtube_evidence: evidence('youtube_web_body', { unstable: true }) };
  assert(goals.compareGoalResults(working, flaky, 'all') < 0);
});

const good = ['operational', 'operational', 'operational'];
const allChecks = ['web', 'video', 'gateway', 'cdn'];
await check('standalone video check shares the cycle guard and releases it on failure', async () => {
  const f = fixture();
  await assert.rejects(f.api.withVideoCheck(async () => {
    assert(f.api.isProbeCycleRunning());
    await assert.rejects(f.api.withVideoCheck(assert.fail), /VIDEO_BUSY/);
    await assert.rejects(f.compare(), /PROBE_BUSY/);
    assert(f.api.isProbeCycleRunning());
    throw new Error('lost response');
  }), /lost response/);
  assert.equal(f.api.isProbeCycleRunning(), false);
  for (const lock of ['setComparisonOpen', 'setClassifierModalOpenFlag', 'setAutoTuneModalOpenFlag']) {
    f.api[lock](true);
    await assert.rejects(f.api.withVideoCheck(assert.fail), /VIDEO_BUSY/);
    f.api[lock](false);
  }
  assert.equal(await f.api.withVideoCheck(async () => 'sample'), 'sample');
  assert.equal(f.api.isProbeCycleRunning(), false);
  assert.deepEqual(f.probes, []);
});

await check('recovered video never wins; reports preserve attempt reasons and exclude untrusted fields', async () => {
  const f = fixture({ stopped: true, outcomes: { a: good, b: good } });
  const report = await f.compare();
  const row = report.rows[0];
  const sample = row.samples[0];
  const video = sample.youtube_video;
  for (const status of ['connect_timeout', 'connect_failed', 'response_timeout', 'read_timeout', 'truncated', 'recovered']) {
    video.status = status;
    assert.equal(f.rules.sampleOutcome(sample, 'video'), 'fail');
    assert.equal(f.rules.qualifies(row, allChecks), false);
  }
  video.status = 'rate_limited';
  assert.equal(f.rules.sampleOutcome(sample, 'video'), 'unknown');
  video.status = 'recovered';
  video.host = 'https://private.example/?sig=private';
  for (const t of locales) {
    video.first_failure = 'connect_timeout';
    const text = f.rules.comparisonText(report, allChecks, t, new Set(), '');
    assert(text.includes(t.speedtest.firstAttempt) && text.includes(t.speedtest.videoStatus.connect_timeout));
    assert(text.includes(t.speedtest.retry) && text.includes(t.speedtest.videoStatus.recovered));
    assert(!text.includes('private'));
    for (const bad of ['toString', 'private', '__proto__']) {
      video.first_failure = bad;
      assert.deepEqual([...f.rules.videoNotes(row, t)], [t.speedtest.videoStatus.recovered, undefined]);
    }
  }
});
await check('applying a comparison requires a live matching profile and unchanged revision', async () => {
  const f = fixture();
  const expected = f.snapshot();
  await f.rules.confirmProfileStart('current', expected);
  await assert.rejects(f.rules.confirmProfileStart('a', expected), /APPLY_UNCONFIRMED/);
  await assert.rejects(f.rules.confirmProfileStart('current', { ...expected, engine_revision: 6 }), /ENGINE_CHANGED/);
  await assert.rejects(fixture({ stopped: true }).rules.confirmProfileStart('a', expected), /APPLY_UNCONFIRMED/);
  await assert.rejects(fixture({ statusError: true }).rules.confirmProfileStart('a', expected), /APPLY_UNCONFIRMED/);
});
await check('a comparison without a network identity stays read-only', async () => {
  const f = fixture({ stopped: true, initialNetwork: null });
  await assert.rejects(f.rules.verifyComparison({ restored: f.snapshot(), networkId: null }), /NETWORK_CHANGED/);
  assert.deepEqual(f.starts, []);
});
await check('a cached status or unreadable process cannot confirm a profile start', async () => {
  for (const opts of [{ fresh: false }, { captureState: 'unknown' }]) {
    const f = fixture(opts);
    await assert.rejects(f.rules.confirmProfileStart('current', f.snapshot()), /APPLY_UNCONFIRMED/);
    assert.deepEqual(f.starts, []);
    assert.deepEqual(f.stops, []);
  }
});
await check('comparison measures baseline in place and repeats each selection without restarting', async () => {
  const f = fixture({ outcomes: { current: good, a: good, b: good } });
  const report = await f.compare(['current', 'a', 'a', 'b']);
  assert.deepEqual(f.probes, ['current', 'current', 'a', 'a', 'b', 'b']);
  assert.deepEqual(f.comparisons.map(item => item.reuse), [true, true, false, true, false, true]);
  assert.deepEqual(f.starts, ['current']);
  assert.equal(report.elapsedMs, 6 * 200 + 120);
  assert.deepEqual(f.progress[3], { phase: 'measuring', id: 'a', round: 2, index: 2, total: 3 });
  assert.deepEqual(f.progress.at(-1), { phase: 'restoring' });
  assert.equal(f.rules.qualifies(report.rows[0], allChecks), true);
  await f.rules.verifyComparison(report);
});
await check('comparison records the tunnel warning in all languages without a network identifier', async () => {
  const f = fixture({ outcomes: { current: good, a: good }, tunnelRoute: () => true, initialNetwork: 'private-tunnel' });
  const report = await f.compare(['a']);
  assert.equal(report.tunnelRoute, true);
  for (const t of locales) {
    const copy = f.rules.comparisonText(report, allChecks, t, new Set(), '');
    assert(copy.includes(t.network.tunnel));
    assert(!copy.includes('private-tunnel'));
    assert(!f.rules.comparisonText({ ...report, tunnelRoute: false }, allChecks, t, new Set(), '').includes(t.network.tunnel));
  }
});
await check('a new tunnel invalidates even a comparison without a Windows network ID', async () => {
  let tunnel = false;
  const f = fixture({ initialNetwork: null, tunnelRoute: () => tunnel, outcomes: { current: good, a: good }, onProbe: () => { tunnel = true; } });
  await assert.rejects(f.compare(['a']), /NETWORK_CHANGED/);
  assert.equal(f.snapshot().active_strategy, 'current');
});
await check('comparison report separates rounds and omits private profile, network and probe data', async () => {
  const f = fixture({ stopped: true, outcomes: { a: good }, video: (_, n) => n === 2 ? 'interrupted' : 'received' });
  const report = await f.compare(['a', 'private-name']);
  assert.equal(report.elapsedMs, 4 * 200 + 80);
  const secret = 'https://private-host/videoplayback?token=private-value\n192.0.2.1';
  const sample = report.rows[0].samples[1];
  sample.youtube_video.host = secret;
  sample.youtube_evidence.attempt_messages = [secret];
  sample.strategy_name = secret;
  sample.discord_evidence.unstable = true;
  report.rows[1].samples[0].error = secret;
  report.rows[1].samples.pop();
  report.networkId = 'private-network';
  const known = new Set(['a']);
  for (const t of locales) {
    const text = t.diagnostics.comparison;
    const copy = f.rules.comparisonText(report, allChecks, t, known, 'abc1234');
    assert(copy.includes('#1 a') && copy.includes(`#2 ${t.strategies.goalCustom}`));
    assert(copy.includes(`${text.video}: 1. ${text.pass}`) && copy.includes(`2. ${text.fail} (${t.speedtest.videoStatus.interrupted})`));
    assert(copy.includes(`1. ${text.unknown} · 2. ${text.skipped}`));
    assert(copy.includes(t.diagnostics.autoTuneUnstable));
    assert.doesNotMatch(copy, /private|videoplayback|192\.0\.2\.1|undefined/);
    const webOnly = f.rules.comparisonText(report, ['web'], t, known, '');
    assert.doesNotMatch(webOnly, /Discord/);
    assert(!webOnly.includes(t.speedtest.videoStatus.interrupted));
  }
});
await check('comparison summary identifies only matching rows and defers to the current profile or an unknown network', async () => {
  const f = fixture({ stopped: true, outcomes: { a: good, b: good, c: good }, video: (_, n) => n === 2 ? 'rejected' : 'received' });
  const report = await f.compare(['a', 'b', 'c']);
  for (const t of locales) {
    const text = t.diagnostics.comparison;
    const summary = changes => f.rules.comparisonSummary({ ...report, ...changes }, allChecks, t);
    assert.equal(summary({}), `${text.matches} #2, #3.`);
    assert.equal(summary({ initialId: 'b' }), text.keep);
    assert.equal(summary({ networkId: null }), text.unverified);
    assert.equal(summary({ rows: [report.rows[0]] }), text.noMatch);
    const copy = f.rules.comparisonText(report, ['video'], t, new Set(), '');
    assert(copy.includes(`2. ${text.unknown} (${t.speedtest.videoStatus.rejected})`));
  }
});
await check('video explanations follow the affected round and collapse only identical reasons', async () => {
  const f = fixture({ stopped: true, video: (_, n) => n === 1 ? 'rejected' : 'interrupted' });
  const { rows: [mixed, same] } = await f.compare();
  for (const t of locales) {
    const labels = t.speedtest.videoStatus;
    const notes = samples => [...f.rules.videoNotes({ samples }, t)];
    assert.deepEqual(notes(mixed.samples), [labels.rejected, labels.interrupted]);
    assert.deepEqual(notes([...mixed.samples].reverse()), [labels.interrupted, labels.rejected]);
    assert.deepEqual(notes(same.samples), [undefined, labels.interrupted]);
    assert.deepEqual(notes(mixed.samples.slice(0, 1)), [labels.rejected, undefined]);
    const [first, second] = mixed.samples;
    assert.deepEqual(notes([{ ...first, error: 'offline' }, { ...second, engine_running: false }]), [undefined, undefined]);
    const sample = status => ({ ...first, youtube_video: { status } });
    assert.equal(f.rules.sampleOutcome(sample('adaptive'), 'video'), 'unknown');
    assert.deepEqual(notes([sample('adaptive'), sample('unavailable')]), [labels.adaptive, labels.unavailable]);
    assert.deepEqual(notes([sample('received'), sample('toString')]), [undefined, undefined]);
  }
});
await check('a failed progress callback cannot skip the restore or leave the cycle locked', async () => {
  const f = fixture({ stopped: true });
  await assert.rejects(f.compare(['a', 'b'], true, event => {
    if (event.phase === 'restoring') throw new Error('view closed');
  }), /view closed/);
  assert.equal(f.snapshot().state, 'stopped');
  assert.equal(f.api.isProbeCycleRunning(), false);
});
await check('cancel while measuring an untouched baseline avoids a redundant restore', async () => {
  const f = fixture({ onProbe: (_, ctrl) => ctrl.cancel() });
  assert.equal(await f.compare(), null);
  assert.deepEqual(f.progress.map(event => event.phase), ['measuring']);
  assert.deepEqual(f.starts, []);
  assert.deepEqual(f.stops, []);
});
await check('a video reset on the second pass and a Discord failure cannot be combined into a winner', async () => {
  const f = fixture({ stopped: true, outcomes: { a: good, b: ['operational', 'blocked', 'operational'] },
    video: (_, n) => n === 2 ? 'interrupted' : 'received' });
  const { rows } = await f.compare();
  assert.equal(rows.some(row => f.rules.qualifies(row, allChecks)), false);
  assert.equal(f.rules.outcome(rows[0], 'video'), 'fail');
  assert.equal(f.rules.qualifies(rows[0], ['gateway', 'cdn']), true);
  assert.equal(f.rules.qualifies(rows[1], ['web', 'video']), true);
  assert.equal(f.snapshot().state, 'stopped');
});
await check('missing or rejected links never qualify as video; optional video sends no request', async () => {
  const f = fixture({ outcomes: { a: good }, video: () => 'rejected' });
  const { rows } = await f.compare(['a']);
  assert.equal(f.rules.outcome(rows[1], 'video'), 'unknown');
  assert.equal(f.rules.qualifies(rows[1], allChecks), false);
  const other = fixture();
  await other.compare(['b'], false);
  assert(other.comparisons.every(item => !item.video));
});
await check('cancel comparison mid-candidate restores baseline and unlocks', async () => {
  const f = fixture({ onProbe: (id, ctrl) => { if (id === 'a') ctrl.cancel(); } });
  assert.equal(await f.compare(), null);
  assert.deepEqual(f.probes, ['current', 'current', 'a']);
  assert.deepEqual(f.progress.map(event => event.phase), ['measuring', 'measuring', 'measuring', 'restoring']);
  assert.deepEqual(f.starts, ['current']);
  assert.equal(f.api.isProbeCycleRunning(), false);
});
await check('manual switch takes priority over comparison restoration', async () => {
  const f = fixture({ onProbe: (id, ctrl) => { if (id === 'a') ctrl.intervene(); } });
  await assert.rejects(f.compare(), /ENGINE_CHANGED/);
  assert.equal(f.snapshot().active_strategy, 'manual');
  assert.deepEqual(f.starts, []);
});
await check('persistent loader failure during restore cannot trigger another round of retries', async () => {
  const f = fixture({ restoreError: 'ENGINE_DLL_INIT_FAILED' });
  await assert.rejects(f.compare(), /RESTORE_FAILED/);
  assert.deepEqual(f.starts, ['current']);
  assert.equal(f.api.isProbeCycleRunning(), false);
});
await check('HTTP 429 stops comparison, releases ownership and restores the initial state', async () => {
  for (const stopped of [false, true]) {
    const f = fixture({ networkError: 'PROBE_RATE_LIMITED', stopped });
    await assert.rejects(f.compare(), /PROBE_RATE_LIMITED/);
    assert.deepEqual(f.probes, stopped ? ['a'] : ['current', 'current', 'a']);
    assert.deepEqual(f.starts, stopped ? [] : ['current']);
    assert.deepEqual(f.stops, stopped ? [2] : []);
    assert.equal(f.api.isProbeCycleRunning(), false);
  }
});
await check('lost service at the last probe read discards results and restores only the known PID', async () => {
  for (const stopped of [false, true]) {
    const f = fixture({ networkError: 'SVC_UNREACHABLE: pipe closed', stopped });
    await assert.rejects(f.compare(), /SVC_UNREACHABLE/);
    assert.deepEqual(f.starts, stopped ? [] : ['current']);
    assert.deepEqual(f.stops, stopped ? [2] : []);
    assert.equal(f.api.isProbeCycleRunning(), false);
  }
});
await check('a changed revision after a service outage prevents automatic restoration', async () => {
  const f = fixture({ networkError: 'SVC_UNREACHABLE', onProbe(id, c) { if (id === 'a') c.intervene(); } });
  await assert.rejects(f.compare(), /ENGINE_CHANGED/);
  assert.deepEqual(f.starts, []);
  assert.deepEqual(f.stops, []);
  assert.equal(f.snapshot().active_strategy, 'manual');
});
await check('network changes and failed restoration discard comparison results', async () => {
  const f = fixture({ networkError: 'NETWORK_CHANGED' });
  await assert.rejects(f.compare(), /NETWORK_CHANGED/);
  assert.deepEqual(f.starts, ['current']);
  const last = fixture({ onProbe: (id, ctrl) => { if (id === 'b') ctrl.switchNetwork(); } });
  await assert.rejects(last.compare(), /NETWORK_CHANGED/);
  const failed = fixture({ stopped: true, stopMode: 'failed' });
  await assert.rejects(failed.compare(), /RESTORE_FAILED/);
  assert.equal(failed.api.isProbeCycleRunning(), false);
});
await check('cancellation from idle confirms a stop even if the service lost its reply', async () => {
  const f = fixture({ stopped: true, stopMode: 'lostReply', onProbe: (_, ctrl) => ctrl.cancel() });
  assert.equal(await f.compare(), null);
  assert.deepEqual(f.probes, ['a']);
  assert.deepEqual(f.stops, [2]);
  assert.equal(f.snapshot().state, 'stopped');
  assert.equal(f.api.isProbeCycleRunning(), false);
});
await check('an acknowledged stop with a running process is not a successful cancellation', async () => {
  const f = fixture({ stopped: true, stopMode: 'ignored', onProbe: (_, ctrl) => ctrl.cancel() });
  await assert.rejects(f.compare(), /RESTORE_FAILED/);
  assert.deepEqual(f.stops, [2]);
  assert.equal(f.api.isProbeCycleRunning(), false);
});
await check('a manual launch during restoration is never stopped or reported as restored', async () => {
  const f = fixture({ stopped: true, stopMode: 'manualStart' });
  await assert.rejects(f.compare(), /ENGINE_CHANGED/);
  assert.deepEqual(f.stops, [3]);
  assert.equal(f.snapshot().active_strategy, 'manual');
  assert.equal(f.api.isProbeCycleRunning(), false);
});
await check('cancelling after a manual stop never sends another stop or starts the next profile', async () => {
  const f = fixture({ stopped: true, onProbe: (_, ctrl) => { ctrl.stop(); ctrl.cancel(); } });
  await assert.rejects(f.compare(), /ENGINE_CHANGED/);
  assert.deepEqual(f.probes, ['a']);
  assert.deepEqual(f.stops, []);
  assert.equal(f.snapshot().state, 'stopped');
});
await check('comparison rejects too few, too many, stale and overlapping requests', async () => {
  const f = fixture();
  await assert.rejects(f.compare([]), /INVALID_SELECTION/);
  await assert.rejects(f.compare(['a', 'b', 'c', 'd']), /INVALID_SELECTION/);
  const started = f.compare();
  await assert.rejects(f.compare(), /PROBE_BUSY/);
  await started;
  await assert.rejects(f.compare(), /ENGINE_CHANGED/);
});

console.log(`${checked} auto-tune checks passed`);
