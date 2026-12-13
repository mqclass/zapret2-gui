// Browser-only fixtures for the Vite design preview. Never loaded in Tauri.
import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
import { emit } from '@tauri-apps/api/event';
import { readStoredAccent } from './utils/accent';
import type { DnsStatus, SmartHostsStatus } from './types';

document.title = 'zapret2 • Демо';
mockWindows('main');
const strategies = [
  ['flowseal-alt', 'Flowseal ALT', 'YouTube'],
  ['flowseal-fake-tls-auto', 'Flowseal Fake TLS Auto', 'Discord'],
  ['flowseal-alt11', 'Flowseal ALT11', 'YouTube + Discord'],
  ['wssize', 'YouTube WS', 'Googlevideo'],
  ['clone', 'TLS Clone', 'TLS'],
  ['prism', 'zapret2 Prism', 'Разделение запроса без дополнительных TCP-фейков'],
  ['orbit', 'zapret2 Orbit', 'Обратный порядок сегментов'],
].map(([id, name, description]) => ({ id, name, description, filename: id, path: '', size_bytes: 0,
  category: id.startsWith('flowseal') ? 'flowseal' : 'zapret2', engine: id.startsWith('flowseal') ? 'winws' : 'winws2' }));
let active: string | null = null;
let started = 0;
let mode = 'full';
let telegram = false;
const dns: DnsStatus = {
  adapter_name: 'Демо', current_dns: [], active_provider_id: 'system', dns_scope: 'full',
  available_providers: [
    { id: 'system', name: 'DHCP', primary: '', secondary: '', description: 'Демо' },
    { id: 'cloudflare', name: 'Cloudflare', primary: '1.1.1.1', secondary: '1.0.0.1', description: 'Демо' },
  ],
};
const hosts: SmartHostsStatus = {
  enabled: false, sources: [], include_adblock: false, last_update: null, entry_count: 0,
  last_error: null, section_present: false, backup_present: false, youtube_throttle_enabled: false,
  youtube_blocked_count: 0, youtube_asset_healing_enabled: false, youtube_asset_fixed_count: 0,
};
const epoch = () => Math.floor(Date.now() / 1000);
const logs = [{ timestamp: epoch(), level: 'info', message: 'Демо • Сеть и настройки Windows не изменяются' }];
function probes() {
  const timestamp = epoch();
  const metrics = ['youtube', 'discord', 'discord_voice', 'telegram', 'twitter', 'cloudflare'].map((target, i) => {
    const ok = !!active || i >= 3;
    return [target, { target, status: ok ? 'operational' : 'blocked', latency_ms: ok ? 22 + i * 6 + timestamp % 7 : null,
      last_checked_epoch: timestamp, packet_loss_pct: ok ? 0 : 100, message: 'Демо' }];
  });
  return { timestamp, ...Object.fromEntries(metrics) };
}
mockIPC(async (command, payload) => {
  const args = payload as Record<string, unknown> | undefined;
  switch (command) {
    case 'get_system_status':
    case 'get_supervisor_status':
      return { is_elevated: true, admin_gate_applicable: false, autostart_enabled: false, conflicts: [], diagnostics: probes(),
        supervisor: { state: active ? 'running' : 'stopped', active_strategy: active, uptime_secs: active ? epoch() - started : 0,
          pid: null, active_transport: null, binary_path: null, last_engine_error: null, total_logs_buffered: logs.length } };
    case 'start_supervisor':
    case 'stop_supervisor': {
      await new Promise(resolve => setTimeout(resolve, 650));
      active = command === 'stop_supervisor' ? null : String(args?.strategyId || strategies[0].id);
      started = epoch();
      const entry = { timestamp: started, level: 'info', message: `Демо • ${active || 'OFF'}` };
      logs.push(entry);
      if (logs.length > 1000) logs.shift();
      await emit('state-changed', active ? 'running' : 'stopped');
      await emit('log-batch', [entry]);
      await emit('probe-update', probes());
      return;
    }
    case 'get_logs': return logs.slice();
    case 'clear_logs': logs.length = 0; return;
    case 'list_strategies': return strategies;
    case 'list_domain_files': case 'read_domain_list': return [];
    case 'get_app_split_config': return { mode: 'disabled', apps: [] };
    case 'get_smart_hosts_status': return hosts;
    case 'get_dns_status': return dns;
    case 'set_system_dns': {
      const provider = dns.available_providers.find(p => p.id === args?.providerId);
      if (!provider) throw new Error('Недоступно в демо');
      dns.active_provider_id = provider.id;
      dns.dns_scope = args?.scope === 'split' ? 'split' : 'full';
      dns.split_dns_active = dns.dns_scope === 'split' && provider.id !== 'system';
      dns.current_dns = [provider.primary, provider.secondary].filter(Boolean);
      return { ...dns };
    }
    case 'refresh_probes': await new Promise(resolve => setTimeout(resolve, 400)); return probes();
    case 'get_probe_metrics': return probes();
    case 'set_split_tunnel_mode': mode = String(args?.mode); return { split_tunnel_mode: mode };
    case 'get_app_settings': return { split_tunnel_mode: mode, accent_color: readStoredAccent(), notifications_enabled: false, watchdog_enabled: false };
    case 'set_accent_color': return args?.color;
    case 'get_update_prefs': return { auto_update_enabled: false };
    case 'get_active_transport': return null;
    case 'list_transports': case 'scan_conflicts': case 'get_sidecar_statuses': return [];
    case 'start_tgproxy': telegram = true; return;
    case 'stop_tgproxy': telegram = false; return;
    case 'get_tgproxy_status': return { state: telegram ? 'running' : 'stopped', host: 'localhost', port: 0, secret: '', tg_link: '', uptime_secs: 0 };
    default:
      if (command.startsWith('set_smart_hosts_') || command.startsWith('set_youtube_')) throw new Error('Недоступно в демо');
      if (command.startsWith('set_')) return args?.enabled ?? args?.enable ?? args?.minutes ?? args?.mode;
      throw new Error('Недоступно в демо');
  }
}, { shouldMockEvents: true });
