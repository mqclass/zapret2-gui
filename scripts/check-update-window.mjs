// Windows-only integration test. Compile a private debug app from a disposable
// source tree. No test commands, pipe overrides or alternate update sources
// are compiled into the regular binaries. Requires the existing Cargo cache.
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { connect } from 'node:net';
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { build } from 'vite';

assert.equal(process.platform, 'win32');
const uac = process.argv.includes('--uac');
if (uac) assert(!process.env.CI, 'The interactive UAC check requires a desktop session');
const read = file => readFileSync(file, 'utf8').replaceAll('\r\n', '\n');
const root = mkdtempSync(join(tmpdir(), 'z2-window-'));
const crate = join(root, 'src-tauri');
const target = resolve('src-tauri/target');
const id = randomUUID();
const pipe = `z2-window-${id}`;
const log = join(root, 'build.log');
console.log('Isolated test directory:', root);

function section(text, start, end) {
  const a = text.indexOf(start), b = text.indexOf(end, a + start.length);
  assert(a >= 0 && b > a, `Missing fixture boundary ${start} .. ${end}`);
  return text.slice(a, b);
}
function edit(path, action) {
  const file = join(crate, path);
  const original = read(file);
  const result = action(original);
  assert.notEqual(result, original, path);
  writeFileSync(file, result);
}

async function compile() {
  mkdirSync(crate);
  for (const name of ['Cargo.toml', 'Cargo.lock', 'build.rs', 'src', 'vendor', 'icons', 'debug.rc',
    'debug.manifest', 'logon.rc', 'logon.manifest', 'tauri.conf.json', 'capabilities']) {
    cpSync(join('src-tauri', name), join(crate, name), { recursive: true });
  }
  mkdirSync(join(root, 'lists'));
  copyFileSync('lists/youtube-bad-nodes.txt', join(root, 'lists/youtube-bad-nodes.txt'));
  const dist = join(root, 'dist');
  const current = JSON.parse(read('package.json')).version;
  const match = /^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(current);
  assert(match, `Invalid app version: ${current}`);
  const next = `${match[1]}.${match[2]}.${Number(match[3]) + 1}`;
  console.log(`Isolated update fixture: ${current} -> ${next}`);
  await build({ configFile: false, publicDir: false, logLevel: 'warn',
    define: { __LAB_VERSIONS__: JSON.stringify({ current_version: current, latest_version: next }) }, build: {
    outDir: dist, emptyOutDir: true, target: 'esnext', rollupOptions: { input: resolve('scripts/update-lab/window.tsx'),
      output: { entryFileNames: 'window.js' } },
  } });
  writeFileSync(join(dist, 'index.html'), '<!doctype html><div id="app"></div><script type="module" src="/window.js"></script>');
  edit('tauri.conf.json', s => s.replace('com.zapret2.supervisor', `com.zapret2.lab-${id}`));
  // A distinct package name also isolates Cargo's build-script fingerprints.
  for (const name of ['Cargo.lock', 'Cargo.toml']) {
    edit(name, s => s.replace('name = "zapret2-supervisor"', 'name = "zapret2-update-lab"'));
  }
  edit('Cargo.toml', s => s.replace('default-run = "zapret2-supervisor"',
    'autobins = false\n\n[[bin]]\nname = "update-lab-gui"\npath = "src/main.rs"')
    .replace('name = "zapret2-svc"', 'name = "update-lab-svc"') +
    '\n[profile.dev.package.zapret2-update-lab]\nstrip = "debuginfo"\n');
  edit('build.rs', s => s.replace('["zapret2-supervisor", "zapret2-svc"]', '["update-lab-gui", "update-lab-svc"]'));
  edit('src/main.rs', () => '#![windows_subsystem = "windows"]\ninclude!("desktop.rs");\n');
  edit('src/svc_ipc.rs', s => s.replace(String.raw`\\.\pipe\zapret2-svc";`, `\\\\.\\pipe\\${pipe}";`));
  // Reject a stale build or a copied default endpoint before doing any IPC.
  const guard = `assert_eq!(crate::svc_ipc::SVC_PIPE_NAME, r"\\\\.\\pipe\\${pipe}");`;
  edit('src/desktop.rs', s => {
    const setup = section(s, '        .setup(move |app|', '            // The main window');
    const attach = section(s, '            let handle = app.handle().clone();', '            let sink: Arc<dyn crate::engine::EventSink>')
      .replace('                });\n            }\n', '                    std::fs::write(lab_attached(), "yes").unwrap();\n                });\n            }\n');
    assert(attach.includes('write(lab_attached()'));
    let entry = section(s, 'mod commands;', '    // 0. WebView2');
    if (uac) {
      // ShellExecute may not pass the parent's environment through UAC. Bind
      // this build to its own disposable scenario before entering helper mode.
      const preflight = read('scripts/update-lab/uac.rs')
        .replace('__LAB_DIR__', JSON.stringify(join(root, 'success')));
      entry = entry.replace('async fn main() {', `async fn main() {\n${guard}\n${preflight}`);
      assert(entry.includes('elevated-parent'));
    }
    return entry + `
        ${guard}
        tauri::Builder::default()
        ${setup}
        tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()))
            .visible(false).focused(false).data_directory(lab_root().join(format!("wv-{}", std::process::id())))
            .additional_browser_args("--disable-background-networking --disable-component-update --disable-sync")
            .build()?;
        ${attach}
        Ok(())
        })
        .invoke_handler(tauri::generate_handler![lab_ready, lab_finish, commands::get_supervisor_status,
            commands::start_supervisor, commands::stop_supervisor, commands::get_sidecar_statuses,
            commands::download_update, commands::install_update])
        .run(tauri::generate_context!()).expect("test window failed");
    }
    ${read('scripts/update-lab/fixture.rs')}`;
  });
  edit('src/svc_legacy.rs', s => section(s, '#[path = "engine/mod.rs"]', 'use clap::Parser;') + `
    use crate::engine::{Supervisor, TgProxyManager};
    #[tokio::main]
    async fn main() {
        ${guard}
        let root = std::path::PathBuf::from(std::env::var_os("Z2_LAB_ROOT").unwrap());
        let supervisor = Arc::new(Supervisor::new().unwrap());
        let bridge = Arc::new(TgProxyManager::new(supervisor.clone()));
        let server = svc_server::run_pipe_server(supervisor, bridge, Arc::new(svc_server::PipeSink::new()));
        tokio::select! {
            _ = server => (),
            _ = async {
                // The uncompressed debug ZIP is over 200 MiB. On slower
                // machines two debug SHA-256 passes alone can exceed a minute.
                for _ in 0..6000 {
                    if root.join("finish").exists() { break; }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            } => (),
        }
    }
    ` + s.slice(s.indexOf('impl engine_api::Engine for Supervisor')));
  edit('src/engine/supervisor.rs', s => s
    .replace(section(s, '        let capture_state = (cfg!(windows)', '        drop(state_guard);'), '        let capture_state = None;\n')
    .replace(section(s, '        let generation = {\n            let mut current = self.generation.write();', '    /// Start body, run with'), `
        let _guard = self.lifecycle.lock().await;
        *self.active_pid.write() = Some(std::process::id());
        *self.active_strategy.write() = strategy_id;
        *self.state.write() = SupervisorState::Running;
        Ok(())
    }
    `)
    .replace(section(s, '        // A user stop cancels any pending', '    /// Comprehensive list of domains'), `
        let _guard = self.lifecycle.lock().await;
        *self.active_pid.write() = None;
        *self.active_strategy.write() = None;
        *self.state.write() = SupervisorState::Stopped;
        Ok(())
    }
    `));
  edit('src/svc_server.rs', s => s.replace('                match msg {', `
                let root = std::path::PathBuf::from(std::env::var_os("Z2_LAB_ROOT").unwrap());
                let mode = std::env::var("Z2_LAB_MODE").unwrap();
                {
                    use std::io::Write;
                    static TRACE: std::sync::Mutex<()> = std::sync::Mutex::new(());
                    let _lock = TRACE.lock().unwrap();
                    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(root.join("wire.jsonl")).unwrap();
                    writeln!(file, "{}", serde_json::to_string(&msg).unwrap()).unwrap();
                }
                if matches!(msg, ClientMessage::ShutdownIfIdle) {
                    if mode == "race" || mode == "disconnect-switch" {
                        supervisor.clone().start_engine((Some("manual".into()), None)).await.unwrap();
                    }
                    if mode == "legacy" {
                        write_msg(&writer, &ServerMessage::err("bad command: unknown variant")).await.unwrap();
                        continue;
                    }
                    if mode.starts_with("disconnect") { break; }
                }
                match msg {`));
  // Only the test service can emulate the engine. A local fallback would
  // invalidate the IPC assertions, even if it returned the same status.
  edit('src/svc_client.rs', s => s.replace('Self::Local(s) => s.clone().start(strategy_id, custom_args).await.map_err(|e| e.to_string()),',
    'Self::Local(_) => Err("Unexpected local engine start".into()),'));
  edit('src/platform/windows/updater.rs', s => s.replace(section(s, 'pub async fn download_update(', 'fn validate_package('),
    read('scripts/update-lab/archive.rs') + '\n'));
  const args = ['build', '--offline', '--locked', '--bin', 'update-lab-gui', '--bin', 'update-lab-svc', '--target-dir', target];
  const compiled = spawnSync('cargo', args, { cwd: crate, windowsHide: true, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  writeFileSync(log, [compiled.stdout, compiled.stderr, compiled.error?.message].filter(Boolean).join('\n'));
  if (compiled.error || compiled.status !== 0) {
    const excerpt = read(log).split('\n').filter((line, i, lines) => lines.slice(Math.max(i - 7, 0), i + 1).some(l => l.startsWith('error'))).slice(0, 50).join('\n');
    throw Error(excerpt || compiled.error?.message || `Cargo exited ${compiled.status}. See ${log}`);
  }
  for (const name of ['gui', 'svc']) {
    const exe = join(target, 'debug', `update-lab-${name}.exe`);
    assert(readFileSync(exe).includes(Buffer.from(pipe)), 'wrong binary');
    copyFileSync(exe, join(root, `${name}.exe`));
  }
  execFileSync('rustc', ['--crate-name', 'marker', '-', '-o', join(root, 'marker.exe')], {
    cwd: root, windowsHide: true, input: `#![windows_subsystem="windows"]
    fn main() {
        std::process::exit(42);
    }` });
}

async function until(condition, timeout = 35000) {
  const end = Date.now() + timeout;
  while (!await condition()) {
    assert(Date.now() < end, 'test timeout');
    await delay(100);
  }
}

async function scenario(mode, expected, profile, actions) {
  const success = mode.startsWith('success');
  const resume = mode.startsWith('resume-');
  const dir = join(root, mode);
  const install = join(dir, 'Тест обновления');
  const backup = `${install}.bak`;
  const env = { ...process.env, TMP: dir, TEMP: dir, Z2_LAB_ROOT: dir, Z2_LAB_MODE: mode };
  for (const path of [install, backup]) mkdirSync(join(path, 'bin'), { recursive: true });
  mkdirSync(join(install, 'configs'));
  writeFileSync(join(install, 'configs/network_profiles.json'), '{"generation":3,"profiles":[]}');
  for (const name of ['zapret2.exe', 'zapret2-svc.exe']) writeFileSync(join(backup, name), 'older');
  writeFileSync(join(install, 'installed.txt'), 'preserve-me');
  copyFileSync(join(root, 'gui.exe'), join(install, 'zapret2.exe'));
  copyFileSync(join(root, 'svc.exe'), join(install, 'zapret2-svc.exe'));
  copyFileSync(join(root, 'marker.exe'), join(dir, 'marker.exe'));
  const loader = join(target, 'debug', 'WebView2Loader.dll');
  if (existsSync(loader)) copyFileSync(loader, join(install, 'WebView2Loader.dll'));
  const start = name => spawn(join(install, name), [], { cwd: install, windowsHide: true, env, stdio: 'ignore' });
  const svc = start('zapret2-svc.exe');
  const closed = once(svc, 'exit');
  try {
    await until(() => new Promise(resolve => {
      assert.equal(svc.exitCode, null, 'fixture service unavailable');
      const socket = connect(`\\\\.\\pipe\\${pipe}`);
      socket.once('connect', () => { socket.destroy(); resolve(true); });
      socket.once('error', () => resolve(false));
    }), 5000);
    // Exercise the launched GUI directly so we control exactly when (or
    // whether) the helper approves resuming the previous profile.
    const gui = resume ? spawn(join(install, 'zapret2.exe'), ['--update-resume=original'], {
      cwd: install, windowsHide: true, env, stdio: ['pipe', 'ignore', 'ignore'],
    }) : start('zapret2.exe');
    const done = once(gui, 'exit');
    try {
      const report = join(dir, 'result.json');
      const helperLog = join(dir, 'zapret2-update.log');
      if (resume) {
        await until(() => existsSync(join(dir, 'ready-for-grant')) || existsSync(report));
        assert(!existsSync(report), 'GUI finished before helper confirmation');
        gui.stdin.end(mode === 'resume-eof' ? '' : mode === 'resume-invalid' ? 'N' : 'Y');
      }
      await until(() => {
        if (gui.exitCode !== null && gui.exitCode !== 0) {
          const uacError = join(dir, 'uac-error.txt');
          if (uac && existsSync(uacError)) throw Error(read(uacError));
          throw Error(`${mode}: GUI exited ${gui.exitCode}`);
        }
        return existsSync(report);
      }, success ? 240000 : 35000);
      assert.equal((await done)[0], 0);
      const { result, status } = JSON.parse(read(report));
      assert.equal(result, expected, `${mode}: ${result}; ${existsSync(helperLog) ? read(helperLog) : 'no helper log'}`);
      if (expected === 'relaunch') {
        const logEntry = success ? 'update applied' : 'Application exited early';
        await until(() => existsSync(helperLog) && read(helperLog).includes(logEntry));
      }
      assert.equal(existsSync(join(install, 'candidate')), success);
      assert.equal(status?.state, profile ? 'running' : 'stopped');
      assert.equal(status.active_strategy, profile);
      if (profile && expected !== 'relaunch') assert.equal(status.pid, svc.pid);
      if (profile && expected === 'relaunch') assert(status.pid > 0 && status.pid !== svc.pid);
      const wire = read(join(dir, 'wire.jsonl')).trim().split('\n').map(line => JSON.parse(line));
      const changes = wire.map(m => m.cmd === 'start' ? `start:${m.strategy_id}` : m.cmd)
        .filter(c => !['hello', 'subscribe', 'get-status'].includes(c));
      assert.deepEqual(changes, actions);
      if (mode.startsWith('disconnect')) {
        const after = wire.slice(wire.findIndex(m => m.cmd === 'shutdown-if-idle') + 1);
        assert.equal(after[0].cmd, 'hello');
        assert(after.some(m => m.cmd === 'get-status'));
      }
      assert.equal(read(join(install, 'installed.txt')), 'preserve-me');
      assert.equal(read(join(install, 'configs/network_profiles.json')), '{"generation":3,"profiles":[]}');
      if (uac) {
        const pids = ['requested', 'elevated-parent', 'elevated-helper', 'elevated-candidate']
          .map(name => Number(read(join(dir, name))));
        assert.equal(pids[0], gui.pid);
        assert(pids.every(pid => Number.isSafeInteger(pid) && pid > 0));
        assert.equal(new Set(pids).size, 4);
        console.log('PASS UAC: standard GUI -> elevated GUI -> elevated helper -> elevated test candidate');
      }
      const rotated = readdirSync(dir).filter(n => n.includes('.bak.previous-'));
      assert.equal(rotated.length, Number(success));
      assert.equal(read(join(success ? join(dir, rotated[0]) : backup, 'zapret2.exe')), 'older');
      if (success) assert.equal(read(join(backup, 'installed.txt')), 'preserve-me');
      console.log('PASS', mode, changes.join(' → '), expected, profile ?? 'idle');
    } finally {
      if (gui.exitCode === null) gui.kill();
    }
  } finally {
    writeFileSync(join(dir, 'finish'), 'yes');
    await closed;
    await until(() => new Promise(resolve => {
      const socket = connect(`\\\\.\\pipe\\${pipe}`);
      socket.once('connect', () => { socket.destroy(); resolve(false); });
      socket.once('error', err => resolve(err.code === 'ENOENT'));
    }), 5000);
  }
  // Keep compact evidence from passed scenarios until the whole suite passes,
  // without retaining many copies of the large debug EXEs and ZIPs in CI.
  const evidence = join(root, `evidence-${mode}`);
  mkdirSync(evidence);
  for (const name of ['result.json', 'wire.jsonl', 'zapret2-update.log']) {
    if (existsSync(join(dir, name))) copyFileSync(join(dir, name), join(evidence, name));
  }
  await rm(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 });
}

await compile();
console.log('Built isolated GUI and service');
const started = 'start:original';
const shutdown = 'shutdown-if-idle';
if (uac) {
  await scenario('success', 'relaunch', 'original', [started, 'stop', shutdown, started]);
} else {
  await scenario('switch', 'ENGINE_CHANGED', 'manual', [started, 'start:manual']);
  await scenario('stop', 'ENGINE_CHANGED', null, [started, 'stop']);
  await scenario('tamper', 'restored', 'original', [started, 'stop', started]);
  await scenario('race', 'changed', 'manual', [started, 'stop', shutdown]);
  await scenario('legacy', 'restored', 'original', [started, 'stop', shutdown, started]);
  await scenario('disconnect', 'restored', 'original', [started, 'stop', shutdown, started]);
  await scenario('disconnect-switch', 'changed', 'manual', [started, 'stop', shutdown]);
  await scenario('rollback', 'relaunch', 'original', [started, 'stop', shutdown, started]);
  await scenario('idle', 'relaunch', null, [shutdown]);
  await scenario('success', 'relaunch', 'original', [started, 'stop', shutdown, started]);
  await scenario('success-idle', 'relaunch', null, [shutdown]);
  await scenario('resume-eof', 'confirmed', null, []);
  await scenario('resume-invalid', 'confirmed', null, []);
  await scenario('resume-switch', 'confirmed', 'manual', ['start:manual']);
  await scenario('resume-stop', 'confirmed', null, ['start:manual', 'stop']);
  await scenario('resume-active', 'confirmed', 'original', [started]);
}
// Chromium can release its files after the GUI process has exited. Asynchronous
// retries let it finish; only this invocation's mkdtemp directory is removed.
await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 });
