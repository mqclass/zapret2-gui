// Generate checked-in README badges from public GitHub Releases data (all pages).
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const windowsAsset = /^zapret2-(?:v[\w.-]+-)?windows-x64(?:-setup\.exe|\.zip)$/i;

export function summarizeReleases(pages, latest) {
  if (!Array.isArray(pages)) throw new Error('Expected release pages');
  const releases = pages.flat();
  const version = latest?.tag_name;
  if (latest?.draft || latest?.prerelease || !/^v\d+\.\d+\.\d+(?:\.\d+)?$/.test(version) || !Array.isArray(latest.assets)) {
    throw new Error('Unexpected stable release data');
  }
  let downloads = 0;
  const seen = new Set();
  for (const release of releases) {
    if (!release || typeof release !== 'object') throw new Error('Invalid release');
    if (release.draft) continue;
    if (!Array.isArray(release.assets)) throw new Error('Missing release assets');
    for (const asset of release.assets) {
      if (!asset || typeof asset.name !== 'string' || !windowsAsset.test(asset.name) || asset.state !== 'uploaded') continue;
      if (!Number.isSafeInteger(asset.id) || asset.id <= 0 ||
          !Number.isSafeInteger(asset.download_count) || asset.download_count < 0) {
        throw new Error('Invalid release asset count or id');
      }
      if (seen.has(asset.id)) continue;
      seen.add(asset.id);
      downloads += asset.download_count;
      if (!Number.isSafeInteger(downloads)) throw new Error('Download total is too large');
    }
  }
  if (!latest.assets.some(asset => windowsAsset.test(asset?.name ?? '') && seen.has(asset.id))) {
    throw new Error('Missing latest Windows release files; keeping previous badges');
  }
  return { version, downloads, assets: seen.size };
}

const xml = value => String(value).replace(/[&<>"']/g, ch =>
  ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&apos;' })[ch]);

export function renderBadge(label, value, labelWidth, color) {
  const right = String(value).length * 8 + 12;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${labelWidth + right}" height="20" role="img" aria-label="${xml(label)}: ${xml(value)}">
  <title>${xml(label)}: ${xml(value)}</title>
  <path fill="#555" d="M0 0h${labelWidth}v20H0z"/>
  <path fill="${xml(color)}" d="M${labelWidth} 0h${right}v20H${labelWidth}z"/>
  <g fill="white" font-family="Verdana,DejaVu Sans,sans-serif" font-size="11" text-anchor="middle">
    <text x="${labelWidth / 2}" y="14">${xml(label)}</text>
    <text x="${labelWidth + right / 2}" y="14">${xml(value)}</text>
  </g>
</svg>
`;
}

export function writeBadges(pages, latest, output) {
  // Validate everything before touching the last good snapshot.
  const stats = summarizeReleases(pages, latest);
  mkdirSync(output, { recursive: true });
  const badges = [
    ['windows.svg', 'Windows x64', stats.version, 88, '#ea580c'],
    ['downloads.svg', 'Загрузки', stats.downloads.toLocaleString('ru-RU'), 68, '#475569'],
    ['downloads-en.svg', 'Downloads', stats.downloads.toLocaleString('en-US'), 76, '#475569'],
  ];
  for (const [file, ...args] of badges) writeFileSync(join(output, file), renderBadge(...args), 'utf8');
  return stats;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [releasesPath, latestPath, output] = process.argv.slice(2);
  if (!releasesPath || !latestPath || !output) throw new Error('Usage: node scripts/release-badges.mjs releases.json latest.json output-directory');
  const read = file => JSON.parse(readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  const stats = writeBadges(read(releasesPath), read(latestPath), output);
  console.log(`${stats.version}: ${stats.downloads} downloads across ${stats.assets} Windows files`);
}
