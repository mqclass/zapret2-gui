// Browser-only fixtures for the Vite design preview. Never loaded in Tauri.
import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
import { emit } from '@tauri-apps/api/event';
import { readStoredAccent } from './utils/accent';
import { targets, type Target } from './utils/probeHistory';
import type { Language, Translations } from './i18n/types';
import type { AppSettings, Diagnosis, DnsStatus, EngineSnapshot, NetworkContext, ProbeEvidence, ProbeMetric, SmartHostsStatus, StrategyProbeResult, StrategyScreenResult, TelegramRoutes, TgProxyStatus, UpdatePrefs } from './types';

document.title = 'zapret2 • Демо';
document.documentElement.dataset.preview = 'true';
// The preview adapter loads before the React views, only in the browser.
// Keep these labels out of the desktop bundle and show them in both phases.
const previewLabels = {
  ru: ['Демо', 'Результаты смоделированы. Подбор не запускает движок и не меняет подключение.',
    'Демонстрация без подключения к Telegram', 'Пример задержки в демо — {ms} мс',
    'Демо: результат смоделирован. Подключение не меняется.'],
  en: ['Demo', 'These results are simulated. Auto-tune does not start the engine or change your connection.',
    'Simulate a check without contacting Telegram', 'Simulated latency • {ms} ms',
    'Demo: this result is simulated. Your connection stays unchanged.'],
  uk: ['Демо', 'Результати змодельовано. Підбір не запускає рушій і не змінює підключення.',
    'Демонстрація без підключення до Telegram', 'Приклад затримки в демо — {ms} мс',
    'Демо: результат змодельовано. Підключення не змінюється.'],
} as const;
export function previewTranslations(language: Language, locale: Translations): Translations {
  const [label, autoTuneDesc, testHint, testOk, resultHeader] = previewLabels[language];
  return {
    ...locale,
    roblox: { ...locale.roblox, title: `${label} · ${locale.roblox.title}`, scope: autoTuneDesc, snapshot: resultHeader },
    diagnostics: { ...locale.diagnostics, autoTuneModalTitle: `${label} • ${locale.diagnostics.autoTuneModalTitle}`, autoTuneDesc,
      autoTuneScope: `${autoTuneDesc} ${locale.diagnostics.autoTuneScope}`,
      autoTuneScreenScope: `${autoTuneDesc} ${locale.diagnostics.autoTuneScreenScope}`,
      comparison: { ...locale.diagnostics.comparison, hint: autoTuneDesc } },
    classifier: { ...locale.classifier, modalTitle: `${label} • ${locale.classifier.modalTitle}`, resultHeader,
      confirmRunning: `{target} · {strategy}. ${resultHeader}`, confirmStopped: `{target}. ${resultHeader}` },
    feedback: { ...locale.feedback, title: `${label} • ${locale.feedback.title}` },
    header: { ...locale.header, version: `${locale.header.version} (${label})` },
    telegram: { ...locale.telegram, testHint, testOk },
  };
}
mockWindows('main');
const strategies = [
  ['flowseal-alt', 'Flowseal ALT', 'YouTube'],
  ['flowseal-fake-tls-auto', 'Flowseal FAKE TLS AUTO', 'Discord Voice'],
  ['flowseal-alt11', 'Flowseal ALT11', 'YouTube + Discord'],
  ['flowseal-general', 'Flowseal General', 'Multisplit'],
  ['flowseal-simple-fake', 'Flowseal Simple Fake', 'Wi-Fi'],
  ['zapret2-ru-ultimate', 'zapret2 РФ Ultimate', 'YouTube 4K + Discord'],
  ...['antidpi', 'yt4k', 'discord-light', 'sites-light', 'tspu-max', 'extsplit', 'firstbyte', 'syndata', 'ipfrag']
    .map(id => [id, `zapret2 ${id}`, `zapret-${id}.lua`]),
  ...['double-fake', 'double-fake-alt', 'double-fake-alt2', 'single-fake', 'single-fake-alt',
    'hostfakesplit-ts', 'hostfakesplit-ts-alt', 'exp5', 'exp', 'alt14', 'alt15', 'alt16',
    'simple-fake-alt3', 'simple-fake-alt4', 'fake-tls-auto-alt4', 'fake-tls-auto-alt5',
    'fake-tls-auto-alt6', 'legacy10', 'legacy11', 'exp1', 'exp2', 'exp3', 'exp4', 'experimental-ts',
    'circular', 'circular1'].map(id => [`kinlay0-${id}`, `kinlay0 ${id.toUpperCase()}`, 'kinlay0']),
  ['wssize', 'YouTube WS', 'Googlevideo'],
  ['prism-ws', 'zapret2 Prism + YouTube WS', 'Prism для сайтов и WS для googlevideo.com'],
  ['clone', 'TLS Clone', 'TLS'],
  ['prism', 'zapret2 Prism', 'Разделение запроса без дополнительных TCP-фейков'],
  ['orbit', 'zapret2 Orbit', 'Обратный порядок сегментов'],
].map(([id, name, description]) => ({ id, name, description, filename: id, path: '', size_bytes: 0,
  category: id.startsWith('flowseal') ? 'flowseal' : 'zapret2', engine: id.startsWith('flowseal') ? 'winws' : 'winws2' }));
let active: string | null = null;
let started = 0;
let simulatedPid = 1000;
let engineRevision = 0;
let classifierCancelled = false;
let autostart = false;
const previewNetwork: NetworkContext = {
  id: 'demo-network', kind: 'wifi', metered: false, economy_mode: 'auto', economy: false, tunnel_route: false,
  label: '', preferred_strategy: null, preferred_strategies: {}, verified_at: null,
};
const settings: AppSettings = { split_tunnel_mode: 'full', game_filter_tcp: '1024-65535', game_filter_udp: '1024-65535',
  dns_provider: 'system', accent_color: readStoredAccent(), notifications_enabled: false, watchdog_enabled: false };
const telegram: TgProxyStatus = { state: 'stopped', host: '127.0.0.1', port: 1443, secret: '', tg_link: '', uptime_secs: 0,
  mode: 'auto', routes: { workers: [], media: 'inherit' }, last_error: null, lan_enabled: false, lan_ip: null,
  stale_secret_detected: false, secret_rotated: false, bad_handshake_count: 0, rotation_count: 0 };
let tgStarted = 0;
let tgRevision = 0;
const dns: DnsStatus = {
  adapter_name: 'Демо', current_dns: ['192.0.2.1'], active_servers: ['192.0.2.1'], active_provider_id: 'system', dns_scope: 'full',
  available_providers: [
    { id: 'system', name: 'DHCP', primary: '', secondary: '', description: 'Демо' },
    { id: 'cloudflare', name: 'Cloudflare', primary: '1.1.1.1', secondary: '1.0.0.1', description: 'Демо' },
    { id: 'comss', name: 'Comss.one', primary: '92.223.109.31', secondary: '91.217.137.37', description: 'Демо' },
    { id: 'google', name: 'Google', primary: '8.8.8.8', secondary: '8.8.4.4', description: 'Демо' },
    { id: 'quad9', name: 'Quad9', primary: '9.9.9.9', secondary: '149.112.112.112', description: 'Демо' },
  ],
};
const hosts: SmartHostsStatus = {
  enabled: false, sources: [], include_adblock: false, last_update: null, entry_count: 0,
  last_error: null, section_present: false, backup_present: false, youtube_throttle_enabled: false,
  youtube_blocked_count: 0, youtube_asset_healing_enabled: false, youtube_asset_fixed_count: 0,
};
const epoch = () => Math.floor(Date.now() / 1000);
const evidence = (measurement_scope: string, measured: boolean, latency_ms: number, passed = measured): ProbeEvidence => ({
  schema_version: 1, measurement_scope, attempt_count: measured ? 2 : 0,
  success_count: measured && passed ? 2 : 0, median_ms: measured ? latency_ms : null,
  attempt_messages: measured ? Array(2).fill(passed ? 'Демо • проверка пройдена' : 'Демо • частичный результат') : [],
  mean_ms: measured ? latency_ms : null, spread_ms: measured ? 0 : null, unstable: false,
});
let logSequence = 0;
const logs = [{ sequence: ++logSequence, timestamp: epoch(), level: 'info', message: 'Демо • Сеть и настройки Windows не изменяются' }];
let customRun = false;
let appliedMode: AppSettings['split_tunnel_mode'] | null = null;
function snapshot(): EngineSnapshot {
  return { engine_revision: engineRevision, state: active ? 'running' : 'stopped',
    pid: active ? simulatedPid : null, active_strategy: active, active_custom_args: customRun };
}

function verifyExpected(expected: EngineSnapshot) {
  const current = snapshot();
  if (!expected || (Object.keys(current) as (keyof EngineSnapshot)[]).some(key => current[key] !== expected[key])) {
    throw new Error('ENGINE_CHANGED');
  }
}

function changeEngine(id: string | null, custom = false) {
  if (active === id && !custom && !customRun) return;
  customRun = custom;
  active = id;
  appliedMode = id && !custom && id !== 'zapret2-ru-ultimate' && !id.startsWith('kinlay0-')
    ? settings.split_tunnel_mode : null;
  measured.clear();
  started = epoch();
  if (id) simulatedPid++;
}

// Exercise both ranking phases and the normal cancel/restore path without
// making requests. Make it explicit that these are simulated measurements.
async function simulateProbe(id: string, screenOnly: boolean, reuseRunning: boolean, checkVideo: boolean, comparison: boolean): Promise<StrategyScreenResult | StrategyProbeResult> {
  const index = strategies.findIndex(strategy => strategy.id === id);
  if (index < 0) throw new Error('Неизвестная стратегия в демо');
  if (reuseRunning) {
    if (active !== id) throw new Error('ENGINE_CHANGED');
  } else changeEngine(id);
  const pid = simulatedPid;
  await new Promise(resolve => setTimeout(resolve, screenOnly ? 70 : 200));
  const sameRun = active === id && simulatedPid === pid;
  const latency = 24 + index;
  const screen: StrategyScreenResult = {
    strategy_id: id, strategy_name: strategies[index].name,
    engine_running: sameRun, engine_pid: sameRun ? pid : null,
    error: sameRun ? null : 'Демо • Состояние изменилось',
    youtube_status: sameRun ? 'operational' : 'blocked', youtube_ms: sameRun ? latency : null,
    youtube_evidence: evidence('youtube_web', sameRun, latency),
    discord_status: sameRun ? 'operational' : 'blocked', discord_ms: sameRun ? latency + 3 : null,
    discord_evidence: evidence('discord_gateway', sameRun, latency + 3),
    discord_cdn_status: sameRun ? 'operational' : 'blocked',
    discord_cdn_ms: sameRun ? latency + 6 : null,
    discord_cdn_evidence: evidence('discord_cdn_image', sameRun, latency + 6),
  };
  if (screenOnly) return screen;
  const discordOk = (comparison && (index === 0 || (index === 3 && !reuseRunning))) || index % 3 !== 0;
  const result: StrategyProbeResult = {
    ...screen, discord_status: !sameRun ? 'blocked' : discordOk ? 'operational' : 'degraded',
    discord_ms: sameRun ? latency + 3 : null,
    discord_cdn_status: sameRun ? 'operational' : 'blocked',
    discord_cdn_ms: sameRun ? latency + 6 : null,
    youtube_evidence: evidence('youtube_web_body', sameRun, latency),
    youtube_video: !checkVideo || !sameRun ? null : {
      status: index === 0 ? 'interrupted' : 'received', host: 'rr1---sn-demo.googlevideo.com',
      http_status: 206, duration_ms: 150, bytes_downloaded: index === 0 ? 16384 : 262144,
      speed_mbps: index === 0 ? null : 13.98,
    },
    discord_evidence: evidence('discord_gateway', sameRun, latency + 3, sameRun && discordOk),
    discord_cdn_evidence: evidence('discord_cdn_image', sameRun, latency + 6),
    score: !sameRun ? 0 : discordOk ? 6 : 5,
    average_ping_ms: sameRun ? latency + 3 : null,
  };
  if (comparison) return result;
  const videoOk = result.youtube_video?.status === 'received';
  if (result.score === 6 && videoOk) {
    previewNetwork.preferred_strategy = id;
    previewNetwork.verified_at = epoch();
  }
  if (sameRun) {
    previewNetwork.preferred_strategies = {
      ...previewNetwork.preferred_strategies,
      ...(videoOk ? { youtube: id } : {}), ...(discordOk ? { discord: id } : {}),
      ...(videoOk && discordOk ? { all: id } : {}),
    };
  }
  return result;
}

const measured = new Map<Target, ProbeMetric>();
function probes(requested: readonly Target[] = targets) {
  const timestamp = epoch();
  const metrics = targets.map((target, i) => {
    const name = target === 'discord_voice' ? 'Discord CDN' : target;
    if (requested.includes(target)) {
      const ok = !!active || i >= 3;
      measured.set(target, { target: name, status: ok ? 'operational' : 'blocked',
        latency_ms: ok ? 22 + i * 6 + timestamp % 7 : null, last_checked_epoch: timestamp,
        packet_loss_pct: null, dns_ms: 3 + i, http_status: ok ? (i === 0 ? 204 : 200) : null, message: 'Демо' });
    }
    const metric = measured.get(target);
    return [target, metric ? { ...metric } : { target: name, status: 'checking', latency_ms: null,
      last_checked_epoch: 0, packet_loss_pct: null, message: '' }];
  });
  return { timestamp, ...Object.fromEntries(metrics) };
}
mockIPC(async (command, payload) => {
  const args = payload as Record<string, unknown> | undefined;
  switch (command) {
    case 'get_network_context': return { ...previewNetwork };
    case 'set_network_preferences': {
      if (args?.networkId && args.networkId !== previewNetwork.id) throw new Error('NETWORK_CHANGED');
      if (args?.forget) { previewNetwork.label = ''; previewNetwork.preferred_strategy = null; previewNetwork.preferred_strategies = {}; previewNetwork.verified_at = null; }
      else if (typeof args?.label === 'string') previewNetwork.label = args.label;
      previewNetwork.economy_mode = args?.mode as NetworkContext['economy_mode'];
      previewNetwork.economy = previewNetwork.economy_mode === 'on' || (previewNetwork.economy_mode === 'auto' && previewNetwork.metered === true);
      return { ...previewNetwork };
    }
    // The browser owns its title bar. Mock the desktop window controls too.
    case 'plugin:window|start_dragging':
    case 'plugin:window|toggle_maximize':
    case 'plugin:window|minimize':
    case 'plugin:window|hide':
    case 'window_close': return;
    case 'get_system_status':
    case 'get_supervisor_status':
      return { is_elevated: true, admin_gate_applicable: false, conflicts: [], supervisor_fresh: true,
        diagnostics: command === 'get_system_status' ? probes([]) : undefined,
        engine_revision: args?.live ? engineRevision : 0,
        supervisor: { state: active ? 'running' : 'stopped', active_strategy: active, active_custom_args: customRun,
          split_tunnel_applied_mode: appliedMode,
          uptime_secs: active ? epoch() - started : 0, pid: active ? simulatedPid : null,
          active_transport: null, binary_path: null, last_engine_error: null, total_logs_buffered: logs.length } };
    case 'get_autostart_status': return { enabled: autostart, requires_confirmation: false, launcher_available: true };
    case 'set_autostart_status': return autostart = Boolean(args?.enable);
    case 'probe_strategy_screen':
    case 'probe_strategy': {
      verifyExpected(args?.expected as EngineSnapshot);
      return simulateProbe(String(args?.strategyId), command === 'probe_strategy_screen', args?.reuseRunning === true, args?.checkVideo === true, args?.comparison === true);
    }
    case 'start_supervisor':
    case 'stop_supervisor': {
      await new Promise(resolve => setTimeout(resolve, 650));
      if (args?.expected) verifyExpected(args.expected as EngineSnapshot);
      else engineRevision++;
      changeEngine(command === 'stop_supervisor' ? null : String(args?.strategyId || settings.last_strategy_id || strategies[0].id),
        command === 'start_supervisor' && Array.isArray(args?.customArgs) && args.customArgs.length > 0);
      if (active && !customRun) settings.last_strategy_id = active;
      const entry = { sequence: ++logSequence, timestamp: epoch(), level: 'info', message: `Демо • ${active || 'OFF'}` };
      logs.push(entry);
      if (logs.length > 1000) logs.shift();
      await emit('state-changed', active ? 'running' : 'stopped');
      await emit('log-batch', [entry]);
      return;
    }
    case 'set_log_stream_active': return false;
    case 'get_logs': return logs.slice();
    case 'take_classifier_restored': return null;
    case 'cancel_classify_target': classifierCancelled = true; return;
    case 'classify_target': {
      const expected = args?.expected as EngineSnapshot;
      verifyExpected(expected);
      const hosts = new Map([
        ['youtube', 'www.youtube.com'], ['discord', 'discord.com'], ['discord_voice', 'cdn.discordapp.com'],
        ['telegram', 'web.telegram.org'], ['twitter', 'x.com'],
      ]);
      const input = String(args?.target);
      const target = hosts.get(input) ?? new URL(/^https?:\/\//i.test(input) ? input : `https://${input}`).hostname;
      classifierCancelled = false;
      await new Promise(resolve => setTimeout(resolve, 500));
      verifyExpected(expected);
      // A real pause and restore produces a new PID, including on cancellation.
      if (active) simulatedPid++;
      if (classifierCancelled) throw new Error('CLASSIFIER_CANCELLED');
      return {
        class: 'unknown', context: 'demo', target, target_name: hosts.has(input) ? String(args?.targetName) : target,
        partial_mode: false, details: {
          ctrl_alive: true, sys_addrs: ['192.0.2.1'], ref_addrs: ['192.0.2.1'],
          ref_evidence_grade: true, ref_corroborated: true, partial_mode: false,
          ctrl_neutral_alive: false, deadline_hit: false, cert_valid: null, cert_subject: null,
          repeated_https_timeouts: 1,
          addr_outcomes: ['192.0.2.1: tcp=Ok/NotMeasured tls=Timeout/Timeout foreign=Timeout/Timeout'],
          sys_https: ['Blocked', 'Blocked'],
        },
      } satisfies Diagnosis;
    }
    case 'clear_logs': {
      const through = logSequence;
      logs.length = 0;
      await emit('logs-cleared', through);
      return through;
    }
    case 'list_strategies': return strategies;
    case 'list_domain_files': case 'read_domain_list': return [];
    case 'get_app_split_config': return { mode: 'disabled', apps: [] };
    case 'list_running_apps': return [{ name: 'Demo', path: 'C:\\Demo\\demo.exe', pid: 1 }];
    case 'get_smart_hosts_status': return hosts;
    case 'warp_client': return 'missing';
    case 'get_dns_status': return { ...dns };
    case 'cancel_resolver_check': return;
    case 'check_resolver': {
      const request = args?.request as import('./types').ResolverRequest;
      const addresses = [request.ipv6 ? '2001:db8::1' : '192.0.2.1'];
      return { custom: { addresses, elapsed_ms: 28, code: null },
        system: request.compare ? { addresses, elapsed_ms: 4, code: null } : null };
    }
    case 'add_custom_dns': {
      dns.available_providers.push({ id: `custom:${Date.now()}`, name: String(args?.name), primary: String(args?.primary), secondary: String(args?.secondary || ''), description: 'Демо' });
      return { ...dns };
    }
    case 'remove_custom_dns': {
      dns.available_providers = dns.available_providers.filter(p => p.id !== `custom:${args?.id}`);
      return { ...dns };
    }
    case 'set_system_dns': {
      const provider = dns.available_providers.find(p => p.id === args?.providerId);
      if (!provider) throw new Error('Недоступно в демо');
      dns.active_provider_id = provider.id;
      dns.dns_scope = args?.scope === 'split' ? 'split' : 'full';
      dns.split_dns_active = dns.dns_scope === 'split' && provider.id !== 'system';
      const servers = [provider.primary, provider.secondary].filter(Boolean);
      dns.split_dns_servers = dns.split_dns_active ? servers : [];
      if (dns.dns_scope === 'full') dns.active_servers = servers.length ? servers : ['192.0.2.1'];
      dns.current_dns = dns.split_dns_active ? servers : dns.active_servers ?? [];
      return { ...dns };
    }
    case 'refresh_probes': await new Promise(resolve => setTimeout(resolve, 400)); return probes();
    case 'check_roblox': return {
      schema_version: 1, scope: 'public_https_only', checked_at: epoch(), stopped_on_rate_limit: false,
      game_udp: 'not_tested', login: 'not_tested', fps: 'not_tested',
      endpoints: ['site', 'client', 'cdn'].map((id, index) => ({ id, attempts: [0, 1].map(round => ({ status: 'received', http_status: 200, elapsed_ms: 80 + index * 20 + round * 10 })) })),
    };
    case 'get_probe_metrics': return probes(args?.targets as Target[] | undefined);
    case 'set_split_tunnel_mode': settings.split_tunnel_mode = args?.mode as AppSettings['split_tunnel_mode']; return { ...settings };
    case 'get_app_settings': return { ...settings };
    case 'benchmark_youtube_speed': return {
      status: 'received', host: 'rr1---sn-demo.googlevideo.com', http_status: 206,
      bytes_downloaded: 3145728, duration_ms: 1310, speed_mbps: 19.21,
    };
    case 'set_software_rendering': return settings.software_rendering = args?.enable === true;
    case 'set_accent_color': return args?.color;
    case 'get_update_prefs': return { auto_check_enabled: false, last_check_epoch: 0 } satisfies UpdatePrefs;
    case 'get_active_transport': return null;
    case 'list_transports': case 'scan_conflicts': case 'get_sidecar_statuses': return [];
    case 'set_tgproxy_mode': telegram.mode = args?.mode as TgProxyStatus['mode']; return;
    case 'set_tgproxy_lan': telegram.lan_enabled = Boolean(args?.enabled); telegram.lan_ip = telegram.lan_enabled ? '192.0.2.1' : null; return;
    case 'set_tgproxy_config': telegram.port = Number(args?.port); telegram.secret = String(args?.secret); return;
    case 'regenerate_tgproxy_secret': return telegram.secret = crypto.randomUUID().replace(/-/g, '');
    case 'set_tgproxy_routes': {
      const routes = args?.routes as TelegramRoutes;
      const workers = [...new Set(routes.workers.map(w => w.toLowerCase().replace(/^https:\/\//, '').replace(/\/+$/, '')))];
      if (workers.length > 8 || workers.some(w => !/^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]+$/.test(w))) throw new Error('invalid Worker');
      telegram.routes = { ...routes, workers };
      return;
    }
    case 'test_tgproxy_connection': {
      const revision = tgRevision;
      await new Promise(resolve => setTimeout(resolve, 450));
      if (telegram.state !== 'running' || revision !== tgRevision) throw new Error('BRIDGE_STOPPED');
      return 47;
    }
    case 'start_tgproxy': case 'stop_tgproxy': {
      tgRevision++;
      tgStarted = epoch();
      telegram.state = command === 'start_tgproxy' ? 'running' : 'stopped';
      telegram.secret ||= '0'.repeat(32);
      const entry = { sequence: ++logSequence, timestamp: tgStarted, level: 'tgproxy', message: `[tg-bridge] Демо • ${telegram.state}` };
      logs.push(entry);
      if (logs.length > 1000) logs.shift();
      await emit('log-batch', [entry]);
      await emit('tgproxy-state', telegram.state);
      return;
    }
    case 'get_tgproxy_status': return { ...telegram, link_secret: telegram.secret && `dd${telegram.secret}`,
      uptime_secs: telegram.state === 'running' ? epoch() - tgStarted : 0 } satisfies TgProxyStatus;
    default:
      if (command.startsWith('set_smart_hosts_') || command.startsWith('set_youtube_')) throw new Error('Недоступно в демо');
      if (command.startsWith('set_')) return args?.enabled ?? args?.enable ?? args?.minutes ?? args?.mode;
      throw new Error('Недоступно в демо');
  }
}, { shouldMockEvents: true });

// The event API sends `eventId`, while the mock in @tauri-apps/api 2.12.3
// removes listeners by `id`. Pass both keys so discarded views release their
// subscriptions, including the first StrictMode mount. Browser preview only.
const mock = (window as unknown as { __TAURI_INTERNALS__: {
  invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown>;
} }).__TAURI_INTERNALS__;
const invokePreview = mock.invoke;
mock.invoke = (command, args, options) => invokePreview(command,
  command === 'plugin:event|unlisten' && args?.eventId != null ? { ...args, id: args.eventId } : args, options);
