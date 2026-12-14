import { appendFileSync, existsSync, mkdtempSync, rmSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const rustDir = join(root, 'src-tauri');
const cargoTest = ['test', '--locked', '--offline'];
const log = process.argv[2];
const quick = process.argv.includes('--quick');
const results = [];
const write = line => appendFileSync(log, `${line}\n`);

function check(name, action) {
  const start = Date.now();
  write(`RUN ${name}`);
  let status = 'PASS', detail;
  try {
    detail = action();
  } catch (error) {
    status = 'FAIL';
    detail = error.message;
  }
  const seconds = (Date.now() - start) / 1000;
  results.push({ name, status, detail, seconds });
  write(`${status} ${name} (${seconds}s) ${detail}`);
  return status === 'PASS';
}

function run(exe, args, options = {}) {
  const { status, error, stdout, stderr } = spawnSync(exe, args, {
    cwd: root, windowsHide: true, encoding: 'utf8', timeout: 3600000,
    maxBuffer: 16 * 1024 * 1024, ...options,
  });
  if (error || status !== 0) {
    write(`${stdout ?? ''}\n${stderr ?? ''}`);
    throw error ?? new Error(`${exe} exited with ${status}. See ${log}`);
  }
  return stdout.trim();
}

function rustTests() {
  const cwd = rustDir;
  if (!quick) {
    // Both Rust binaries include the supervisor unit tests. Check argument
    // ordering in each, but launch the Windows runtime only in its own step.
    const env = { ...process.env };
    delete env.ZAPRET_TEST_ENGINE;
    return run('cargo', cargoTest, { cwd, env });
  }
  // The repository tests use only std. Avoid building Tauri or requiring dist/.
  const dir = mkdtempSync(join(tmpdir(), 'zapret-tests-'));
  try {
    const exe = join(dir, 'repo-tests.exe');
    run('rustc', ['--edition=2021', '--test', 'tests/repo_invariants.rs', '-o', exe], {
      cwd, env: { ...process.env, CARGO_MANIFEST_DIR: cwd },
    });
    return run(exe, [], { cwd });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const node = (file, ...args) => run(process.execPath, [file, ...args]);
check('IPC contracts', () => node('scripts/check-ipc.mjs'));
check('Lua syntax', () => node('scripts/check-lua.mjs'));
if (!quick) {
  check('Frontend', () => {
    node('node_modules/typescript/bin/tsc');
    node('node_modules/vite/bin/vite.js', 'build');
    if (!existsSync(join(root, 'dist/index.html'))) throw new Error('Missing dist/index.html');
    return 'tsc + vite build';
  });
}
check(quick ? 'Repository' : 'Rust', () => {
  const lines = rustTests().split(/\r?\n/).filter(line => line.startsWith('test result:'));
  if (!lines.some(line => /ok\. [1-9]/.test(line))) throw new Error('No passing Rust tests');
  return lines.join('\n');
});
if (!quick) {
  const engine = resolve(process.env.ZAPRET_TEST_ENGINE || join(root, 'bin', 'winws2-asinvoker.exe'));
  if (existsSync(engine)) {
    const ready = check('Engine dry-run', () => run(engine, ['--dry-run', '--wf-tcp-out=443',
      '--lua-init=@zapret-lib.lua', '--filter-tcp=443', '--hostlist=lists/list-google.txt'],
    { cwd: join(root, 'bin'), timeout: 30000, env: { ...process.env, __COMPAT_LAYER: 'RunAsInvoker' } }));
    if (ready && process.platform === 'win32') {
      check('Prism WS dry-run', () => {
        const test = 'engine::supervisor::tests::prism_ws_loads_both_modules_before_the_video_profile';
        const output = run('cargo', [...cargoTest, '--bin', 'zapret2-supervisor', '--', '--exact', test], {
          cwd: rustDir, env: { ...process.env, ZAPRET_TEST_ENGINE: engine },
        });
        if (!output.includes('test result: ok. 1 passed;')) throw new Error(`Missing test ${test}`);
        return 'Full, Strict, GameMode';
      });
    }
  } else if (process.env.ZAPRET_TEST_ENGINE) {
    check('Engine dry-run', () => { throw new Error(`ZAPRET_TEST_ENGINE not found: ${engine}`); });
  } else {
    results.push({ name: 'Engine dry-run', status: 'SKIP', detail: 'Missing bin/winws2-asinvoker.exe' });
    write('SKIP Engine dry-run (missing bin/winws2-asinvoker.exe)');
  }
}
const counts = Object.fromEntries(['PASS', 'FAIL', 'SKIP'].map(s =>
  [s.toLowerCase(), results.filter(r => r.status === s).length]));
const summary = `DONE passed ${counts.pass}, failed ${counts.fail}, skipped ${counts.skip}`;
write(summary);
if (process.argv.includes('--json')) console.log(JSON.stringify({ log, counts, results }, null, 2));
else {
  for (const r of results) console.log(`${r.status} ${r.name} ${r.detail}`);
  console.log(summary, log);
}
process.exitCode = counts.fail ? 1 : 0;
