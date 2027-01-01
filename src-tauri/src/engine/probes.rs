//! Asynchronous High-Precision Network Diagnostics & DPI Evasion Probes
//!
//! # Architecture
//! Measures latency on demand (DNS lookup, TLS/HTTP TTFB)
//! across critical services without saturating network connections:
//! 1. YouTube Web (`www.youtube.com:443`)
//! 2. Discord Gateway API (`discord.com:443`)
//! 3. Discord CDN (`cdn.discordapp.com:443`)
//! 4. Telegram Web (`web.telegram.org:443`)
//! 5. X / Twitter (`x.com:443`)
//! 6. Cloudflare (`1.1.1.1:443`)
//! 7. Custom Target Ping: User-specified domain or URL probing.

use std::cmp::Ordering;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tokio::net::lookup_host;
use tokio::time::timeout;

/// Operational status of a probed endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProbeStatus {
    Operational,
    Degraded,
    Blocked,
    Checking,
}

/// Deep body probe: how far past the handshake a probe must read to
/// prove the flow survives the ~16 KB TCP freeze. The engine's own
/// failure detector watches only the first 32 KB (maxseq=32768), so
/// a probe that stops at headers is blind exactly where the freeze
/// lives — it calls a frozen path Operational while the browser
/// stalls. Read to 48 KiB, accepting a clean EOF from 32 KiB onwards.
pub const DEEP_PROBE_TARGET_BYTES: u64 = 48 * 1024;
pub const DEEP_PROBE_PASS_BYTES: u64 = 32 * 1024;
/// No chunk for this long mid-body means the flow stalled (matches
/// the youtube_probe node prober's stall window).
pub const DEEP_PROBE_CHUNK_TIMEOUT: Duration = Duration::from_secs(5);
/// HTTP phase of a deep probe (headers + body) must finish inside
/// this. The budget starts AFTER the DNS phase (up to 2 s), so the
/// worst wall time of a deep probe is ~12 s, not 10.
pub const DEEP_PROBE_DEADLINE: Duration = Duration::from_secs(10);
/// Only the first part of an HTML response is needed to distinguish the real
/// YouTube shell from a captive portal, bot wall or an unrelated HTTP 200.
const YOUTUBE_HTML_SAMPLE_BYTES: usize = 64 * 1024;

/// Outcome of one body download past the freeze zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyVerdict {
    /// Reached the target or finished cleanly with at least `pass_bytes`.
    Passed,
    /// The server closed the body cleanly below `pass_bytes`: a short
    /// body, not a stall — the check cannot judge this URL.
    ShortBody,
    /// Stall, read error, or deadline before the target without a clean EOF.
    Stalled,
}

/// One measured body download: the bytes that actually arrived plus
/// the verdict. The caller decides what the sample means.
#[derive(Debug, Clone)]
pub struct BodySample {
    pub bytes_downloaded: u64,
    pub verdict: BodyVerdict,
    /// Prefix retained for content validation. It is bounded independently of
    /// the transfer target, so a deep probe never accumulates an unbounded body.
    pub prefix: Vec<u8>,
}

#[derive(Clone, Copy)]
enum ResponseCheck {
    Headers,
    NoContent,
    Gateway,
    Sample(BodyCheck),
    YoutubeHtml,
    YoutubeDeep(BodyCheck),
    Avatar,
}

// A sign-in page and a partial transfer can both arrive with HTTP 200.
// Read the bounded response prefix under the request timeout; callers that
// require the complete object choose a limit larger than its expected size.
async fn small_body(mut response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let mut body = Vec::new();
    while body.len() < limit {
        match response.chunk().await.ok()? {
            Some(chunk) => {
                let take = (limit - body.len()).min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
            }
            None => break,
        }
    }
    Some(body)
}

/// A YouTube Web check is only useful when the response contains the site's
/// application shell. A successful HTTP status alone also covers consent,
/// captcha and provider block pages, so those must not become Operational.
pub(crate) fn valid_youtube_html(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body).to_ascii_lowercase();
    let shell = text.contains("<ytd-app")
        || (text.contains("ytinitialdata") && text.contains("innertube_api_key"))
        || (text.contains("ytcfg.set") && text.contains("youtube"));
    let wall = [
        "captcha",
        "unusual traffic",
        "automated queries",
        "access denied",
        "verify you are human",
        "before you continue to youtube",
        "consent.youtube.com",
        "consent.google.com",
    ]
    .iter()
    .any(|marker| text.contains(marker));
    shell && !wall
}

fn valid_gateway(body: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Gateway {
        url: String,
    }
    serde_json::from_slice::<Gateway>(body)
        .ok()
        .and_then(|gateway| reqwest::Url::parse(&gateway.url).ok())
        .is_some_and(|url| url.scheme() == "wss" && url.host_str() == Some("gateway.discord.gg"))
}

/// Size and timing bounds for a deep sample.
#[derive(Debug, Clone, Copy)]
pub struct BodyCheck {
    pub target_bytes: u64,
    pub pass_bytes: u64,
    /// No chunk for this long mid-body means the flow stalled.
    pub chunk_timeout: Duration,
}

/// Reads the start of `resp`'s body until `target_bytes`, the overall
/// `deadline`, a clean EOF, or a stall (no chunk for `chunk_timeout`).
/// Pure measurement: the caller decides what the sample means. The
/// response is dropped afterwards — a half-read body is not returned
/// to the pool, which is fine for a probe. Chunk loop mirrors the
/// youtube_probe node prober (`probe_host`).
pub(crate) async fn download_body_sample(
    mut resp: reqwest::Response,
    target_bytes: u64,
    pass_bytes: u64,
    chunk_timeout: Duration,
    deadline: Instant,
) -> BodySample {
    debug_assert!(target_bytes >= pass_bytes && pass_bytes > 0);
    let mut bytes: u64 = 0;
    let mut eof = false;
    let mut prefix = Vec::with_capacity(YOUTUBE_HTML_SAMPLE_BYTES.min(target_bytes as usize));
    while bytes < target_bytes {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(chunk_timeout.min(remaining), resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                bytes += chunk.len() as u64;
                if prefix.len() < YOUTUBE_HTML_SAMPLE_BYTES {
                    let take = (YOUTUBE_HTML_SAMPLE_BYTES - prefix.len()).min(chunk.len());
                    prefix.extend_from_slice(&chunk[..take]);
                }
            }
            Ok(Ok(None)) => {
                eof = true;
                break;
            }
            // Read error, or no chunk within the window: stalled.
            _ => break,
        }
    }
    // A stall at 32 KiB can look identical to a complete 32 KiB file
    // unless we also check how the transfer ended.
    let verdict = if bytes >= target_bytes || (eof && bytes >= pass_bytes) {
        BodyVerdict::Passed
    } else if eof {
        BodyVerdict::ShortBody
    } else {
        BodyVerdict::Stalled
    };
    BodySample {
        bytes_downloaded: bytes,
        verdict,
        prefix,
    }
}

/// Detailed latency and connection metrics for a service endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeMetric {
    pub target: String,
    pub status: ProbeStatus,
    pub latency_ms: Option<u64>,
    pub dns_ms: Option<u64>,
    pub tcp_ms: Option<u64>,
    pub http_status: Option<u16>,
    /// Legacy IPC field. HTTP status and timeouts cannot measure packet loss.
    pub packet_loss_pct: Option<f32>,
    pub last_checked_epoch: u64,
    pub ip_address: Option<String>,
    pub message: String,
}

/// Evidence attached to a strategy probe. The schema is deliberately small
/// and serializable so Rust, TypeScript and a future Adaptive implementation
/// use the same meaning for a result. `success_count` counts only Operational
/// attempts; Degraded is reachable, but not a clean pass.
pub const PROBE_EVIDENCE_SCHEMA_VERSION: u16 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProbeEvidence {
    pub schema_version: u16,
    pub measurement_scope: String,
    pub attempt_count: u8,
    pub success_count: u8,
    #[serde(default)]
    pub attempt_messages: Vec<String>,
    pub median_ms: Option<u64>,
    pub mean_ms: Option<u64>,
    pub spread_ms: Option<u64>,
    pub unstable: bool,
}

impl ProbeEvidence {
    pub fn unavailable(scope: &str) -> Self {
        Self {
            schema_version: PROBE_EVIDENCE_SCHEMA_VERSION,
            measurement_scope: scope.to_string(),
            attempt_count: 0,
            success_count: 0,
            attempt_messages: Vec::new(),
            median_ms: None,
            mean_ms: None,
            spread_ms: None,
            unstable: false,
        }
    }
}

/// Result of a repeated probe before it is projected into the legacy status/ms
/// fields of `StrategyProbeResult`.
#[derive(Debug, Clone)]
pub struct RepeatedProbe {
    pub metric: ProbeMetric,
    pub evidence: ProbeEvidence,
}

fn status_is_reachable(status: ProbeStatus) -> bool {
    matches!(status, ProbeStatus::Operational | ProbeStatus::Degraded)
}

/// Conservative aggregate: all clean attempts are Operational; all failed
/// attempts are Blocked; any mixture is Degraded. This prevents one lucky HTTP
/// response from hiding an intermittent route.
pub fn aggregate_probe_status(statuses: &[ProbeStatus]) -> ProbeStatus {
    if statuses.is_empty() {
        return ProbeStatus::Checking;
    }
    if statuses.iter().all(|status| *status == ProbeStatus::Operational) {
        ProbeStatus::Operational
    } else if statuses.iter().all(|status| !status_is_reachable(*status)) {
        ProbeStatus::Blocked
    } else {
        ProbeStatus::Degraded
    }
}

/// Two noticeably different latency samples warrant a third measurement. The
/// absolute floor avoids chasing normal small jitter, while the relative part
/// catches a slow route on both fast and slow connections.
pub fn significant_latency_spread(values: &[u64]) -> bool {
    if values.len() < 2 {
        return false;
    }
    let min = *values.iter().min().unwrap_or(&0);
    let max = *values.iter().max().unwrap_or(&0);
    let spread = max.saturating_sub(min);
    spread >= 150 || spread.saturating_mul(100) >= max.saturating_mul(50)
}

fn median(values: &mut [u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[middle])
    } else {
        Some(((values[middle - 1] as u128 + values[middle] as u128) / 2) as u64)
    }
}

/// Run two sequential samples, and a third only when the first two disagree
/// materially. HTTP 429 is intentionally not retried immediately: it is a
/// server-side rate signal, not evidence of a flaky route.
pub async fn repeat_probe<F, Fut>(scope: &str, mut probe: F) -> RepeatedProbe
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ProbeMetric>,
{
    let first = probe().await;
    let first_is_rate_limited = first.http_status == Some(429);
    let mut metrics = vec![first];
    if !first_is_rate_limited {
        metrics.push(probe().await);
    }
    let initial_statuses: Vec<_> = metrics.iter().map(|metric| metric.status).collect();
    let initial_latencies: Vec<_> = metrics.iter().filter_map(|metric| metric.latency_ms).collect();
    let has_rate_limit = metrics.iter().any(|metric| metric.http_status == Some(429));
    let status_disagrees = initial_statuses.windows(2).any(|pair| pair[0] != pair[1]);
    if !has_rate_limit && (status_disagrees || significant_latency_spread(&initial_latencies)) {
        metrics.push(probe().await);
    }

    let statuses: Vec<_> = metrics.iter().map(|metric| metric.status).collect();
    let reachable = statuses.iter().filter(|status| status_is_reachable(**status)).count();
    let successful = statuses.iter().filter(|status| **status == ProbeStatus::Operational).count();
    let latencies: Vec<_> = metrics.iter().filter_map(|metric| metric.latency_ms).collect();
    let median_ms = median(&mut latencies.clone());
    let mean_ms = if latencies.is_empty() {
        None
    } else {
        Some((latencies.iter().map(|value| *value as u128).sum::<u128>()
            / latencies.len() as u128) as u64)
    };
    let spread_ms = latencies.iter().min().zip(latencies.iter().max()).map(|(min, max)| max - min);
    let unstable = has_rate_limit
        || statuses.windows(2).any(|pair| pair[0] != pair[1])
        || significant_latency_spread(&latencies);
    let mut status = aggregate_probe_status(&statuses);
    if status == ProbeStatus::Operational && unstable {
        status = ProbeStatus::Degraded;
    }
    let representative = metrics
        .iter()
        .find(|metric| metric.latency_ms == median_ms)
        .or_else(|| metrics.first())
        .cloned()
        .unwrap_or_else(|| unreachable!("repeat_probe always collects two samples"));
    let mut metric = representative;
    metric.status = status;
    metric.latency_ms = median_ms;
    if has_rate_limit {
        // A later 429 must survive selection of a representative sample. The
        // caller uses this field to stop the whole run, independent of locale.
        metric.http_status = Some(429);
        metric.message = format!(
            "Получен HTTP 429; немедленный повтор пропущен (полных успехов {}/{}).",
            successful,
            metrics.len()
        );
    } else if unstable {
        metric.message = format!(
            "{} Повторяемость: ответили {}/{}, полных успехов {}; разброс: {} мс",
            metric.message,
            reachable,
            metrics.len(),
            successful,
            spread_ms.unwrap_or(0)
        );
    }
    RepeatedProbe {
        metric,
        evidence: ProbeEvidence {
            schema_version: PROBE_EVIDENCE_SCHEMA_VERSION,
            measurement_scope: scope.to_string(),
            attempt_count: metrics.len() as u8,
            success_count: successful as u8,
            attempt_messages: metrics.iter().map(|metric| metric.message.clone()).collect(),
            median_ms,
            mean_ms,
            spread_ms,
            unstable,
        },
    }
}

/// Comprehensive diagnostics snapshot covering all probed targets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    pub youtube: ProbeMetric,
    pub discord: ProbeMetric,
    /// Retain the wire key for existing clients and saved dashboard layouts.
    pub discord_voice: ProbeMetric,
    pub telegram: ProbeMetric,
    pub twitter: ProbeMetric,
    pub cloudflare: ProbeMetric,
    pub timestamp: u64,
}

/// Real per-strategy probe result: the engine was actually started on this
/// strategy and live endpoints were probed through it. Unlike the old
/// estimator, nothing here is derived from another strategy's numbers:
/// each service status and latency was measured under this strategy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyProbeResult {
    pub strategy_id: String,
    /// Process verified at both ends of the measurement.
    #[serde(default)]
    pub engine_pid: Option<u32>,
    pub strategy_name: String,
    pub youtube_status: ProbeStatus,
    pub youtube_ms: Option<u64>,
    pub youtube_evidence: ProbeEvidence,
    /// A separate sample from the video CDN, only for interactive YouTube finals.
    #[serde(default)]
    pub youtube_video: Option<crate::engine::speedtest::SpeedtestResult>,
    pub discord_status: ProbeStatus,
    pub discord_ms: Option<u64>,
    pub discord_evidence: ProbeEvidence,
    /// Discord CDN image transfer. This is intentionally not called voice:
    /// HTTPS CDN access cannot prove RTC/UDP voice connectivity.
    pub discord_cdn_status: ProbeStatus,
    pub discord_cdn_ms: Option<u64>,
    pub discord_cdn_evidence: ProbeEvidence,
    /// Operational counts 2, Degraded 1, Blocked/Checking 0, summed over the
    /// three measured transport sections (0-6). Higher is better; average
    /// latency breaks ties. The CDN section is not a voice verdict.
    pub score: u32,
    pub average_ping_ms: Option<u64>,
    /// False when the engine never reached Running for this strategy: the
    /// service statuses then mean "unreachable", not "blocked by DPI".
    pub engine_running: bool,
    /// Set when the strategy could not be probed at all (unknown id, engine
    /// failed to start). The caller must show it instead of the statuses.
    pub error: Option<String>,
}

/// Repeated YouTube Web, Discord Gateway and Discord CDN checks. Video body
/// transfer is deferred to the full probe; voice/RTC is not measured here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyScreenResult {
    pub strategy_id: String,
    #[serde(default)]
    pub engine_pid: Option<u32>,
    pub strategy_name: String,
    pub youtube_status: ProbeStatus,
    pub youtube_ms: Option<u64>,
    pub youtube_evidence: ProbeEvidence,
    pub discord_status: ProbeStatus,
    pub discord_ms: Option<u64>,
    pub discord_evidence: ProbeEvidence,
    pub discord_cdn_status: ProbeStatus,
    pub discord_cdn_ms: Option<u64>,
    pub discord_cdn_evidence: ProbeEvidence,
    /// False when the engine never reached Running for this strategy.
    pub engine_running: bool,
    /// Set when the strategy could not be screened at all (unknown id,
    /// engine failed to start). The caller must show it instead of the
    /// status.
    pub error: Option<String>,
}

impl StrategyScreenResult {
    /// Either service can justify a full check: their availability can differ
    /// on the same provider. The engine must have stayed running throughout.
    pub fn is_viable(&self) -> bool {
        self.engine_running
            && self.error.is_none()
            && [self.youtube_status, self.discord_status, self.discord_cdn_status]
                .iter()
                .any(|status| matches!(status, ProbeStatus::Operational | ProbeStatus::Degraded))
    }

    fn latency(&self) -> u64 {
        let values: Vec<_> = [
            (self.youtube_status, self.youtube_ms),
            (self.discord_status, self.discord_ms),
            (self.discord_cdn_status, self.discord_cdn_ms),
        ]
        .into_iter()
        .filter(|(status, _)| screen_status_rank(*status) < 2)
        .filter_map(|(_, ms)| ms)
        .collect();
        if values.is_empty() {
            u64::MAX
        } else {
            (values.iter().map(|&n| n as u128).sum::<u128>() / values.len() as u128) as u64
        }
    }
}

/// Combined status rank, then mean latency of reachable services. Neither
/// service can exclude a candidate solely because the other is unavailable.
///
/// Canonical ordering, mirrored by the frontend auto-tune loop
/// (AutoTuneModal.tsx): the loop runs in the frontend, so Rust cannot
/// own the phase transition — but the rules live here, pinned by unit
/// tests, and the mirror is a transliteration of these three functions.
#[allow(dead_code)]
pub fn screen_status_rank(status: ProbeStatus) -> u8 {
    match status {
        ProbeStatus::Operational => 0,
        ProbeStatus::Degraded => 1,
        _ => 2,
    }
}

#[allow(dead_code)]
pub fn compare_screen_results(a: &StrategyScreenResult, b: &StrategyScreenResult) -> Ordering {
    let rank = |r: &StrategyScreenResult| {
        screen_status_rank(r.youtube_status)
            + screen_status_rank(r.discord_status)
            + screen_status_rank(r.discord_cdn_status)
    };
    rank(a)
        .cmp(&rank(b))
        .then_with(|| a.latency().cmp(&b.latency()))
}

/// Finalists for phase 2: viable screens only, best first, capped at
/// `limit`. Returns owned results in ranked order.
#[allow(dead_code)]
pub fn select_finalists(
    results: &[StrategyScreenResult],
    limit: usize,
) -> Vec<StrategyScreenResult> {
    let mut ranked: Vec<StrategyScreenResult> = results
        .iter()
        .filter(|r| r.is_viable())
        .cloned()
        .collect();
    ranked.sort_by(compare_screen_results);
    ranked.truncate(limit);
    ranked
}

impl Default for DiagnosticsReport {
    fn default() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        Self {
            youtube: Self::empty_metric("YouTube Web", now),
            discord: Self::empty_metric("Discord Gateway", now),
            discord_voice: Self::empty_metric("Discord CDN", now),
            telegram: Self::empty_metric("Telegram Web", now),
            twitter: Self::empty_metric("X (Twitter)", now),
            cloudflare: Self::empty_metric("Cloudflare Global", now),
            timestamp: now,
        }
    }
}

impl DiagnosticsReport {
    fn empty_metric(name: &str, now: u64) -> ProbeMetric {
        ProbeMetric {
            target: name.into(),
            status: ProbeStatus::Checking,
            latency_ms: None,
            dns_ms: None,
            tcp_ms: None,
            http_status: None,
            packet_loss_pct: None,
            last_checked_epoch: now,
            ip_address: None,
            message: "Инициализация проверки...".into(),
        }
    }
}

/// Only built-in services can be selected for periodic background checks.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeTarget {
    Youtube,
    Discord,
    DiscordVoice,
    Telegram,
    Twitter,
    Cloudflare,
}

impl ProbeTarget {
    const ALL: [Self; 6] = [
        Self::Youtube, Self::Discord, Self::DiscordVoice,
        Self::Telegram, Self::Twitter, Self::Cloudflare,
    ];
}

#[derive(Default)]
struct ReportCache {
    generation: u64,
    // A pooled connection carries the path of the engine that established
    // it. Discard the pools together with measurements on every transition.
    clients: Arc<ProbeClients>,
    completed: [Option<Instant>; ProbeTarget::ALL.len()],
    last_deep: Option<Instant>,
    report: DiagnosticsReport,
}

impl ReportCache {
    fn pending(&self, targets: &[ProbeTarget], deep: bool, requested: Instant) -> Vec<ProbeTarget> {
        // Only overlapping deep requests share a measurement. A new manual
        // check always remeasures the entire panel, including hidden cards.
        if deep {
            return if self.last_deep.is_some_and(|when| when >= requested) {
                Vec::new()
            } else {
                ProbeTarget::ALL.to_vec()
            };
        }
        ProbeTarget::ALL.into_iter().filter(|&target| {
            targets.contains(&target) && !self.completed[target as usize]
                .is_some_and(|when| when.elapsed() < Duration::from_secs(30))
        }).collect()
    }

    fn publish(&mut self, generation: u64, measured: &[ProbeTarget], deep: bool, report: DiagnosticsReport) -> Result<DiagnosticsReport, String> {
        if generation != self.generation { return Err("ENGINE_CHANGED".into()); }
        let now = Instant::now();
        for &target in measured {
            self.completed[target as usize] = Some(now);
        }
        if deep { self.last_deep = Some(now); }
        self.report = report.clone();
        Ok(report)
    }
}

#[derive(Default)]
struct ProbeClients {
    standard: OnceLock<reqwest::Client>,
    limited: OnceLock<reqwest::Client>,
}

/// Diagnostics service managing active network probes.
#[derive(Default)]
pub struct DiagnosticsService {
    cache: Arc<RwLock<ReportCache>>,
    measuring: Arc<tokio::sync::Mutex<()>>,
    invalidated: Arc<tokio::sync::Notify>,
    // A strategy gets a fresh pool while sharing report generations and
    // cancellation with the supervisor's diagnostics service.
    clients: Option<Arc<ProbeClients>>,
}

impl DiagnosticsService {
    pub fn new() -> Self {
        Self::default()
    }

    // Build lazily outside the cache lock. A rapid stop/start or a tuning
    // cycle may invalidate several generations without a single panel read.
    fn client(&self) -> reqwest::Client {
        let clients = self.clients.clone().unwrap_or_else(|| self.cache.read().clients.clone());
        clients.standard.get_or_init(|| Self::client_builder().build().unwrap_or_default()).clone()
    }

    fn untrusted_client(&self) -> reqwest::Client {
        let clients = self.clients.clone().unwrap_or_else(|| self.cache.read().clients.clone());
        clients.limited.get_or_init(|| Self::client_builder()
            .redirect(reqwest::redirect::Policy::limited(2))
            .build().unwrap_or_default()).clone()
    }

    /// Compare fresh connections. Reusing the first request's idle socket
    /// skips TCP/TLS setup on subsequent attempts, making a healthy path
    /// look unstable. Normal dashboard requests still use their pool.
    pub fn for_strategy(&self) -> Result<Self, reqwest::Error> {
        let client = Self::client_builder().no_proxy().pool_max_idle_per_host(0).build()?;
        Ok(Self {
            cache: self.cache.clone(),
            measuring: self.measuring.clone(),
            invalidated: self.invalidated.clone(),
            clients: Some(Arc::new(ProbeClients {
                standard: OnceLock::from(client),
                ..Default::default()
            })),
        })
    }

    fn client_builder() -> reqwest::ClientBuilder {
        reqwest::Client::builder()
            .timeout(Duration::from_millis(3500))
            .connect_timeout(Duration::from_millis(2500))
            .danger_accept_invalid_certs(false)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
    }

    /// Retrieves current report snapshot.
    pub fn get_report(&self) -> DiagnosticsReport {
        self.cache.read().report.clone()
    }

    /// A state change may arrive while HTTP is in flight. Never wait for
    /// the network on the event thread or republish the old result later.
    pub fn invalidate(&self) {
        let mut cache = self.cache.write();
        *cache = ReportCache { generation: cache.generation.wrapping_add(1), ..Default::default() };
        self.invalidated.notify_waiters();
    }

    /// Measures DNS lookup and time to HTTP headers separately.
    pub async fn measure_endpoint(
        &self,
        name: &str,
        host: &str,
        port: u16,
        url: &str,
    ) -> ProbeMetric {
        self.measure_endpoint_with(&self.client(), name, host, port, url, ResponseCheck::Headers)
            .await
    }

    /// Same measurement through the redirect-limited untrusted client
    /// (M-6). The block classifier uses it for the through-path signal
    /// of user-supplied targets; built-in targets keep the main client
    /// via their dedicated probe methods.
    pub async fn measure_endpoint_untrusted(
        &self,
        name: &str,
        host: &str,
        port: u16,
        url: &str,
    ) -> ProbeMetric {
        self.measure_endpoint_with(&self.untrusted_client(), name, host, port, url, ResponseCheck::Headers)
            .await
    }

    /// Same as [`Self::measure_endpoint`], but with an explicitly supplied HTTP
    /// client (used for untrusted targets with a redirect-limited client, M-6).
    /// Only a deep sample extends the normal request deadline.
    async fn measure_endpoint_with(
        &self,
        client: &reqwest::Client,
        name: &str,
        host: &str,
        port: u16,
        url: &str,
        check: ResponseCheck,
    ) -> ProbeMetric {
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        // 1. DNS Resolution Phase
        let dns_start = Instant::now();
        let dns_time_ms = if host.parse::<std::net::IpAddr>().is_ok() {
            None
        } else {
            let resolved = timeout(Duration::from_secs(2), lookup_host((host, port))).await;
            let timed_out = resolved.is_err();
            if !resolved.is_ok_and(|result| result.is_ok_and(|mut addrs| addrs.next().is_some())) {
                return ProbeMetric {
                    target: name.into(),
                    status: ProbeStatus::Blocked,
                    latency_ms: None,
                    dns_ms: None,
                    tcp_ms: None,
                    http_status: None,
                    packet_loss_pct: None,
                    last_checked_epoch: now_epoch,
                    ip_address: None,
                    message: if timed_out { "Истекло время ожидания DNS" } else { "DNS не вернул адрес сайта" }.into(),
                };
            }
            Some(dns_start.elapsed().as_millis() as u64)
        };

        // 2. HTTPS Phase — a single connection (TCP + TLS + HTTP) via the pooled client.
        //    NOTE: the previous explicit raw TcpStream::connect phase was removed — it
        //    doubled every probe connection for marginal diagnostic value.
        let http_start = Instant::now();
        // The client's 3.5 s total timeout would cut a body phase
        // short, so a deep probe gets its own per-request budget.
        let mut req = client.get(url);
        if matches!(check, ResponseCheck::Sample(_) | ResponseCheck::YoutubeDeep(_)) {
            req = req.timeout(DEEP_PROBE_DEADLINE);
        }
        let http_res = req.send().await;
        let http_time_ms = http_start.elapsed().as_millis() as u64;

        match http_res {
            Ok(resp) => {
                let status_code = resp.status().as_u16();
                // The pool may have used a different address, redirect or proxy.
                let ip_address = resp.remote_addr().map(|peer| peer.ip().to_string());
                let is_ok = resp.status().is_success() || matches!(status_code, 301 | 302);
                let total_rtt = http_time_ms;

                // Deep phase: headers alone cannot see the ~16 KB TCP
                // freeze, so read the body past 32 KB before calling
                // the endpoint healthy. A generic short sample leaves the
                // header verdict standing; a short YouTube HTML page is
                // degraded as incomplete. The response is consumed here;
                // nothing below uses it (status was copied out first).
                let mut body_sample = None;
                let failure = match check {
                    ResponseCheck::Sample(sample) if is_ok => {
                        body_sample = Some(
                            download_body_sample(
                                resp,
                                sample.target_bytes,
                                sample.pass_bytes,
                                sample.chunk_timeout,
                                http_start + DEEP_PROBE_DEADLINE,
                            )
                            .await,
                        );
                        None
                    }
                    ResponseCheck::YoutubeDeep(sample) if is_ok => {
                        let sample = download_body_sample(
                            resp,
                            sample.target_bytes,
                            sample.pass_bytes,
                            sample.chunk_timeout,
                            http_start + DEEP_PROBE_DEADLINE,
                        )
                        .await;
                        let valid = valid_youtube_html(&sample.prefix);
                        body_sample = Some(sample);
                        (!valid).then_some("YouTube вернул HTTP-ответ без ожидаемой HTML-оболочки")
                    }
                    ResponseCheck::YoutubeHtml if is_ok => {
                        let valid = small_body(resp, YOUTUBE_HTML_SAMPLE_BYTES)
                            .await
                            .is_some_and(|body| valid_youtube_html(&body));
                        (!valid).then_some("YouTube вернул HTTP-ответ без ожидаемой HTML-оболочки")
                    }
                    ResponseCheck::NoContent => (status_code != 204)
                        .then_some("YouTube не вернул ожидаемый HTTP 204"),
                    ResponseCheck::Gateway => {
                        let valid = small_body(resp, 4096).await.is_some_and(|b| valid_gateway(&b));
                        (!valid).then_some("Discord не вернул адрес Gateway")
                    }
                    ResponseCheck::Avatar => {
                        let valid = small_body(resp, 64 * 1024).await.is_some_and(|b| {
                            b.starts_with(b"\x89PNG\r\n\x1a\n") && b.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
                        });
                        (!valid).then_some("Discord CDN не вернул изображение PNG")
                    }
                    _ => None,
                };
                let stalled = matches!(
                    body_sample.as_ref().map(|s| s.verdict),
                    Some(BodyVerdict::Stalled)
                );
                let short_body = matches!(check, ResponseCheck::YoutubeDeep(_)) && matches!(
                    body_sample.as_ref().map(|s| s.verdict),
                    Some(BodyVerdict::ShortBody)
                );

                let (status, msg) = if let Some(reason) = failure {
                    (ProbeStatus::Blocked, format!("{reason} (HTTP {status_code})"))
                } else if stalled {
                    let kb = body_sample
                        .as_ref()
                        .map(|s| s.bytes_downloaded / 1024)
                        .unwrap_or(0);
                    let msg = if kb == 0 {
                        "Соединение устанавливается, но загрузка не начинается — похоже на заморозку потока"
                            .to_string()
                    } else {
                        format!(
                            "Соединение устанавливается, но загрузка виснет после {} КБ — похоже на заморозку потока",
                            kb
                        )
                    };
                    (ProbeStatus::Degraded, msg)
                } else if short_body {
                    (
                        ProbeStatus::Degraded,
                        "YouTube HTML завершился раньше контрольного объёма".to_string(),
                    )
                } else if is_ok {
                    if total_rtt > 450 {
                        (ProbeStatus::Degraded, format!("Работает с задержкой (RTT: {}мс, HTTP {})", total_rtt, status_code))
                    } else {
                        (ProbeStatus::Operational, format!("Отличный отклик (RTT: {}мс)", total_rtt))
                    }
                } else {
                    (ProbeStatus::Degraded, format!("Ответ HTTP {} (RTT: {}мс)", status_code, total_rtt))
                };

                ProbeMetric {
                    target: name.into(),
                    status,
                    latency_ms: (status != ProbeStatus::Blocked).then_some(total_rtt),
                    dns_ms: dns_time_ms,
                    tcp_ms: None,
                    http_status: Some(status_code),
                    packet_loss_pct: None,
                    last_checked_epoch: now_epoch,
                    ip_address,
                    message: msg,
                }
            }
            Err(e) => {
                ProbeMetric {
                    target: name.into(),
                    status: ProbeStatus::Blocked,
                    latency_ms: None,
                    dns_ms: dns_time_ms,
                    tcp_ms: None,
                    http_status: None,
                    packet_loss_pct: None,
                    last_checked_epoch: now_epoch,
                    ip_address: None,
                    message: if e.is_timeout() {
                        "Истекло время ожидания ответа".into()
                    } else if e.is_connect() {
                        "Не удалось установить соединение".into()
                    } else {
                        format!("Ошибка HTTP: {}", e.without_url())
                    },
                }
            }
        }
    }

    /// Cheap YouTube availability check for periodic diagnostics. Keep this
    /// on generate_204: the 30 s watchdog must not download HTML repeatedly.
    pub async fn probe_youtube(&self) -> ProbeMetric {
        self.measure_endpoint_with(
            &self.client(),
            "YouTube Web",
            "www.youtube.com",
            443,
            "https://www.youtube.com/generate_204",
            ResponseCheck::NoContent,
        ).await
    }

    /// Content-aware YouTube Web check for explicit auto-tune screens only.
    /// It reads at most 64 KiB and rejects a 200 block/captive page without
    /// adding body traffic to the periodic dashboard/watchdog probe.
    pub async fn probe_youtube_web_content(&self) -> ProbeMetric {
        self.measure_endpoint_with(
            &self.client(),
            "YouTube Web",
            "www.youtube.com",
            443,
            "https://www.youtube.com/",
            ResponseCheck::YoutubeHtml,
        )
        .await
    }

    /// YouTube probe with a body phase: the plain probe stops at
    /// headers (generate_204 has no body at all), so it cannot see
    /// the ~16 KB TCP freeze. The deep probe fetches the homepage
    /// and reads past 32 KB; a stall below that marks the endpoint
    /// Degraded, which the watchdog treats as degradation. Used by
    /// refresh_probes (watchdog ticks, manual refresh) and by the
    /// auto-tune finals — NOT by the 30 s polling loop, which keeps
    /// the light probe (a 48 KB homepage fetch every 30 s would be
    /// ~140 MB/day and risks tripping YouTube's bot defenses).
    pub async fn probe_youtube_deep(&self) -> ProbeMetric {
        self.measure_endpoint_with(
            &self.client(),
            "YouTube Web",
            "www.youtube.com",
            443,
            "https://www.youtube.com/",
            ResponseCheck::YoutubeDeep(BodyCheck {
                target_bytes: DEEP_PROBE_TARGET_BYTES,
                pass_bytes: DEEP_PROBE_PASS_BYTES,
                chunk_timeout: DEEP_PROBE_CHUNK_TIMEOUT,
            }),
        )
        .await
    }

    /// Probes Discord Gateway.
    pub async fn probe_discord(&self) -> ProbeMetric {
        self.measure_endpoint_with(
            &self.client(),
            "Discord Gateway",
            "discord.com",
            443,
            "https://discord.com/api/v10/gateway",
            ResponseCheck::Gateway,
        ).await
    }

    /// Public static asset. The voice regions API requires authentication and
    /// its HTTP response says nothing about a client's UDP voice connection.
    pub async fn probe_discord_cdn(&self) -> ProbeMetric {
        self.measure_endpoint_with(
            &self.client(),
            "Discord CDN",
            "cdn.discordapp.com",
            443,
            "https://cdn.discordapp.com/embed/avatars/0.png",
            ResponseCheck::Avatar,
        ).await
    }

    /// Probes Telegram Web.
    pub async fn probe_telegram(&self) -> ProbeMetric {
        self.measure_endpoint(
            "Telegram Web",
            "web.telegram.org",
            443,
            "https://web.telegram.org",
        ).await
    }

    /// Probes X / Twitter.
    pub async fn probe_twitter(&self) -> ProbeMetric {
        self.measure_endpoint(
            "X (Twitter)",
            "x.com",
            443,
            "https://x.com",
        ).await
    }

    /// Probes Cloudflare Global Network.
    pub async fn probe_cloudflare(&self) -> ProbeMetric {
        self.measure_endpoint(
            "Cloudflare Global",
            "1.1.1.1",
            443,
            "https://1.1.1.1",
        ).await
    }

    /// User-initiated custom ping for a domain or URL.
    ///
    /// SECURITY (M-6): this is reachable via IPC, so it must not become a blind
    /// SSRF oracle running with admin rights: HTTPS only, no private/loopback/
    /// link-local targets (including a DNS-rebinding check), max 2 redirects.
    pub async fn probe_custom(&self, target_input: &str) -> ProbeMetric {
        let clean = target_input.trim();
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let blocked = |msg: &str| ProbeMetric {
            target: clean.into(),
            status: ProbeStatus::Blocked,
            latency_ms: None,
            dns_ms: None,
            tcp_ms: None,
            http_status: None,
            packet_loss_pct: None,
            last_checked_epoch: now_epoch,
            ip_address: None,
            message: msg.into(),
        };

        if clean.is_empty() {
            return blocked("Пустая цель для пробы");
        }
        if clean.starts_with("http://") {
            return blocked("HTTP запрещён для произвольных проб — используйте HTTPS");
        }
        let url_str = if clean.starts_with("https://") {
            clean.to_string()
        } else {
            let hostport = clean.split('/').next().unwrap_or(clean);
            format!("https://{}", hostport)
        };
        let parsed = match reqwest::Url::parse(&url_str) {
            Ok(u) if u.scheme() == "https" => u,
            _ => return blocked("Некорректный URL — разрешён только HTTPS"),
        };
        let host = parsed.host_str().unwrap_or_default().to_string();
        if host.is_empty() {
            return blocked("Не указан хост цели");
        }
        let port = parsed.port_or_known_default().unwrap_or(443);

        // 1. IP literals must be publicly routable.
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            if !is_public_ip(&ip) {
                return blocked("Приватные и локальные IP запрещены для проб");
            }
        } else {
            // 2. Block localhost-style hostnames outright.
            let h = host.to_lowercase();
            if h == "localhost"
                || h.ends_with(".localhost")
                || h.ends_with(".local")
                || h.ends_with(".internal")
                || h.ends_with(".invalid")
            {
                return blocked("Локальные хосты запрещены для проб");
            }
            // 3. DNS-rebinding guard: resolve and require every returned
            // address to be publicly routable.
            match timeout(
                Duration::from_millis(2000),
                lookup_host(format!("{}:{}", host, port)),
            )
            .await
            {
                Ok(Ok(addrs)) => {
                    let mut any = false;
                    for a in addrs {
                        any = true;
                        if !is_public_ip(&a.ip()) {
                            return blocked("Хост резолвится в приватный IP — проба запрещена");
                        }
                    }
                    if !any {
                        return blocked("Хост не резолвится в IP-адреса");
                    }
                }
                _ => return blocked("Ошибка DNS при проверке цели пробы"),
            }
        }

        self.measure_endpoint_with(&self.untrusted_client(), &host, &host, port, &url_str, ResponseCheck::Headers)
            .await
    }

    /// Only visible views request these reports. Coalesce tab switches and
    /// reuse a recent deep check instead of replacing it with a light one.
    pub async fn visible_report(&self, targets: Option<Vec<ProbeTarget>>) -> Result<DiagnosticsReport, String> {
        self.measure_report(targets.as_deref().unwrap_or(&ProbeTarget::ALL), false).await
    }

    /// Same, but YouTube runs the deep body probe: the watchdog and
    /// manual refreshes see the ~16 KB TCP freeze the light probe
    /// cannot. Costs one homepage fetch (≈48 KB + one chunk, ≤12 s
    /// wall: 2 s DNS + 10 s HTTP) per run.
    pub async fn run_probes_now_deep(&self) -> Result<DiagnosticsReport, String> {
        self.measure_report(&ProbeTarget::ALL, true).await
    }

    async fn measure_report(&self, targets: &[ProbeTarget], deep: bool) -> Result<DiagnosticsReport, String> {
        // A stale deep check can otherwise hold the next run's panel behind
        // DNS and body deadlines. Drop both pending and in-flight work.
        let (generation, invalidated) = {
            let cache = self.cache.read();
            (cache.generation, self.invalidated.notified())
        };
        tokio::select! {
            biased;
            _ = invalidated => Err("ENGINE_CHANGED".into()),
            result = self.measure_generation(targets, deep, generation) => result,
        }
    }

    async fn measure_generation(&self, targets: &[ProbeTarget], deep: bool, generation: u64) -> Result<DiagnosticsReport, String> {
        let requested = Instant::now();
        let _guard = self.measuring.lock().await;
        let (pending, mut report) = {
            let cache = self.cache.read();
            if generation != cache.generation { return Err("ENGINE_CHANGED".into()); }
            let pending = cache.pending(targets, deep, requested);
            if pending.is_empty() { return Ok(cache.report.clone()); }
            (pending, cache.report.clone())
        };
        // Keep original timestamps for cached cards so switching views cannot
        // manufacture history samples or renew an unrelated service's TTL.
        use ProbeTarget::*;
        tokio::join!(
            async { if pending.contains(&Youtube) {
                report.youtube = if deep { self.probe_youtube_deep().await } else { self.probe_youtube().await };
            } },
            async { if pending.contains(&Discord) { report.discord = self.probe_discord().await; } },
            async { if pending.contains(&DiscordVoice) { report.discord_voice = self.probe_discord_cdn().await; } },
            async { if pending.contains(&Telegram) { report.telegram = self.probe_telegram().await; } },
            async { if pending.contains(&Twitter) { report.twitter = self.probe_twitter().await; } },
            async { if pending.contains(&Cloudflare) { report.cloudflare = self.probe_cloudflare().await; } },
        );
        report.timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.cache.write().publish(generation, &pending, deep, report)
    }
}

/// Returns true only for publicly routable IP addresses (M-6 SSRF guard).
/// Uses explicit range checks (no nightly-only `is_global`) so the result does
/// not depend on the toolchain version.
///
/// `pub(crate)`: the block classifier (engine::block_classifier) applies the
/// same guard to every address it is about to connect to, including addresses
/// coming from the *system* resolver (§3.3 of the classifier design).
pub(crate) fn is_public_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            if o[0] == 10 {
                return false;
            } // 10.0.0.0/8
            if o[0] == 172 && (16..=31).contains(&o[1]) {
                return false;
            } // 172.16.0.0/12
            if o[0] == 192 && o[1] == 168 {
                return false;
            } // 192.168.0.0/16
            if o[0] == 127 {
                return false;
            } // 127.0.0.0/8 loopback
            if o[0] == 169 && o[1] == 254 {
                return false;
            } // 169.254.0.0/16 link-local
            if o[0] >= 224 {
                return false;
            } // 224.0.0.0/4 multicast + 240.0.0.0/4 reserved
            if o[0] == 0 {
                return false;
            } // 0.0.0.0/8 ("this network")
            if o[0] == 100 && (64..=127).contains(&o[1]) {
                return false;
            } // 100.64.0.0/10 CGNAT
            // Documentation / TEST-NET ranges
            if (o[0] == 192 && o[1] == 0 && o[2] == 2)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113)
            {
                return false;
            }
            true
        }
        std::net::IpAddr::V6(v6) => {
            // IPv4-mapped (::ffff:a.b.c.d) and IPv4-compatible
            // (::a.b.c.d) addresses embed an IPv4 address: judge them
            // by the IPv4 rules above. Without this, ::ffff:192.168.0.1
            // would sail through the v6 range checks below as "public"
            // while connecting into the LAN all the same.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(&std::net::IpAddr::V4(v4));
            }
            let seg = v6.segments();
            if seg[..6] == [0, 0, 0, 0, 0, 0] {
                // IPv4-compatible form. :: and ::1 also land here and
                // are rejected by the IPv4 rules (0.0.0.0/8).
                let v4 = std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    seg[6] as u8,
                    (seg[7] >> 8) as u8,
                    seg[7] as u8,
                );
                return is_public_ip(&std::net::IpAddr::V4(v4));
            }
            if v6.is_loopback() || v6.is_multicast() || v6.is_unspecified() {
                return false;
            }
            if (seg[0] & 0xfe00) == 0xfc00 {
                return false;
            } // fc00::/7 unique local
            if (seg[0] & 0xffc0) == 0xfe80 {
                return false;
            } // fe80::/10 link-local
            if seg[0] == 0x2001 && seg[1] == 0x0db8 {
                return false;
            } // 2001:db8::/32 documentation
            true
        }
    }
}

/// Splits a `host`, `host:port`, `[::1]` or `[::1]:port` input into (host, port).
/// IPv6-aware: a bare IPv6 literal (multiple colons, no brackets) is never split.
fn parse_host_port(input: &str) -> (String, u16) {
    let input = input.trim();
    if input.is_empty() {
        return ("google.com".to_string(), 443);
    }
    if let Some(rest) = input.strip_prefix('[') {
        // Bracketed IPv6 literal, optionally followed by :port
        if let Some(end) = rest.find(']') {
            let host = format!("[{}]", &rest[..end]);
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(443);
            return (host, port);
        }
        return (input.to_string(), 443);
    }
    // Only split on ':' when there is exactly one (hostname / IPv4 + port)
    if input.matches(':').count() == 1 {
        if let Some((h, p)) = input.split_once(':') {
            if !h.is_empty() {
                if let Ok(port) = p.parse::<u16>() {
                    return (h.to_string(), port);
                }
            }
        }
    }
    (input.to_string(), 443)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{
        download_body_sample, is_public_ip, parse_host_port, select_finalists, BodyCheck,
        BodyVerdict, DiagnosticsService, ProbeEvidence, ProbeMetric, ProbeStatus,
        StrategyScreenResult, PROBE_EVIDENCE_SCHEMA_VERSION, status_is_reachable,
    };

    #[test]
    fn an_engine_change_discards_late_measurements_and_cached_results() {
        let service = DiagnosticsService::new();
        let started = Instant::now();
        let report = super::DiagnosticsReport { timestamp: 1, ..Default::default() };
        let all = &super::ProbeTarget::ALL;
        service.cache.write().publish(0, all, false, report.clone()).unwrap();
        assert!(service.cache.read().pending(all, false, started).is_empty());
        assert_eq!(service.cache.read().pending(all, true, started), all);
        service.cache.write().publish(0, all, true, report.clone()).unwrap();
        assert!(service.cache.read().pending(all, true, started).is_empty());
        service.invalidate();
        assert!(service.cache.write().publish(0, all, true, report).is_err());
        assert_eq!(service.cache.read().pending(all, false, started), all);
        assert_ne!(service.get_report().timestamp, 1);
    }

    #[test]
    fn switching_views_only_requests_missing_or_expired_cards() {
        use super::ProbeTarget::{self, *};
        let mut cache = super::ReportCache::default();
        let now = Instant::now();
        let simple = [Youtube, Discord, DiscordVoice, Telegram];
        cache.publish(0, &simple, false, Default::default()).unwrap();
        assert_eq!(cache.pending(&ProbeTarget::ALL, false, now), [Twitter, Cloudflare]);
        assert!(cache.pending(&[Discord, Telegram], false, now).is_empty());
        cache.completed[Discord as usize] = Some(now - Duration::from_secs(31));
        assert_eq!(cache.pending(&[Discord, Discord, Twitter], false, now), [Discord, Twitter]);
        assert!(cache.pending(&[], false, now).is_empty());
        assert!(serde_json::from_str::<ProbeTarget>(r#""not_a_target""#).is_err());
        assert_eq!(serde_json::from_str::<ProbeTarget>(r#""discord_voice""#).unwrap(), DiscordVoice);
    }

    #[tokio::test]
    async fn engine_change_releases_queued_checks_before_the_previous_request_finishes() {
        let service = DiagnosticsService::new();
        let busy = service.measuring.lock().await;
        let mut queued = Box::pin(service.run_probes_now_deep());
        tokio::select! {
            biased;
            _ = &mut queued => panic!("the first measurement is still in progress"),
            _ = std::future::ready(()) => {}
        }
        service.invalidate();
        let result = tokio::time::timeout(Duration::from_secs(1), queued).await.unwrap();
        assert_eq!(result.unwrap_err(), "ENGINE_CHANGED");
        drop(busy);
        assert!(service.visible_report(Some(vec![])).await.is_ok());
    }

    #[test]
    fn strategy_probes_keep_fresh_connections_and_share_cancellation() {
        let service = DiagnosticsService::new();
        let probe = service.for_strategy().unwrap();
        assert!(Arc::ptr_eq(&service.cache, &probe.cache));
        assert!(Arc::ptr_eq(&service.measuring, &probe.measuring));
        assert!(Arc::ptr_eq(&service.invalidated, &probe.invalidated));
        assert!(probe.clients.is_some());
        assert!(!Arc::ptr_eq(&service.cache.read().clients, probe.clients.as_ref().unwrap()));
    }

    #[tokio::test]
    async fn connection_reuse_stops_at_an_engine_change() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, mut seen) = tokio::sync::mpsc::channel(4);
        let server = tokio::spawn(async move {
            for id in 1u32.. {
                let (stream, _) = listener.accept().await.unwrap();
                let sent = sent.clone();
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if !line.is_empty() { continue; }
                        if sent.send(id).await.is_err() { break; }
                        if write.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").await.is_err() { break; }
                    }
                });
            }
        });
        let service = DiagnosticsService::new();
        let url = format!("http://{addr}/");
        let mut connections = Vec::new();
        for i in 0..4 {
            if i == 2 { service.invalidate(); }
            let metric = service.measure_endpoint("test", "127.0.0.1", addr.port(), &url).await;
            assert_eq!(metric.http_status, Some(204));
            connections.push(tokio::time::timeout(Duration::from_secs(1), seen.recv()).await.unwrap().unwrap());
        }
        let strategy = service.for_strategy().unwrap();
        for _ in 0..2 {
            let metric = strategy.measure_endpoint("test", "127.0.0.1", addr.port(), &url).await;
            assert_eq!(metric.http_status, Some(204));
            connections.push(tokio::time::timeout(Duration::from_secs(1), seen.recv()).await.unwrap().unwrap());
        }
        server.abort();
        assert_eq!(connections, [1, 1, 2, 2, 3, 4]);
    }

    /// Behaviors for the local test HTTP server (one connection).
    enum TestBody {
        Payload(&'static [u8]),
        NoContent,
        /// Send `n` bytes at once, then close (Content-Length: n).
        Full(usize),
        /// Send `n` bytes, then hold the connection open without
        /// closing (Content-Length claims 1 MiB): the probe must
        /// notice the stall itself, not a close.
        StallAfter(usize),
    }

    async fn spawn_test_server(body: TestBody) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                // Read the request (until end of headers).
                let mut buf = [0u8; 4096];
                let mut req = Vec::new();
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            req.extend_from_slice(&buf[..n]);
                            if req.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                match body {
                    TestBody::NoContent => {
                        let _ = socket.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").await;
                    }
                    TestBody::Payload(payload) => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = socket.write_all(head.as_bytes()).await;
                        let _ = socket.write_all(payload).await;
                    }
                    TestBody::Full(n) => {
                        let payload = vec![b'x'; n];
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            n
                        );
                        let _ = socket.write_all(head.as_bytes()).await;
                        let _ = socket.write_all(&payload).await;
                    }
                    TestBody::StallAfter(n) => {
                        let payload = vec![b'x'; n];
                        let head = "HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\n\r\n";
                        let _ = socket.write_all(head.as_bytes()).await;
                        let _ = socket.write_all(&payload).await;
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                }
            }
        });
        addr
    }

    #[tokio::test]
    async fn cdn_requires_complete_image_even_on_http_success() {
        let png = include_bytes!("../../icons/32x32.png");
        let diag = DiagnosticsService::new();
        for (body, expected) in [
            (&png[..], ProbeStatus::Operational),
            (&png[..png.len() - 12], ProbeStatus::Blocked),
            (&b"<html>sign in</html>"[..], ProbeStatus::Blocked),
        ] {
            let addr = spawn_test_server(TestBody::Payload(body)).await;
            let metric = diag.measure_endpoint_with(
                &diag.client(), "CDN", "127.0.0.1", addr.port(), &format!("http://{addr}/"),
                super::ResponseCheck::Avatar,
            ).await;
            assert_eq!(metric.http_status, Some(200));
            assert_eq!(metric.status, expected);
            assert_eq!(metric.packet_loss_pct, None);
        }
    }

    #[tokio::test]
    async fn service_checks_require_the_expected_reply_and_report_the_actual_peer() {
        use super::ResponseCheck::{Gateway, NoContent, YoutubeHtml};
        let diag = DiagnosticsService::new();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (check, body, expected) in [
            (NoContent, TestBody::NoContent, ProbeStatus::Operational),
            (NoContent, TestBody::Payload(b"<html>sign in</html>"), ProbeStatus::Blocked),
            (Gateway, TestBody::Payload(br#"{"url":"wss://gateway.discord.gg"}"#), ProbeStatus::Operational),
            (Gateway, TestBody::Payload(br#"{"url":"https://gateway.discord.gg"}"#), ProbeStatus::Blocked),
            (Gateway, TestBody::Payload(br#"{"url":"wss://example.org"}"#), ProbeStatus::Blocked),
            (Gateway, TestBody::Payload(b"<html>sign in</html>"), ProbeStatus::Blocked),
            (Gateway, TestBody::Full(4097), ProbeStatus::Blocked),
            (YoutubeHtml, TestBody::Payload(br#"<ytd-app><script>ytInitialData INNERTUBE_API_KEY</script></ytd-app>"#), ProbeStatus::Operational),
            (YoutubeHtml, TestBody::Payload(b"<html>HTTP 200 access denied captcha</html>"), ProbeStatus::Blocked),
        ] {
            let addr = spawn_test_server(body).await;
            let metric = diag.measure_endpoint_with(
                &client, "test", "127.0.0.2", addr.port(), &format!("http://{addr}/"), check,
            ).await;
            assert_eq!(metric.status, expected, "{}", metric.message);
            assert_eq!(metric.ip_address.as_deref(), Some("127.0.0.1"));
            assert_eq!(metric.dns_ms, None);
            assert_eq!(metric.latency_ms.is_some(), expected == ProbeStatus::Operational);
        }
    }

    fn synthetic_metric(status: ProbeStatus, latency_ms: Option<u64>, http_status: Option<u16>) -> ProbeMetric {
        ProbeMetric {
            target: "fixture".into(),
            status,
            latency_ms,
            dns_ms: None,
            tcp_ms: None,
            http_status,
            packet_loss_pct: None,
            last_checked_epoch: 1,
            ip_address: Some("192.0.2.1".into()),
            message: "fixture".into(),
        }
    }

    #[test]
    fn youtube_html_validator_rejects_http_200_walls() {
        assert!(super::valid_youtube_html(
            br#"<html><ytd-app><script>var ytInitialData={}; var INNERTUBE_API_KEY='x';</script></ytd-app></html>"#
        ));
        assert!(!super::valid_youtube_html(
            br#"<html><body>captcha: unusual traffic</body></html>"#
        ));
        assert!(!super::valid_youtube_html(
            br#"<ytd-app><title>Before you continue to YouTube</title></ytd-app>"#
        ));
        assert!(!super::valid_youtube_html(br#"<html><title>YouTube</title></html>"#));
    }

    #[tokio::test]
    async fn repeated_probe_keeps_median_and_marks_instability() {
        let mut samples = vec![
            synthetic_metric(ProbeStatus::Operational, Some(40), Some(200)),
            synthetic_metric(ProbeStatus::Operational, Some(42), Some(200)),
        ];
        samples[0].message = "first attempt".into();
        samples[1].message = "second attempt".into();
        let stable = super::repeat_probe("fixture", move || {
            std::future::ready(samples.remove(0))
        })
        .await;
        assert_eq!(stable.evidence.attempt_count, 2);
        assert_eq!(stable.evidence.median_ms, Some(41));
        assert_eq!(stable.evidence.mean_ms, Some(41));
        assert_eq!(stable.evidence.success_count, 2);
        assert_eq!(
            stable.evidence.attempt_messages,
            vec!["first attempt", "second attempt"]
        );
        assert!(!stable.evidence.unstable);

        let mut samples = vec![
            synthetic_metric(ProbeStatus::Operational, Some(40), Some(200)),
            synthetic_metric(ProbeStatus::Blocked, None, None),
            synthetic_metric(ProbeStatus::Degraded, Some(44), Some(200)),
        ];
        let unstable = super::repeat_probe("fixture", move || {
            std::future::ready(samples.remove(0))
        })
        .await;
        assert_eq!(unstable.evidence.attempt_count, 3);
        assert_eq!(unstable.evidence.success_count, 1);
        assert_eq!(unstable.metric.status, ProbeStatus::Degraded);
        assert!(unstable.evidence.unstable);
    }

    #[tokio::test]
    async fn repeated_probe_does_not_immediately_retry_rate_limit() {
        let mut samples = vec![
            synthetic_metric(ProbeStatus::Degraded, None, Some(429)),
            synthetic_metric(ProbeStatus::Blocked, None, Some(429)),
            synthetic_metric(ProbeStatus::Operational, Some(20), Some(200)),
        ];
        let result = super::repeat_probe("fixture", move || {
            std::future::ready(samples.remove(0))
        })
        .await;
        assert_eq!(result.evidence.attempt_count, 1);
        assert_eq!(result.evidence.success_count, 0);
        assert_eq!(result.metric.status, ProbeStatus::Degraded);
        assert!(result.evidence.unstable);
        assert!(result.metric.message.contains("HTTP 429"));
    }

    #[tokio::test]
    async fn later_rate_limit_overrides_representative_http_status() {
        for before in [vec![120], vec![20, 680]] {
            let attempts = before.len() + 1;
            let mut samples = before.into_iter().map(|ms| synthetic_metric(ProbeStatus::Operational, Some(ms), Some(200)))
                .chain(std::iter::once(synthetic_metric(ProbeStatus::Degraded, Some(33), Some(429))));
            let result = super::repeat_probe("fixture", move || std::future::ready(samples.next().expect("retry after 429"))).await;
            assert_eq!(result.metric.http_status, Some(429));
            assert_eq!(result.evidence.attempt_count as usize, attempts);
            assert!(result.evidence.unstable);
            assert_ne!(result.metric.status, ProbeStatus::Operational);
        }
    }

    #[tokio::test]
    async fn repeated_probe_marks_consistently_successful_but_jittery_latency_degraded() {
        let mut samples = vec![
            synthetic_metric(ProbeStatus::Operational, Some(40), Some(200)),
            synthetic_metric(ProbeStatus::Operational, Some(400), Some(200)),
            synthetic_metric(ProbeStatus::Operational, Some(45), Some(200)),
        ];
        let result = super::repeat_probe("fixture", move || {
            std::future::ready(samples.remove(0))
        })
        .await;
        assert_eq!(result.evidence.attempt_count, 3);
        assert_eq!(result.evidence.median_ms, Some(45));
        assert_eq!(result.evidence.spread_ms, Some(360));
        assert!(result.evidence.unstable);
        assert_eq!(result.metric.status, ProbeStatus::Degraded);
    }

    async fn sample_from(addr: std::net::SocketAddr) -> super::BodySample {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let resp = client
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap();
        download_body_sample(
            resp,
            48 * 1024,
            32 * 1024,
            Duration::from_millis(200),
            Instant::now() + Duration::from_secs(5),
        )
        .await
    }

    #[tokio::test]
    async fn test_body_sample_passes_fast_body() {
        let addr = spawn_test_server(TestBody::Full(64 * 1024)).await;
        let sample = sample_from(addr).await;
        assert_eq!(sample.verdict, BodyVerdict::Passed);
        assert!(sample.bytes_downloaded >= 32 * 1024);
    }

    #[tokio::test]
    async fn test_body_sample_stalls_on_drip() {
        // The freeze shape: 16 KB arrive, then nothing — no close,
        // no error. The sample must say Stalled with exactly the
        // bytes that arrived, not hang and not pass.
        let addr = spawn_test_server(TestBody::StallAfter(16 * 1024)).await;
        let sample = sample_from(addr).await;
        assert_eq!(sample.verdict, BodyVerdict::Stalled);
        assert_eq!(sample.bytes_downloaded, 16 * 1024);
    }

    #[tokio::test]
    async fn test_body_sample_short_body_is_inconclusive() {
        let addr = spawn_test_server(TestBody::Full(4 * 1024)).await;
        let sample = sample_from(addr).await;
        assert_eq!(sample.verdict, BodyVerdict::ShortBody);
        assert_eq!(sample.bytes_downloaded, 4 * 1024);
    }

    fn test_body_check() -> BodyCheck {
        BodyCheck {
            target_bytes: 48 * 1024,
            pass_bytes: 32 * 1024,
            chunk_timeout: Duration::from_millis(200),
        }
    }

    async fn deep_metric_from(addr: std::net::SocketAddr) -> super::ProbeMetric {
        let diag = DiagnosticsService::new();
        diag.measure_endpoint_with(
            &diag.client(),
            "test",
            "127.0.0.1",
            addr.port(),
            &format!("http://{addr}/"),
            super::ResponseCheck::Sample(test_body_check()),
        )
        .await
    }

    async fn youtube_deep_metric_from(addr: std::net::SocketAddr) -> super::ProbeMetric {
        let diag = DiagnosticsService::new();
        diag.measure_endpoint_with(
            &diag.client(),
            "YouTube",
            "127.0.0.1",
            addr.port(),
            &format!("http://{addr}/"),
            super::ResponseCheck::YoutubeDeep(test_body_check()),
        )
        .await
    }

    #[tokio::test]
    async fn test_deep_probe_marks_freeze_degraded() {
        // Headers arrive fine (200) but the body freezes at 16 KB:
        // the header-only verdict would be Operational — the deep
        // probe must say Degraded so the watchdog escalates.
        let addr = spawn_test_server(TestBody::StallAfter(16 * 1024)).await;
        let metric = deep_metric_from(addr).await;
        assert_eq!(metric.status, ProbeStatus::Degraded);
        assert!(metric.message.contains("виснет"), "{}", metric.message);
        assert_eq!(metric.http_status, Some(200));
    }

    #[tokio::test]
    async fn deep_probe_distinguishes_a_complete_body_from_a_stall_at_the_same_size() {
        for size in [32 * 1024, 40 * 1024] {
            let complete = spawn_test_server(TestBody::Full(size)).await;
            assert_eq!(sample_from(complete).await.verdict, BodyVerdict::Passed);

            let stalled = spawn_test_server(TestBody::StallAfter(size)).await;
            let metric = deep_metric_from(stalled).await;
            assert_eq!(metric.http_status, Some(200));
            assert_eq!(
                metric.status, ProbeStatus::Degraded,
                "{size}: {}", metric.message
            );
            assert!(metric.message.contains(&format!("{} КБ", size / 1024)));
        }
    }

    #[tokio::test]
    async fn test_deep_probe_zero_bytes_message() {
        // Headers arrive, the body never starts: the message must
        // not read "stalls after 0 KB".
        let addr = spawn_test_server(TestBody::StallAfter(0)).await;
        let metric = deep_metric_from(addr).await;
        assert_eq!(metric.status, ProbeStatus::Degraded);
        assert!(
            metric.message.contains("не начинается"),
            "{}",
            metric.message
        );
    }

    #[tokio::test]
    async fn test_deep_probe_passes_healthy_body() {
        let addr = spawn_test_server(TestBody::Full(64 * 1024)).await;
        let metric = deep_metric_from(addr).await;
        assert_eq!(metric.status, ProbeStatus::Operational);
    }

    #[tokio::test]
    async fn test_deep_probe_short_body_keeps_header_verdict() {
        // A 4 KB body that ends cleanly cannot judge the path: the
        // header verdict stands, no false Degraded.
        let addr = spawn_test_server(TestBody::Full(4 * 1024)).await;
        let metric = deep_metric_from(addr).await;
        assert_eq!(metric.status, ProbeStatus::Operational);
    }

    #[tokio::test]
    async fn youtube_deep_probe_marks_a_valid_but_short_html_page_degraded() {
        let body = br#"<ytd-app><script>ytInitialData INNERTUBE_API_KEY</script></ytd-app>"#;
        let addr = spawn_test_server(TestBody::Payload(body)).await;
        let metric = youtube_deep_metric_from(addr).await;
        assert_eq!(metric.http_status, Some(200));
        assert_eq!(metric.status, ProbeStatus::Degraded);
        assert!(metric.message.contains("раньше контрольного объёма"));
    }

    fn screen(id: &str, status: ProbeStatus, ms: Option<u64>) -> StrategyScreenResult {
        StrategyScreenResult {
            strategy_id: id.to_string(),
            engine_pid: Some(42),
            strategy_name: id.to_string(),
            youtube_status: status,
            youtube_ms: ms,
            youtube_evidence: ProbeEvidence {
                schema_version: PROBE_EVIDENCE_SCHEMA_VERSION,
                measurement_scope: "youtube_web".into(),
                attempt_count: 1,
                success_count: u8::from(status_is_reachable(status)),
                attempt_messages: vec!["fixture".into()],
                median_ms: ms,
                mean_ms: ms,
                spread_ms: Some(0),
                unstable: false,
            },
            discord_status: ProbeStatus::Blocked,
            discord_ms: None,
            discord_evidence: ProbeEvidence::unavailable("discord_gateway"),
            discord_cdn_status: ProbeStatus::Blocked,
            discord_cdn_ms: None,
            discord_cdn_evidence: ProbeEvidence::unavailable("discord_cdn_image"),
            engine_running: true,
            error: None,
        }
    }

    #[test]
    fn test_screen_result_serializes_snake_case() {
        // The frontend reads these exact field names; a rename breaks the
        // modal silently (undefined statuses, no crash).
        let r = screen("yt4k", ProbeStatus::Operational, Some(84));
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["strategy_id"], "yt4k");
        assert_eq!(v["strategy_name"], "yt4k");
        assert_eq!(v["youtube_status"], "operational");
        assert_eq!(v["youtube_ms"], 84);
        assert_eq!(v["discord_status"], "blocked");
        assert_eq!(v["discord_cdn_status"], "blocked");
        assert_eq!(v["youtube_evidence"]["schema_version"], 1);
        assert_eq!(v["youtube_evidence"]["measurement_scope"], "youtube_web");
        assert_eq!(v["youtube_evidence"]["attempt_messages"][0], "fixture");
        assert!(v["discord_ms"].is_null());
        assert_eq!(v["engine_running"], true);
        assert_eq!(v["engine_pid"], 42);
        assert!(v["error"].is_null());
        // And it round-trips.
        let back: StrategyScreenResult = serde_json::from_value(v).unwrap();
        assert_eq!(back.strategy_id, "yt4k");
        assert!(back.is_viable());
    }

    #[test]
    fn test_select_finalists_ranks_status_then_latency() {
        let input = vec![
            screen("slow-op", ProbeStatus::Operational, Some(300)),
            screen("blocked", ProbeStatus::Blocked, None),
            screen("fast-op", ProbeStatus::Operational, Some(90)),
            screen("degraded", ProbeStatus::Degraded, Some(50)),
            screen("checking", ProbeStatus::Checking, None),
            StrategyScreenResult {
                engine_running: false,
                ..screen("dead-engine", ProbeStatus::Operational, Some(10))
            },
            StrategyScreenResult {
                error: Some("boom".to_string()),
                ..screen("errored", ProbeStatus::Operational, Some(5))
            },
        ];
        let out = select_finalists(&input, 8);
        let ids: Vec<&str> = out.iter().map(|r| r.strategy_id.as_str()).collect();
        // Viable only; operational first by latency, then degraded.
        // Blocked/Checking, a dead engine and an errored screen are out,
        // even though two of them carry the lowest latencies.
        assert_eq!(ids, vec!["fast-op", "slow-op", "degraded"]);
    }

    #[test]
    fn test_select_finalists_caps_at_limit_and_keeps_best() {
        let input: Vec<StrategyScreenResult> = (0..10)
            .map(|i| {
                screen(
                    &format!("cand-{i}"),
                    ProbeStatus::Operational,
                    Some(100 + i * 10),
                )
            })
            .collect();
        let out = select_finalists(&input, 8);
        assert_eq!(out.len(), 8);
        assert_eq!(out[0].strategy_id, "cand-0");
        assert_eq!(out[7].strategy_id, "cand-7");
    }

    #[test]
    fn test_select_finalists_empty_when_nothing_viable() {
        let input = vec![
            screen("blocked", ProbeStatus::Blocked, None),
            screen("checking", ProbeStatus::Checking, None),
            StrategyScreenResult {
                engine_running: false,
                ..screen("dead", ProbeStatus::Operational, Some(10))
            },
        ];
        assert!(select_finalists(&input, 8).is_empty());
    }

    #[test]
    fn test_screen_viability_needs_engine_and_either_reachable_service() {
        assert!(screen("ok", ProbeStatus::Operational, Some(90)).is_viable());
        assert!(screen("ok", ProbeStatus::Degraded, Some(90)).is_viable());
        assert!(!screen("ok", ProbeStatus::Blocked, None).is_viable());
        assert!(!screen("ok", ProbeStatus::Checking, None).is_viable());
        assert!(!StrategyScreenResult {
            engine_running: false,
            ..screen("ok", ProbeStatus::Operational, Some(90))
        }
        .is_viable());
        assert!(!StrategyScreenResult {
            error: Some("x".to_string()),
            ..screen("ok", ProbeStatus::Operational, Some(90))
        }
        .is_viable());
    }

    #[test]
    fn independent_service_failures_do_not_discard_useful_strategies() {
        let discord = StrategyScreenResult {
            discord_status: ProbeStatus::Operational, discord_ms: Some(40),
            ..screen("discord-only", ProbeStatus::Blocked, Some(1))
        };
        let cdn_only = StrategyScreenResult {
            discord_cdn_status: ProbeStatus::Operational, discord_cdn_ms: Some(50),
            ..screen("cdn-only", ProbeStatus::Blocked, None)
        };
        let both = StrategyScreenResult {
            discord_status: ProbeStatus::Operational, discord_ms: Some(300),
            ..screen("both", ProbeStatus::Operational, Some(300))
        };
        let youtube = screen("youtube-only", ProbeStatus::Operational, Some(80));
        let input = vec![youtube, screen("no-connection", ProbeStatus::Blocked, None), discord, cdn_only, both];
        let result = select_finalists(&input, 8);
        assert_eq!(result.iter().map(|r| r.strategy_id.as_str()).collect::<Vec<_>>(),
            vec!["both", "discord-only", "cdn-only", "youtube-only"]);
        assert_eq!(result[1].latency(), 40, "unavailable service latency must not win the tie");
    }

    #[test]
    fn test_is_public_ip_ipv4_embedded_in_ipv6() {
        let check = |s: &str| is_public_ip(&s.parse::<std::net::IpAddr>().unwrap());
        // IPv4-mapped forms of private/loopback addresses are NOT
        // public, even though their v6 shape matches no v6 deny range.
        assert!(!check("::ffff:192.168.0.1"));
        assert!(!check("::ffff:127.0.0.1"));
        assert!(!check("::ffff:10.0.0.5"));
        // IPv4-compatible forms get the same IPv4 judgement.
        assert!(!check("::192.168.0.1"));
        assert!(!check("::127.0.0.1"));
        // Embedded public addresses stay public in both forms.
        assert!(check("::ffff:8.8.8.8"));
        assert!(check("::8.8.8.8"));
        // Plain v6 behaviour is unchanged.
        assert!(check("2606:4700:4700::1111"));
        assert!(!check("fe80::1"));
        assert!(!check("fd00::1"));
    }

    #[test]
    fn test_parse_host_port() {
        assert_eq!(parse_host_port("example.com"), ("example.com".to_string(), 443));
        assert_eq!(parse_host_port("example.com:8080"), ("example.com".to_string(), 8080));
        assert_eq!(parse_host_port("1.2.3.4:53"), ("1.2.3.4".to_string(), 53));
        assert_eq!(parse_host_port("[::1]"), ("[::1]".to_string(), 443));
        assert_eq!(parse_host_port("[::1]:5353"), ("[::1]".to_string(), 5353));
        // Bare IPv6 literal must not be split on colons
        assert_eq!(parse_host_port("::1"), ("::1".to_string(), 443));
        assert_eq!(parse_host_port("example.com:notaport"), ("example.com:notaport".to_string(), 443));
    }
}
