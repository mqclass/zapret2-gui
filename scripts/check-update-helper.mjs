// Both GUI targets are inert marker programs. The standalone release helper
// runs only on an already elevated GitHub-hosted Windows runner.
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

assert.equal(process.platform, 'win32');
const release = process.argv.includes('--release-ci');
if (release) {
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
  execFileSync('powershell.exe', ['-NoProfile', '-Command',
    'if (!([Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { exit 1 }'],
  { windowsHide: true });
}
const build = resolve('src-tauri/target', release ? 'release' : 'debug');
const root = mkdtempSync(join(tmpdir(), 'z2-helper-'));
const stub = join(root, 'marker.exe');
const helper = join(root, 'zapret2-updater-helper.exe');
const read = path => readFileSync(path, 'utf8');
async function waitFor(path) {
  const deadline = Date.now() + 10000;
  while (!existsSync(path)) {
    assert(Date.now() < deadline, `Missing ${path}`);
    await delay(30);
  }
}

async function scenario(mode) {
  const dir = join(root, mode);
  const legacy = mode.startsWith('legacy');
  const install = join(dir, 'Тест обновления');
  const backup = `${install}.bak`;
  const stage = join(dir, 'stage');
  const work = join(dir, 'work');
  mkdirSync(work, { recursive: true });
  for (const [path, version] of [[install, 'old'], [backup, 'previous'], [stage, 'new']]) {
    // The old GUI cleared this slot before starting the candidate helper.
    if (legacy && path === backup) continue;
    mkdirSync(join(path, 'bin'), { recursive: true });
    writeFileSync(join(path, 'version'), version);
    copyFileSync(stub, join(path, 'zapret2.exe'));
    for (const name of ['zapret2-logon.exe', 'zapret2-svc.exe', 'bin/winws2.exe']) {
      writeFileSync(join(path, name), 'MZ-test');
    }
  }
  writeFileSync(join(install, 'installed.txt'), 'personal');
  const owned = ['configs/app_settings.json', 'configs/custom_profiles.json', 'configs/network_profiles.json',
    'bin/lists/List-General-User.TXT', 'bin/lists/list-auto.txt', 'unins012.exe', 'unins012.dat', 'unins012.msg'];
  mkdirSync(join(install, 'configs'));
  mkdirSync(join(install, 'bin/lists'));
  for (const name of owned) writeFileSync(join(install, name), `test:${name}`);
  if (mode === 'migration') mkdirSync(join(stage, 'installed.txt'));
  if (mode === 'crash' || mode === 'idle' || mode === 'legacy-crash') writeFileSync(join(stage, 'fail'), '1');
  const parent = spawn(process.execPath, ['-e', 'process.stdin.resume()'], {
    windowsHide: true, cwd: install, stdio: ['pipe', 'ignore', 'ignore'],
  });
  const profile = mode === 'idle' || mode === 'success-idle' || legacy ? null : 'custom-zip';
  try {
    const plan = join(work, 'plan.json');
    writeFileSync(plan, JSON.stringify({ install_dir: install, staging_dir: stage, backup_dir: backup,
      staged_exe_name: 'zapret2.exe', current_exe_name: 'zapret2.exe',
      ...(!legacy && { parent_pid: parent.pid, resume_strategy: profile }) }));
    const child = spawn(helper, ['--apply-update', plan], { windowsHide: true, cwd: work,
      env: { ...process.env, TMP: work, TEMP: work }, stdio: ['pipe', 'ignore', 'ignore'], timeout: 20000 });
    const done = once(child, 'exit');
    if (legacy) {
      // No handshake in 1.7.0. Leave the parent in the installation directory
      // until the helper actually reads the plan, then release the directory.
      const end = Date.now() + 10000;
      while (existsSync(plan)) {
        assert(child.exitCode === null && Date.now() < end, 'legacy plan not consumed');
        await delay(25);
      }
      parent.stdin.end();
    } else {
      await waitFor(join(work, 'plan.ready'));
      assert(!existsSync(plan));
      assert.equal(read(join(install, 'version')), 'old');
      child.stdin.end(mode === 'cancel' ? '' : mode === 'invalid' ? 'N' : 'Y');
      // Cancellation must release the helper while the GUI stays open.
      if (mode !== 'cancel' && mode !== 'invalid') parent.stdin.end();
    }
    const [exit] = await done;
    assert(!existsSync(plan));
    const success = mode.startsWith('success') || mode === 'legacy';
    assert.equal(exit, success ? 0 : 1, read(join(work, 'zapret2-update.log')));
    assert.equal(read(join(install, 'version')), success ? 'new' : 'old');
    assert.equal(read(join(install, 'installed.txt')), 'personal');
    for (const name of owned) {
      assert.equal(read(join(install, name)), `test:${name}`);
      if (success) assert.equal(read(join(backup, name)), `test:${name}`);
    }
    if (legacy && !success) assert(!existsSync(backup));
    else assert.equal(read(join(backup, 'version')), success ? 'old' : 'previous');
    const earlier = readdirSync(dir).filter(name => name.includes('.bak.previous-'));
    assert.equal(earlier.length, Number(success && !legacy));
    if (success && !legacy) assert.equal(read(join(dir, earlier[0], 'version')), 'previous');
    const marker = join(install, 'launched');
    if (mode === 'cancel' || mode === 'invalid') assert(!existsSync(marker));
    else {
      await waitFor(marker);
      assert.equal(read(marker), !profile ? '' : success ? `--update-resume=${profile}:Y` : `--update-rollback=${profile}`);
    }
    console.log(`PASS helper: ${mode}`);
  } finally {
    parent.stdin.end();
  }
}

let passed = false;
try {
  copyFileSync(join(build, 'zapret2-supervisor.exe'), helper);
  if (!release && existsSync(join(build, 'WebView2Loader.dll'))) copyFileSync(join(build, 'WebView2Loader.dll'), join(root, 'WebView2Loader.dll'));
  execFileSync('rustc', ['--crate-name', 'marker', '-', '-o', stub], { windowsHide: true, cwd: root, input: `
    #![windows_subsystem = "windows"]
    fn main() {
      if std::path::Path::new("fail").exists() { std::process::exit(42); }
      let mut args = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
      if args.starts_with("--update-resume=") {
        use std::io::Read;
        let mut grant = [0];
        std::io::stdin().read_exact(&mut grant).unwrap();
        args.push(':');
        args.push(grant[0] as char);
      }
      std::fs::write("launched.tmp", args).unwrap();
      std::fs::rename("launched.tmp", "launched").unwrap();
    }` });
  for (const mode of ['cancel', 'invalid', 'migration', 'crash', 'idle', 'success', 'success-idle', 'legacy', 'legacy-crash']) {
    await scenario(mode);
  }
  passed = true;
} finally {
  if (passed) rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 150 });
  else console.error('Failed helper fixture retained for diagnostics:', root);
}
