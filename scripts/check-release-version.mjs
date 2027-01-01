// Run before npm ci: node scripts/check-release-version.mjs
import { readFileSync } from 'node:fs';

const read = path => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8').replace(/^\uFEFF/, '');
const errors = [];
function check(label, actual, expected) {
  if (actual !== expected) {
    errors.push(`${label}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual) ?? '<missing>'}`);
  }
}

// Only read single-line string fields inside the requested Cargo table.
function field(table, key) {
  return table?.match(new RegExp(`^[ \\t]*${key}[ \\t]*=[ \\t]*(["'])([^"'\\r\\n]+)\\1[ \\t]*(?:#.*)?$`, 'm'))?.[2];
}

const pkg = JSON.parse(read('package.json'));
const lock = JSON.parse(read('package-lock.json'));
const tauri = JSON.parse(read('src-tauri/tauri.conf.json'));
const version = pkg.version;
// Windows installer accepts a three-part version with an optional prerelease.
if (typeof version !== 'string' || !/^\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?$/.test(version)) {
  errors.push(`package.json version: invalid Windows release version ${JSON.stringify(version)}`);
}
check('package.json name', pkg.name, 'zapret2-gui');
for (const [label, entry] of [['package-lock.json', lock], ['package-lock.json packages[""]', lock.packages?.['']]]) {
  check(`${label} name`, entry?.name, pkg.name);
  check(`${label} version`, entry?.version, version);
}
check('src-tauri/tauri.conf.json productName', tauri.productName, 'zapret2');
check('src-tauri/tauri.conf.json version', tauri.version, version);

const crate = 'zapret2-supervisor';
const cargo = read('src-tauri/Cargo.toml').split(/^(?=[ \t]*\[)/m)
  .find(table => /^[ \t]*\[package\][ \t]*(?:#.*)?$/m.test(table));
check('src-tauri/Cargo.toml [package] name', field(cargo, 'name'), crate);
check('src-tauri/Cargo.toml [package] default-run', field(cargo, 'default-run'), crate);
check('src-tauri/Cargo.toml [package] version', field(cargo, 'version'), version);

// The lockfile also has a format version and unrelated crates at the app version.
const local = read('src-tauri/Cargo.lock').split(/^[ \t]*\[\[package\]\][ \t]*(?:#.*)?$/m)
  .slice(1).filter(table => field(table, 'name') === crate && !/^[ \t]*source\s*=/m.test(table));
check(`src-tauri/Cargo.lock local entries for ${crate}`, local.length, 1);
if (local.length === 1) check(`src-tauri/Cargo.lock ${crate} version`, field(local[0], 'version'), version);

for (const lang of ['ru', 'en', 'uk']) {
  const path = `src/i18n/${lang}.ts`;
  const displayed = read(path).match(/^\s*version:\s*["']v?([^"'\r\n]+)["']/m)?.[1];
  check(`${path} version`, displayed, version);
}

if (errors.length) {
  console.error(errors.join('\n'));
  process.exitCode = 1;
} else {
  console.log(`Windows release ${version}: ${pkg.name}, ${crate}, ${tauri.productName} and ru/en/uk agree.`);
}
