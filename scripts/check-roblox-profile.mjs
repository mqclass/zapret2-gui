// Offline recipe tests. An explicitly supplied engine is used ONLY in dry-run,
// in a fresh directory containing three pinned binaries and NO driver.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildRobloxProfile, robloxDryRunArgs, ROBLOX_CIDRS, ROBLOX_PORTS, ROBLOX_VARIANTS } from '../labs/roblox/profile.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const cli = join(root, 'labs/roblox/profile.mjs');
const options = process.argv.slice(2);
if (options.length && (options.length !== 2 || options[0] !== '--engine' || !options[1])) {
  console.error('Usage: node scripts/check-roblox-profile.mjs [--engine <verified winws2.exe>]');
  process.exit(2);
}
let passed = 0;
function check(name, action) {
  action();
  console.log('PASS Roblox lab:', name);
  passed++;
}
function runCli(args, cwd = root) {
  const result = spawnSync(process.execPath, [cli, ...args], {
    cwd, windowsHide: true, encoding: 'utf8', timeout: 10000,
  });
  if (result.error) throw result.error;
  return result;
}

check('fixed reviewed CIDR, high UDP ports, no claim about gameplay', () => {
  assert.deepEqual(ROBLOX_CIDRS, ['128.116.0.0/17']);
  assert.equal(ROBLOX_PORTS, '49152-65535');
  for (const variant of ROBLOX_VARIANTS) {
    const profile = buildRobloxProfile({ variant });
    assert.equal(profile.status, 'experimental_not_game_tested');
    assert.equal(profile.game_udp, 'not_tested');
    assert.equal(profile.scope.ipv6, 'not_covered');
    assert.equal(profile.scope.udp_443, 'untouched');
  }
});
check('capture itself is address-limited, not just the desync section', () => {
  for (const variant of ROBLOX_VARIANTS) {
    const { args } = buildRobloxProfile({ variant });
    assert(args.includes('--wf-l3=ipv4'));
    assert(args.includes('--wf-udp-out=49152-65535'));
    assert(args.includes('--wf-raw-filter=(ip.DstAddr >= 128.116.0.0 and ip.DstAddr <= 128.116.127.255)'));
    assert(args.includes('--filter-udp=49152-65535'));
    assert.equal(args.filter(arg => arg.startsWith('--ipset=')).length, 1);
    assert(args.some(arg => arg.endsWith('/labs/roblox/ipset-roblox.txt')));
    assert(!args.some(arg => /ipset-all|hostlist|--new|--wf-tcp|--filter-tcp|--wf-raw-part|--wf-udp-in|=drop|=udplen/.test(arg)));
  }
});
check('control has no desync, fake variants are capped at the first three packets', () => {
  const control = buildRobloxProfile();
  assert.equal(control.variant, 'control');
  assert(!control.args.some(arg => /lua|blob|payload|out-range/.test(arg)));
  for (const count of [2, 6]) {
    const { args } = buildRobloxProfile({ variant: `fake-${count}` });
    assert(args.includes('--out-range=n1-n3'));
    assert(args.includes('--payload=all'));
    assert(args.includes(`--lua-desync=fake_plain:blob=roblox_udp:repeats=${count}`));
    assert.equal(args.filter(arg => arg.startsWith('--lua-init=')).length, 1);
    assert(args.some(arg => arg.endsWith('/strategies/zapret-lib.lua')));
    assert(!args.some(arg => /zapret-(?:prism|yt4k|sites-light)\.lua/.test(arg)));
  }
});
check('unknown variants and arbitrary engine options are rejected', () => {
  for (const variant of ['fake-12', 'full', '--wf-raw=true', '', null, 6]) {
    assert.throws(() => buildRobloxProfile({ variant }), /Unknown/);
  }
});
check('fresh arrays prevent mutation of subsequent plans', () => {
  const first = buildRobloxProfile();
  first.args.length = 0;
  first.scope.cidrs.push('0.0.0.0/0');
  assert(buildRobloxProfile().args.length > 0);
  assert.deepEqual(buildRobloxProfile().scope.cidrs, ['128.116.0.0/17']);
});
check('dry-run keeps the destination guard AND disables capture', () => {
  for (const variant of ROBLOX_VARIANTS) {
    const profile = buildRobloxProfile({ variant });
    const before = [...profile.args];
    const args = robloxDryRunArgs(profile);
    assert.equal(args[0], '--dry-run');
    assert.deepEqual(profile.args, before);
    const filters = args.filter(arg => arg.startsWith('--wf-raw-filter='));
    assert.deepEqual(filters, ['--wf-raw-filter=false and (ip.DstAddr >= 128.116.0.0 and ip.DstAddr <= 128.116.127.255)']);
  }
});
check('missing or conflicting raw filters fail closed', () => {
  const { args } = buildRobloxProfile();
  for (const bad of [null, {}, { args: [] }, { args: 'bad' }, { args: [...args, null] },
    { args: [...args, '--wf-raw=true'] }, { args: [...args, '--wf-raw-filter=true'] },
    { args: [...args, '--wf-raw-part=true'] }, { args: [...args, '--dry-run=false'] },
    { args: [...args, args.find(arg => arg.startsWith('--wf-raw-filter='))] }]) {
    assert.throws(() => robloxDryRunArgs(bad), /guard/);
  }
});

const temp = mkdtempSync(join(tmpdir(), 'z2-roblox-profile-'));
try {
  const lists = join(temp, 'Стенд списков с пробелами');
  mkdirSync(lists);
  const exclude = '# Keep this user file byte-for-byte\n128.116.12.34/32\n';
  writeFileSync(join(lists, 'ipset-exclude.txt'), '10.0.0.0/8\n');
  writeFileSync(join(lists, 'ipset-exclude-user.txt'), exclude);
  check('chosen installation exclusions are required and never overwritten', () => {
    for (const variant of ROBLOX_VARIANTS) {
      const { args } = buildRobloxProfile({ variant, listsDir: lists });
      const excludes = args.filter(arg => arg.startsWith('--ipset-exclude='));
      assert.equal(excludes.length, 2);
      assert(excludes.includes(`--ipset-exclude=${join(lists, 'ipset-exclude-user.txt').replaceAll('\\', '/')}`));
    }
    assert.equal(readFileSync(join(lists, 'ipset-exclude-user.txt'), 'utf8'), exclude);
    assert.throws(() => buildRobloxProfile({ listsDir: temp }), /ENOENT/);
    assert.throws(() => buildRobloxProfile({ listsDir: `${temp}\ninvalid` }), /Invalid resource path/);
  });
  check('CLI defaults to printing a dry-run plan, independent of working directory', () => {
    for (const variant of ROBLOX_VARIANTS) {
      const result = runCli([variant], temp);
      assert.equal(result.status, 0, result.stderr);
      const report = JSON.parse(result.stdout);
      assert.equal(report.action, 'print_only');
      assert.equal(report.game_udp, 'not_tested');
      assert.equal(report.variant, variant);
      assert(!('args' in report));
      assert.equal(report.dry_run_args[0], '--dry-run');
    }
    assert.equal(JSON.parse(runCli([]).stdout).variant, 'control');
  });
  check('CLI has no activation, live launch or arbitrary arguments', () => {
    for (const args of [['--live'], ['--engine', 'unknown.exe'], ['fake-2', '--live'], ['fake-12']]) {
      const result = runCli(args);
      assert.equal(result.status, 2);
      assert.equal(result.stdout, '');
      assert.match(result.stderr, /no live mode/);
    }
    const source = readFileSync(cli, 'utf8');
    assert(!/child_process|fetch\(|writeFile|createServer|process\.env/.test(source));
  });

  if (options.length) {
    check('pinned v1.0.9 engine accepts all three variants without a driver or capture', () => {
      assert.equal(process.platform, 'win32', 'Engine dry-run requires Windows');
      const engine = resolve(options[1]);
      // File hashes from the archive pinned by scripts/setup_binaries.ps1
      // (e0c9bcc6...e47789f); these are NOT hashes supplied with a new download.
      const pins = {
        'winws2.exe': '9f03a077ddf22cc5704176bd5c2bcbf54246f83bf3f04d001301f91e2408ed2d',
        'cygwin1.dll': '103104a52e5293ce418944725df19e2bf81ad9269b9a120d71d39028e821499b',
        'WinDivert.dll': '16abd6a029e65557c6a309bea7b13bf81fff4e193567582e1cddbf6719f323e0',
      };
      const isolated = join(temp, 'engine');
      mkdirSync(isolated);
      for (const [name, expected] of Object.entries(pins)) {
        const source = name === 'winws2.exe' ? engine : join(dirname(engine), name);
        const actual = createHash('sha256').update(readFileSync(source)).digest('hex');
        assert.equal(actual, expected, `Unverified ${name}; refusing execution`);
        copyFileSync(source, join(isolated, name));
      }
      assert(!existsSync(join(isolated, 'WinDivert64.sys')));
      for (const variant of ROBLOX_VARIANTS) {
        const profile = buildRobloxProfile({ variant, listsDir: lists });
        // wf-save can exit before Lua initialization. Check parameters without
        // it first; then ask the same disabled run to save its compiled recipe.
        for (const extra of [[], [`--wf-save=${join(isolated, `${variant}.filter.txt`)}`]]) {
          const result = spawnSync(join(isolated, 'winws2.exe'), [...robloxDryRunArgs(profile), ...extra], {
            cwd: isolated, windowsHide: true, encoding: 'utf8', timeout: 30000,
            env: { ...process.env, __COMPAT_LAYER: 'RunAsInvoker' },
          });
          if (result.error) throw result.error;
          assert.equal(result.status, 0, `${variant}: ${result.stdout}\n${result.stderr}`);
        }
        console.log(`  dry-run ${variant}: accepted (not a game test)`);
      }
      check('real WinDivert compiler and evaluator confirm the capture boundary offline', () => {
        const filters = ROBLOX_VARIANTS.map(variant => readFileSync(join(isolated, `${variant}.filter.txt`), 'utf8'));
        assert(filters.every(filter => filter === filters[0]));
        const result = spawnSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass',
          '-File', join(root, 'scripts/check-roblox-filter.ps1'),
          '-Library', join(isolated, 'WinDivert.dll'), '-FilterFile', join(isolated, 'control.filter.txt')], {
          windowsHide: true, encoding: 'utf8', timeout: 30000,
        });
        if (result.error) throw result.error;
        assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
        assert.match(result.stdout, /14 synthetic packets checked, no traffic/);
        console.log(`  ${result.stdout.trim()}`);
      });
    });
  }
} finally {
  rmSync(temp, { recursive: true, force: true });
}
console.log(`Roblox lab: ${passed} groups passed; gameplay NOT tested`);
