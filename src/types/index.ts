export type SupervisorState =
  | "stopped"
  | "starting"
  | "running"
  | "stopping"
  | "error";

export type CaptureState = 'pending' | 'ready' | 'exited' | 'unknown';
export type ProbeStatus = "operational" | "degraded" | "blocked" | "checking";

export type RobloxCheckStatus = 'received' | 'rate_limited' | 'redirect' | 'http_error' | 'too_large' | 'unexpected_content' | 'timeout' | 'network_error';
export interface RobloxAttempt {
  status: RobloxCheckStatus;
  http_status: number | null;
  elapsed_ms: number;
}
export interface RobloxEndpointResult {
  id: string;
  attempts: RobloxAttempt[];
}
export interface RobloxReport {
  schema_version: number;
  scope: string;
  checked_at: number;
  stopped_on_rate_limit: boolean;
  game_udp: string;
  login: string;
  fps: string;
  endpoints: RobloxEndpointResult[];
}

export interface ProbeMetric {
  target: string;
  status: ProbeStatus;
  latency_ms: number | null;
  dns_ms?: number | null;
  tcp_ms?: number | null;
  http_status?: number | null;
  packet_loss_pct: number | null;
  last_checked_epoch: number;
  ip_address?: string | null;
  message: string;
}

export interface DiagnosticsReport {
  youtube: ProbeMetric;
  discord: ProbeMetric;
  discord_voice?: ProbeMetric;
  telegram?: ProbeMetric;
  twitter?: ProbeMetric;
  cloudflare?: ProbeMetric;
  timestamp: number;
}

export interface StrategyProbeResult {
  strategy_id: string;
  engine_pid: number | null;
  strategy_name: string;
  youtube_status: ProbeStatus;
  youtube_ms: number | null;
  youtube_evidence: ProbeEvidence;
  youtube_video?: SpeedtestResult | null;
  discord_status: ProbeStatus;
  discord_ms: number | null;
  discord_evidence: ProbeEvidence;
  discord_cdn_status: ProbeStatus;
  discord_cdn_ms: number | null;
  discord_cdn_evidence: ProbeEvidence;
  score: number;
  average_ping_ms: number | null;
  engine_running: boolean;
  error: string | null;
}

export interface ProbeEvidence {
  schema_version: number;
  measurement_scope: string;
  attempt_count: number;
  success_count: number;
  attempt_messages: string[];
  median_ms: number | null;
  mean_ms: number | null;
  spread_ms: number | null;
  unstable: boolean;
}

/** Repeated YouTube Web, Discord Gateway and CDN checks. The deep YouTube
 *  transfer is deferred to the full StrategyProbeResult in phase 2. */
export interface StrategyScreenResult {
  strategy_id: string;
  engine_pid: number | null;
  strategy_name: string;
  youtube_status: ProbeStatus;
  youtube_ms: number | null;
  youtube_evidence: ProbeEvidence;
  discord_status: ProbeStatus;
  discord_ms: number | null;
  discord_evidence: ProbeEvidence;
  discord_cdn_status: ProbeStatus;
  discord_cdn_ms: number | null;
  discord_cdn_evidence: ProbeEvidence;
  engine_running: boolean;
  error: string | null;
}

export interface SupervisorStatus {
  state: SupervisorState;
  pid: number | null;
  capture_state?: CaptureState | null;
  active_strategy: string | null;
  /** True when the running engine was started with one-off custom arguments; absent from older backends. */
  active_custom_args?: boolean;
  /** Active camouflage transport id applied at launch, if any. */
  active_transport: string | null;
  binary_path: string | null;
  uptime_secs: number;
  total_logs_buffered: number;
  /** Last fatal engine error code, e.g. "windivert_conflict"; null otherwise. */
  last_engine_error: string | null;
  /** App split mode configured in settings; absent from older backends. */
  app_split_configured_mode?: string | null;
  /** App split mode actually passed to the running engine, if any. */
  app_split_applied_mode?: string | null;
  /** True only when the running engine really is winws2-split.exe. */
  app_split_enforced?: boolean;
  /** Why split is not enforced: "disabled" | "flowseal" | "binary_missing" | "not_running". */
  app_split_not_enforced_reason?: string | null;
  /** Split tunnel mode the running engine was launched with ("full" | "strict" | "game_mode"); null when it does not apply to the active strategy. Absent from older backends. */
  split_tunnel_applied_mode?: string | null;
}

/** Fields consumed by the shell. Uptime has its own narrow subscription. */
export type EngineViewStatus = Pick<SupervisorStatus, 'state' | 'pid' | 'active_strategy' |
  'active_custom_args' | 'last_engine_error' | 'split_tunnel_applied_mode'>;

export interface TelegramRoutes {
  workers: string[];
  media: 'inherit' | 'direct' | 'worker';
}

export interface TgProxyStatus {
  state: SupervisorState;
  host: string;
  port: number;
  /** 32-hex-char MTProto secret; empty when not generated yet. */
  secret: string;
  /** The secret exactly as it appears in the tg://proxy link (raw key
      with the `dd` MTProto mode marker). The UI shows this value, not
      `secret`, so it matches what Telegram displays. May be absent
      from older svc replies — fall back to `secret` then. */
  link_secret?: string;
  /** Ready-to-use tg://proxy?... deep link; empty when no secret yet. */
  tg_link: string;
  uptime_secs: number;
  last_error: string | null;
  /** Active health-check failure while the bridge is still running. */
  degraded_reason?: string | null;
  /** Connection mode: "auto" | "cfproxy" | "direct". */
  mode: 'auto' | 'cfproxy' | 'direct';
  routes?: TelegramRoutes | null;
  /** Whether LAN access is enabled (bridge bound to 0.0.0.0). */
  lan_enabled: boolean;
  /** This machine's LAN IPv4 for the phone QR; null when LAN is off. */
  lan_ip: string | null;
  /** Stale-secret pattern live: >=5 bad handshakes in 60 s. */
  stale_secret_detected: boolean;
  /** This bridge start replaced a stored-but-unusable secret. */
  secret_rotated: boolean;
  /** Bad handshakes inside the current 60 s window. */
  bad_handshake_count: number;
  /** Monotonic rotation generation for this process. */
  rotation_count: number;
  /** Monotonic stale-episode generation; survives bridge restarts
      within the process, never reset by a good handshake. */
  stale_trip_count?: number;
  /** Telegram transports unreachable: repeated CF timeouts, no session. */
  telegram_unreachable?: boolean;
  /** Monotonic unreachable-episode generation; re-arms the banner. */
  unreachable_trip_count?: number;
}

export interface ZapretBinaries {
  bin_dir: string;
  winws2_exe: string;
  winws_exe: string | null;
  lists_dir: string | null;
  monkey_mode?: boolean;
  /** Split-enforcing fork build; null when the fork has not shipped yet. */
  winws2_split_exe?: string | null;
  windivert_dll: string;
  windivert_sys: string;
}

export interface LuaStrategy {
  id: string;
  name: string;
  filename: string;
  path: string;
  size_bytes: number;
  description: string;
  engine: "winws" | "winws2";
  category: "flowseal" | "zapret2" | "custom";
  custom_args?: string[] | null;
}

export interface LogEntry {
  timestamp: number;
  /** Stable across snapshot and event delivery, absent on older services. */
  sequence?: number | null;
  level: "stdout" | "stderr" | "info" | "warn" | "error" | "tgproxy";
  message: string;
  /** Client-side monotonic id for stable React keys (assigned at ingest, not from backend). */
  id?: number;
}

export interface ConflictItem {
  name: string;
  kind: "process" | "service";
  pid: number | null;
  description: string;
}

/** WinDivert driver registration health (see `platform::windivert`). */
export interface WindivertDriverStatus {
  /** "ok" | "not_installed" | "service_disabled" | "stale_path" | "driver_file_missing" | "check_failed" | "not_applicable" */
  state: string;
  service_start_type: string | null;
  service_binary_path: string | null;
  expected_path: string | null;
  /** Human-readable Russian one-liner for the state. */
  message: string;
}

export interface WindivertRepairResult {
  /** "repaired" | "reboot_required" | "nothing_to_repair" | "failed" */
  outcome: string;
  /** Human-readable Russian one-liner for the outcome. */
  message: string;
}

export interface SystemStatusResponse {
  is_elevated: boolean;
  admin_gate_applicable: boolean;
  supervisor: SupervisorStatus;
  supervisor_fresh: boolean;
  diagnostics: DiagnosticsReport;
  binaries: ZapretBinaries | null;
  conflicts: ConflictItem[];
}

export interface AutostartStatus {
  enabled: boolean;
  requires_confirmation: boolean;
  launcher_available: boolean;
}

/** Lightweight heartbeat response: supervisor state + elevation only. */
export interface SupervisorStatusResponse {
  is_elevated: boolean;
  admin_gate_applicable: boolean;
  supervisor: SupervisorStatus;
  supervisor_fresh: boolean;
  engine_revision: number;
}

export type StartStrategy = (id: string, options?: { silent?: boolean; expected?: EngineSnapshot }) => Promise<void>;

export interface EngineSnapshot {
  engine_revision: number;
  state: SupervisorState;
  pid: number | null;
  active_strategy: string | null;
  active_custom_args: boolean;
}

export type SplitTunnelMode = "full" | "strict" | "game_mode";

export interface CustomDnsEntry {
  id: string;
  name: string;
  primary: string;
  secondary: string;
}

export interface YoutubeNodeRecord {
  host: string;
  measured_at: number;
}

export interface YoutubeAssetFix {
  host: string;
  ip: string;
  measured_at: number;
}

export interface AppSettings {
  split_tunnel_mode: SplitTunnelMode;
  game_filter_tcp: string;
  game_filter_udp: string;
  app_split_mode?: 'disabled' | 'allowlist' | 'blocklist';
  app_split_list?: string[];
  dns_split_custom_domains?: string[];
  dns_scope?: 'full' | 'split';
  custom_dns?: CustomDnsEntry[];
  dns_provider: string;
  last_strategy_id?: string | null;
  /** Block classifier dead-man record; present only while a cycle runs (or after an interrupted one). */
  classifier_session?: ClassifierSession | null;
  auto_start_bypass?: boolean;
  tgproxy_port?: number;
  tgproxy_secret?: string;
  tgproxy_enabled?: boolean;
  tgproxy_mode?: string;
  tgproxy_routes?: TelegramRoutes;
  tgproxy_lan?: boolean;
  transport_configs?: Record<string, TransportConfig>;
  smart_hosts_enabled?: boolean;
  smart_hosts_sources?: string[];
  smart_hosts_include_adblock?: boolean;
  smart_hosts_last_update?: number | null;
  smart_hosts_entry_count?: number;
  smart_hosts_last_error?: string | null;
  youtube_throttle_enabled?: boolean;
  youtube_throttled_nodes?: YoutubeNodeRecord[];
  youtube_fast_nodes?: YoutubeNodeRecord[];
  youtube_throttle_blocked_count?: number;
  youtube_asset_healing_enabled?: boolean;
  youtube_asset_fixes?: YoutubeAssetFix[];
  youtube_asset_fixed_count?: number;
  notifications_enabled?: boolean;
  auto_update_enabled?: boolean;
  last_update_check?: number | null;
  /** Watchdog: background strategy re-checks with auto-escalation. */
  watchdog_enabled?: boolean;
  software_rendering?: boolean;
  /** Watchdog check interval in minutes. */
  watchdog_interval_minutes?: number;
  /** Auto-hostlist: the engine learns newly blocked domains itself. */
  auto_hostlist_enabled?: boolean;
  /** Engine debug logging (`--debug=1`); diagnostics only, off by default. */
  engine_debug?: boolean;
  /** Hidden driver (Monkey): the engine runs from bin/monkey/ with the renamed WinDivert pair. */
  monkey_driver?: boolean;
  /** QUIC→TCP mode: the engine drops UDP/443 (QUIC) so browsers fall back to TCP/TLS. winws2-only. */
  quic_to_tcp?: boolean;
  /** UI accent color override ("#RRGGBB"); null/undefined = built-in sunrise. */
  accent_color?: string | null;
  /** Active camouflage transport id (`null`/`undefined` = direct launch). */
  active_transport_id?: string | null;
}

export type EconomyMode = 'auto' | 'on' | 'off';

export interface NetworkContext {
  id: string | null;
  tunnel_route: boolean | null;
  kind: string;
  metered: boolean | null;
  economy_mode: EconomyMode;
  economy: boolean;
  label: string;
  preferred_strategy: string | null;
  preferred_strategies?: Record<string, string>;
  verified_at: number | null;
}

/** Release information returned by the `check_for_updates` IPC command. */
export interface UpdateInfo {
  current_version: string;
  latest_version: string;
  update_available: boolean;
  release_notes: string;
  release_url: string;
  asset_name: string;
  asset_size: number;
  asset_sha256: string;
  published_at: string;
}

/** Download progress snapshot emitted over the `update-download-progress` event. */
export interface UpdateProgress {
  downloaded_bytes: number;
  total_bytes: number;
  percent: number;
}

/** Sidecar status snapshot returned by the `get_sidecar_statuses` IPC command. */
export interface SidecarStatusView {
  name: string;
  active: boolean;
}

/** Scheduler preferences returned by the `get_update_prefs` IPC command. */
export interface UpdatePrefs {
  auto_check_enabled: boolean;
  last_check_epoch: number;
}

export interface DoctorStep {
  id: string;
  title: string;
  name?: string;
  status: "ok" | "fixed" | "failed" | "warn" | "skipped" | string;
  details: string;
  message?: string;
}

export interface DoctorReport {
  success: boolean;
  steps: DoctorStep[];
  message: string;
  summary?: string;
}

export type DnsProtocol = 'udp' | 'tcp' | 'doh' | 'dot' | 'doq';

export interface ResolverRequest {
  protocol: DnsProtocol;
  server: string;
  port: number;
  bootstrap: string | null;
  domain: string;
  ipv6: boolean;
  compare: boolean;
}

export interface ResolverSample {
  elapsed_ms: number;
  addresses: string[];
  code: string | null;
}

export interface ResolverReport {
  custom: ResolverSample;
  system: ResolverSample | null;
}

export interface DnsProvider {
  id: string;
  name: string;
  primary: string;
  secondary: string;
  description: string;
}

export interface DnsStatus {
  adapter_name: string;
  current_dns: string[];
  active_servers?: string[];
  active_provider_id: string;
  current_provider?: string;
  available_providers: DnsProvider[];
  dns_scope?: "full" | "split";
  split_dns_active?: boolean;
  split_dns_servers?: string[];
}

export interface SmartHostsSourceInfo {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
}

export interface SmartHostsStatus {
  enabled: boolean;
  sources: SmartHostsSourceInfo[];
  include_adblock: boolean;
  last_update: number | null;
  entry_count: number;
  last_error: string | null;
  section_present: boolean;
  backup_present: boolean;
  youtube_throttle_enabled: boolean;
  youtube_blocked_count: number;
  youtube_asset_healing_enabled: boolean;
  youtube_asset_fixed_count: number;
}

// "mixed" is aggregate-only: some nodes fast, some unreachable. It is
// never assigned to a single node probe (see youtube_probe.rs).
export type YoutubeNodeVerdict = "fast" | "throttled" | "unreachable" | "unknown" | "mixed";

export interface YoutubeNodeProbe {
  link_refused: boolean;
  host: string;
  verdict: YoutubeNodeVerdict;
  mbps: number;
  bytes: number;
}

// One IP-substitution attempt from a Mixed check: a dead node
// re-measured with its signed URL sent to a live IP. Diagnostic only.
export interface YoutubeSubstitutionTest {
  host: string;
  substitute_ip: string;
  verdict: YoutubeNodeVerdict;
  mbps: number;
  bytes: number;
}

export interface YoutubeCheckResult {
  read_only: boolean;
  outcome: YoutubeNodeVerdict;
  nodes: YoutubeNodeProbe[];
  substitution: YoutubeSubstitutionTest[];
  mapping_node: string | null;
  lane_enabled: boolean;
  smart_hosts_enabled: boolean;
  applied: boolean;
  blocked_now: number;
  apply_error: string | null;
}

// Asset-host repair ("fixing previews"): alive/dead per ytimg/ggpht host.
export type AssetVerdict = "alive" | "healed" | "dead";

export interface AssetHostProbe {
  host: string;
  verdict: AssetVerdict;
  pinned_ip: string | null;
}

export interface AssetCheckResult {
  hosts: AssetHostProbe[];
  alive: number;
  healed: number;
  dead: number;
  lane_enabled: boolean;
  smart_hosts_enabled: boolean;
  applied: boolean;
  fixed_now: number;
  apply_error: string | null;
}

export type VideoStatus = 'received' | 'slow' | 'unavailable' | 'adaptive' | 'rejected' | 'unexpected' | 'unreachable' | 'interrupted'
  | 'connect_timeout' | 'connect_failed' | 'response_timeout' | 'read_timeout' | 'truncated' | 'rate_limited' | 'recovered';
export interface SpeedtestResult {
  status: VideoStatus;
  first_failure?: VideoStatus | null;
  first_attempt_ms?: number | null;
  host: string | null;
  http_status: number | null;
  bytes_downloaded: number;
  duration_ms: number;
  speed_mbps: number | null;
}

export interface ListSyncItem {
  filename: string;
  lines_count: number;
  status: "updated" | "failed" | "created" | string;
}

export interface ListSyncReport {
  success: boolean;
  files_updated?: number;
  total_domains?: number;
  details?: string[];
  files: ListSyncItem[];
  message: string;
}

/** Camouflage transport registry entry (IPC `list_transports` snapshot). */
export interface TransportView {
  id: string;
  name: string;
  description: string;
  experimental: boolean;
  requires_exit_infra: boolean;
  available: boolean;
  unavailable_reason: string | null;
  default_config: TransportConfig;
  /** Example JSON for `options` (from the backend descriptor); documentation for researchers. */
  config_example: unknown;
}

/** Per-transport JSON config (stored in AppSettings.transport_configs). */
export interface TransportConfig {
  transport_id: string;
  enabled: boolean;
  /** Transport-specific options; validated by the transport itself. */
  options: unknown;
}

/** Block classifier diagnosis classes (engine::block_classifier). */
export type DiagnosisClass =
  | "no_network"
  | "open"
  | "dns"
  | "sni"
  | "ip"
  | "server_down"
  | "unknown";

/** Raw-signal details behind a diagnosis (collapsible "Details"). */
export interface DiagnosisDetails {
  ctrl_alive: boolean;
  sys_addrs: string[];
  ref_addrs: string[];
  ref_evidence_grade: boolean;
  ref_corroborated: boolean;
  partial_mode: boolean;
  ctrl_neutral_alive: boolean;
  deadline_hit: boolean;
  /** Number of TCP-reachable addresses with repeated HTTPS timeouts. */
  repeated_https_timeouts: number;
  addr_outcomes: string[];
  sys_https: string[];
  cert_valid: boolean | null;
  cert_subject: string | null;
}

/** Full result of one classify_target cycle. */
export interface Diagnosis {
  class: DiagnosisClass;
  target: string;
  target_name: string;
  /** Measurement context: always "direct" (raw provider path). */
  context: string;
  partial_mode: boolean;
  details: DiagnosisDetails;
}

/** Progress stages emitted on the "classifier-progress" event. */
export type ClassifierStage =
  | "control"
  | "resolve"
  | "sys_path"
  | "addresses"
  | "tls"
  | "verdict";

/** Persisted dead-man record of a classification cycle (settings). */
export interface ClassifierSession {
  started_epoch: number;
  was_engine_running: boolean;
  strategy_id: string | null;
  target: string;
}
