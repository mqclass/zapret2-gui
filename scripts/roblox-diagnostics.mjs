// Read-only, opt-in checks. No login, game packets, profile changes or port scans.
import { pathToFileURL } from 'node:url';

export const ROBLOX_ENDPOINTS = Object.freeze([
  Object.freeze({ id: 'site', url: 'https://www.roblox.com/', maxBytes: 96 * 1024 }),
  Object.freeze({ id: 'client', url: 'https://clientsettingscdn.roblox.com/v2/client-version/WindowsPlayer/channel/LIVE', maxBytes: 4096 }),
  Object.freeze({ id: 'cdn', url: 'https://setup.rbxcdn.com/version', maxBytes: 256 }),
]);

function validBody(id, type, body) {
  if (id === 'site') {
    const title = body.match(/<title\b[^>]*>([\s\S]*?)<\/title>/i)?.[1] ?? '';
    // Roblox's real landing page loads captcha scripts too. Only a challenge
    // page title is a rejection; the word in an unrelated script is not one.
    return type === 'text/html' && /\broblox\b/i.test(title)
      && !/captcha|access denied|verify|just a moment/i.test(title)
      && /<meta\b[^>]*\bdata-internal-page-name\s*=\s*["'][^"']+["']/i.test(body)
      && /<meta\b[^>]*\bproperty\s*=\s*["']og:site_name["'][^>]*\bcontent\s*=\s*["']Roblox["']/i.test(body);
  }
  if (id === 'client') {
    if (type !== 'application/json') return false;
    try {
      const value = JSON.parse(body);
      return typeof value?.version === 'string' && /^\d+(?:\.\d+){2,4}$/.test(value.version)
        && typeof value.clientVersionUpload === 'string' && /^version-[a-f0-9]{16}$/i.test(value.clientVersionUpload);
    } catch { return false; }
  }
  return id === 'cdn' && type === 'text/plain' && /^version-[a-f0-9]{16}$/i.test(body.trim());
}

async function boundedBody(response, limit, prefixOnly) {
  if (!response.body) return { body: '', oversized: false };
  const reader = response.body.getReader();
  const chunks = [];
  let length = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      const remaining = limit - length;
      if (value.byteLength > remaining && !prefixOnly) return { body: '', oversized: true };
      const take = Math.min(remaining, value.byteLength);
      chunks.push(value.slice(0, take));
      length += take;
      if (prefixOnly && length === limit) break;
    }
    return { body: Buffer.concat(chunks, length).toString('utf8'), oversized: false };
  } finally {
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

export async function probeRobloxEndpoint(endpoint, { fetchImpl = fetch, timeoutMs = 8000 } = {}) {
  if (!ROBLOX_ENDPOINTS.includes(endpoint)) throw Error('Unknown Roblox endpoint');
  if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 30000) throw Error('Invalid timeout');
  const started = performance.now();
  let http_status = null;
  let status;
  try {
    const response = await fetchImpl(endpoint.url, {
      redirect: 'manual', credentials: 'omit', cache: 'no-store',
      signal: AbortSignal.timeout(timeoutMs),
      headers: { Accept: endpoint.id === 'site' ? 'text/html' : endpoint.id === 'client' ? 'application/json' : 'text/plain' },
    });
    http_status = response.status;
    if (http_status !== 200) {
      status = http_status === 429 ? 'rate_limited' : http_status >= 300 && http_status < 400 ? 'redirect' : 'http_error';
      await response.body?.cancel().catch(() => {});
    } else {
      const type = (response.headers.get('content-type') ?? '').split(';')[0].trim().toLowerCase();
      const sample = await boundedBody(response, endpoint.maxBytes, endpoint.id === 'site');
      status = sample.oversized ? 'too_large' : validBody(endpoint.id, type, sample.body) ? 'received' : 'unexpected_content';
    }
  } catch (error) {
    status = ['TimeoutError', 'AbortError'].includes(error?.name) ? 'timeout' : 'network_error';
  }
  // Neither response bodies nor exception messages are safe diagnostic fields.
  return { status, http_status, elapsed_ms: Math.max(0, Math.round(performance.now() - started)) };
}

export async function diagnoseRoblox(options = {}) {
  const endpoints = ROBLOX_ENDPOINTS.map(({ id, url }) => ({ id, host: new URL(url).hostname, attempts: [] }));
  let stopped_on_rate_limit = false;
  for (let index = 0; index < endpoints.length; index++) {
    for (let attempt = 0; attempt < 2; attempt++) {
      const result = await probeRobloxEndpoint(ROBLOX_ENDPOINTS[index], options);
      endpoints[index].attempts.push(result);
      if (result.status === 'rate_limited') { stopped_on_rate_limit = true; break; }
    }
    if (stopped_on_rate_limit) break;
  }
  return {
    schema_version: 1, scope: 'public_https_only', route: 'current_connection_unverified',
    game_udp: 'not_tested', login: 'not_tested', fps: 'not_tested',
    stopped_on_rate_limit, endpoints,
  };
}

export function formatRobloxReport(report) {
  const labels = { site: 'Страница Roblox', client: 'Метаданные клиента', cdn: 'Манифест CDN' };
  const statuses = {
    received: 'ожидаемый ответ получен', rate_limited: 'ограничение запросов', redirect: 'перенаправление, не проверено',
    http_error: 'ошибка HTTP', too_large: 'ответ больше лимита', unexpected_content: 'неожиданное содержимое',
    timeout: 'тайм-аут', network_error: 'ошибка подключения или чтения',
  };
  return [
    'Roblox · только публичные HTTPS-запросы, текущее подключение',
    ...report.endpoints.map(endpoint => `${labels[endpoint.id]} (${endpoint.host}): ${endpoint.attempts.map(result =>
      `${statuses[result.status]}${result.http_status === null ? '' : `, HTTP ${result.http_status}`}, ${result.elapsed_ms} мс`).join(' / ') || 'не проверено'}`),
    ...(report.stopped_on_rate_limit ? ['HTTP 429: дальнейшие запросы остановлены.'] : []),
    'Вход в аккаунт, игровой UDP, пинг в игре, потери пакетов и FPS не проверялись.',
    'Ответ CDN относится только к небольшому манифесту, не к загрузке карты.',
    'VPN/прокси могут влиять на результат; путь запросов этим тестом не устанавливается.',
    'Настройки, профили, DNS, hosts и брандмауэр не изменялись.',
  ].join('\n');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  if (args.includes('--help') || !args.length) {
    console.log('node scripts/roblox-diagnostics.mjs --live [--json]\nТолько чтение: до 6 публичных HTTPS-запросов. Игровой UDP и FPS не измеряются.');
  } else if (!args.includes('--live') || args.some(arg => !['--live', '--json'].includes(arg))) {
    console.error('Используй --live [--json] или --help.');
    process.exitCode = 2;
  } else {
    const report = await diagnoseRoblox();
    console.log(args.includes('--json') ? JSON.stringify(report, null, 2) : formatRobloxReport(report));
    process.exitCode = report.endpoints.every(endpoint => endpoint.attempts.length === 2
      && endpoint.attempts.every(result => result.status === 'received')) ? 0 : 1;
  }
}
