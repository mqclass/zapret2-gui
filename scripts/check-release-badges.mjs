import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname, resolve, basename } from 'node:path';
import { summarizeReleases, renderBadge, writeBadges } from './release-badges.mjs';

const asset = (id, name, count, extra = {}) => ({ id, name, download_count: count, state: 'uploaded', ...extra });
const zip = (id, count, extra = {}) => asset(id, 'zapret2-v1.7.0-windows-x64.zip', count, extra);
const latest = assets => ({ tag_name: 'v1.7.0', draft: false, prerelease: false, assets });

test('all pages, legacy ZIP, installer and duplicate ids are counted correctly', () => {
  const a = zip(1, 100), b = asset(2, 'zapret2-windows-x64.zip', 20);
  const c = asset(3, 'zapret2-v1.7.0-windows-x64-setup.exe', 10);
  const stats = summarizeReleases([[{ assets: [a, b] }], [{ assets: [a, c] }]], latest([a, c]));
  assert.deepEqual(stats, { version: 'v1.7.0', downloads: 130, assets: 3 });
});

test('drafts, checksums, symbols, source files and unfinished uploads are excluded', () => {
  const a = zip(1, 4);
  const other = ['zapret2-v1.7.0-windows-x64.zip.sha256', 'symbols.zip', 'source.zip', 'android.apk']
    .map((name, index) => asset(index + 10, name, 999));
  const stats = summarizeReleases([{ assets: [a, ...other, zip(20, 999, { state: 'new' })] },
    { draft: true, assets: [zip(21, 999)] }], latest([a]));
  assert.equal(stats.downloads, 4);
});

test('zero is valid; missing latest or invalid API data is rejected', () => {
  const a = zip(1, 0);
  assert.equal(summarizeReleases([{ assets: [a] }], latest([a])).downloads, 0);
  for (const count of [-1, 1.5, '10', Number.MAX_SAFE_INTEGER + 1]) {
    assert.throws(() => summarizeReleases([{ assets: [zip(1, count)] }], latest([a])), /Invalid/);
  }
  assert.throws(() => summarizeReleases([], latest([a])), /Missing latest/);
  assert.throws(() => summarizeReleases([{ assets: [a] }], { ...latest([a]), prerelease: true }), /stable/);
  assert.throws(() => summarizeReleases([{ assets: [a] }], { ...latest([a]), tag_name: '<script>' }), /stable/);
  assert.throws(() => summarizeReleases({}, latest([a])), /pages/);
});

test('four-part historical tags and total overflow are handled', () => {
  const a = asset(1, 'zapret2-v1.0.5.2-windows-x64.zip', 1);
  assert.equal(summarizeReleases([{ assets: [a] }], { ...latest([a]), tag_name: 'v1.0.5.2' }).downloads, 1);
  assert.throws(() => summarizeReleases([{ assets: [zip(1, Number.MAX_SAFE_INTEGER), zip(2, 1)] }], latest([a])), /too large/);
});

test('SVG output escapes labels and values', () => {
  const svg = renderBadge('A&B', '<10"', 50, '#475569');
  assert.ok(svg.includes('A&amp;B'));
  assert.ok(svg.includes('&lt;10&quot;'));
  assert.ok(!svg.includes('<10'));
});

test('failed input validation preserves the last working badges', t => {
  const root = mkdtempSync(join(tmpdir(), 'z2-badge-check-'));
  t.after(() => {
    assert.equal(dirname(resolve(root)), resolve(tmpdir()));
    assert.ok(basename(root).startsWith('z2-badge-check-'));
    rmSync(root, { recursive: true, force: true });
  });
  const a = zip(1, 100);
  writeBadges([{ assets: [a] }], latest([a]), root);
  const original = readFileSync(join(root, 'downloads.svg'), 'utf8');
  assert.ok(original.includes('100'));
  assert.throws(() => writeBadges([], latest([a]), root));
  assert.equal(readFileSync(join(root, 'downloads.svg'), 'utf8'), original);
  for (const name of ['windows.svg', 'downloads-en.svg']) assert.ok(readFileSync(join(root, name), 'utf8').includes('<svg'));
});
