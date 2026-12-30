// Lab-only recipe. Importing or running this file never starts an engine,
// writes settings, changes lists, or makes network requests.
import { readFileSync, statSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const lab = fileURLToPath(new URL('./', import.meta.url));
export const ROBLOX_CIDRS = Object.freeze(['128.116.0.0/17']);
export const ROBLOX_PORTS = '49152-65535';
export const ROBLOX_VARIANTS = Object.freeze(['control', 'fake-2', 'fake-6']);
const destinationFilter = '(ip.DstAddr >= 128.116.0.0 and ip.DstAddr <= 128.116.127.255)';

function requiredFile(path) {
  const absolute = resolve(path);
  // These paths become single argv items, not shell strings or engine options.
  if (['\r', '\n', '\0'].some(char => absolute.includes(char))) throw new Error('Invalid resource path');
  if (!statSync(absolute).isFile()) throw new Error(`Not a file: ${absolute}`);
  return absolute.replaceAll('\\', '/');
}

export function buildRobloxProfile({ variant = 'control', listsDir = resolve(root, 'lists') } = {}) {
  if (!ROBLOX_VARIANTS.includes(variant)) throw new Error('Unknown Roblox lab variant');
  const ipset = requiredFile(resolve(lab, 'ipset-roblox.txt'));
  const networks = readFileSync(ipset, 'utf8').split(/\r?\n/)
    .map(line => line.trim()).filter(line => line && !line.startsWith('#'));
  // Keep the IP list and the WinDivert destination guard in sync. Expanding
  // coverage needs an explicit review of both, not an unverified list update.
  if (JSON.stringify(networks) !== JSON.stringify(ROBLOX_CIDRS)) {
    throw new Error('Roblox IP list differs from the reviewed destination filter');
  }
  const excludes = ['ipset-exclude.txt', 'ipset-exclude-user.txt']
    .map(name => requiredFile(resolve(listsDir, name)));
  const args = [
    '--wf-l3=ipv4',
    `--wf-udp-out=${ROBLOX_PORTS}`,
    `--wf-raw-filter=${destinationFilter}`,
  ];
  if (variant !== 'control') {
    args.push(`--lua-init=@${requiredFile(resolve(root, 'strategies/zapret-lib.lua'))}`);
    args.push(`--blob=roblox_udp:@${requiredFile(resolve(root, 'bin/ACTIVE_GAME_UDP.bin'))}`);
  }
  args.push(
    `--filter-udp=${ROBLOX_PORTS}`,
    `--ipset=${ipset}`,
    ...excludes.map(file => `--ipset-exclude=${file}`),
  );
  if (variant !== 'control') {
    args.push('--payload=all', '--out-range=n1-n3',
      `--lua-desync=fake_plain:blob=roblox_udp:repeats=${variant === 'fake-2' ? 2 : 6}`);
  }
  return {
    schema_version: 1,
    status: 'experimental_not_game_tested',
    variant,
    scope: { cidrs: [...ROBLOX_CIDRS], udp_ports: ROBLOX_PORTS, ipv6: 'not_covered', udp_443: 'untouched' },
    game_udp: 'not_tested',
    args,
  };
}

export function robloxDryRunArgs(profile) {
  // Callers use a locally built recipe, not imported JSON. Never append a second raw filter:
  // winws2 accepts one, and replacing the first could widen the real capture.
  const expectedFilter = `--wf-raw-filter=${destinationFilter}`;
  if (!Array.isArray(profile?.args) || !profile.args.every(arg => typeof arg === 'string') ||
      profile.args.filter(arg => arg === expectedFilter).length !== 1 ||
      profile.args.some(arg => /^--(?:dry-run|wf-raw(?:-[\w-]+)?)(?:=|$)/.test(arg) && arg !== expectedFilter)) {
    throw new Error('Invalid Roblox capture guard');
  }
  return ['--dry-run', ...profile.args.map(arg => arg === expectedFilter
    ? `--wf-raw-filter=false and ${destinationFilter}` : arg)];
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try {
    const argv = process.argv.slice(2);
    if (argv.length > 1 || (argv.length === 1 && !ROBLOX_VARIANTS.includes(argv[0]))) {
      throw new Error('Usage: node labs/roblox/profile.mjs [control|fake-2|fake-6]. Prints a plan only; no live mode.');
    }
    const profile = buildRobloxProfile({ variant: argv[0] ?? 'control' });
    // CLI output is deliberately dry-run-only, with no live launcher.
    const { args, ...report } = profile;
    console.log(JSON.stringify({ ...report, action: 'print_only', dry_run_args: robloxDryRunArgs({ args }) }, null, 2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
