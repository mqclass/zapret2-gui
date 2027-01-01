import { appendFileSync, existsSync, mkdtempSync, rmSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { basename, delimiter, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const rustDir = join(root, 'src-tauri');
const engine = resolve(process.env.ZAPRET_TEST_ENGINE || join(root, 'bin', 'winws2-asinvoker.exe'));
let supervisorTests;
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
    const args = ['test', '--locked', '--offline'];
    if (process.platform !== 'win32' || !existsSync(engine)) return run('cargo', args, { cwd, env });
    // Reuse this build's test executable. A second Cargo invocation can
    // trigger a full Tauri relink when the target directory is shared.
    const output = run('cargo', [...args, '--message-format=json-render-diagnostics'], { cwd, env });
    for (const line of output.split(/\r?\n/)) {
      if (!line.startsWith('{') || !line.includes('"compiler-artifact"')) continue;
      const { reason, target, profile, executable } = JSON.parse(line);
      if (reason === 'compiler-artifact' && executable && profile.test &&
          target.name === 'zapret2-supervisor' && target.kind.includes('bin')) {
        supervisorTests = executable;
        break;
      }
    }
    return output;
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
check('Windows release versions', () => node('scripts/check-release-version.mjs'));
check('IPC contracts', () => node('scripts/check-ipc.mjs'));
check('Lua syntax', () => node('scripts/check-lua.mjs'));
check('Auto-tune and comparison', () => node('scripts/check-autotune.mjs').split(/\r?\n/).at(-1));
check('Engine actions', () => node('scripts/check-engine-actions.mjs').split(/\r?\n/).at(-1));
check('Network state', () => node('scripts/check-network.mjs'));
check('Roblox diagnostics (offline)', () => node('scripts/check-roblox.mjs').split(/\r?\n/).at(-1));
check('Roblox lab profile (offline)', () => node('scripts/check-roblox-profile.mjs').split(/\r?\n/).at(-1));
check('Diagnosis clipboard', () => node('scripts/check-diagnosis-copy.mjs'));
if (!quick && process.platform === 'win32') {
  // Desktop runtimes can pass a PowerShell 7-only module path to Windows PowerShell.
  // Restore its standard modules for this child process (e.g. Get-FileHash).
  const env = { ...process.env, PSModulePath: [
    join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'Modules'),
    process.env.PSModulePath,
  ].filter(Boolean).join(';') };
  check('Portable packaging', () => run('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass',
    '-File', 'scripts/check-portable-zip.ps1'], { env }));
}
if (quick) {
  check('TypeScript', () => {
    node('node_modules/typescript/bin/tsc', '--noEmit');
    return 'tsc --noEmit';
  });
} else {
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
  if (existsSync(engine)) {
    const ready = check('Engine dry-run', () => run(engine, ['--dry-run', '--wf-raw-filter=false', '--wf-tcp-out=443',
      '--lua-init=@zapret-lib.lua', '--filter-tcp=443', '--hostlist=lists/list-google.txt'],
    { cwd: join(root, 'bin'), timeout: 30000, env: { ...process.env, __COMPAT_LAYER: 'RunAsInvoker' } }));
    if (ready && process.platform === 'win32') {
      check('Roblox lab dry-run', () => node('scripts/check-roblox-profile.mjs', '--engine', engine).split(/\r?\n/).at(-1));
      check('Prism WS dry-run', () => {
        const test = 'engine::supervisor::tests::prism_ws_loads_both_modules_before_the_video_profile';
        if (!supervisorTests) throw new Error('Cargo did not report a supervisor test executable');
        // Cargo adds the debug directory containing WebView2Loader.dll to PATH.
        // Restore it for direct runs under both debug/deps and debug/build/.../out.
        const env = { ...process.env, ZAPRET_TEST_ENGINE: engine };
        const pathKey = Object.keys(env).find(key => key.toUpperCase() === 'PATH') ?? 'PATH';
        for (let dir = dirname(supervisorTests); dir !== dirname(dir); dir = dirname(dir)) {
          if (basename(dir) === 'debug' && existsSync(join(dir, 'WebView2Loader.dll'))) {
            env[pathKey] = [dir, env[pathKey]].filter(Boolean).join(delimiter);
            break;
          }
        }
        const output = run(supervisorTests, ['--exact', test], {
          cwd: rustDir, timeout: 90000, env,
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
