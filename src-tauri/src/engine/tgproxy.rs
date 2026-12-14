//! Native Telegram MTProto→WebSocket bridge, embedded in the supervisor.
//!
//! Instead of downloading and supervising an external TgWsProxy executable,
//! the bridge from `tg-ws-proxy-rs` (MIT) runs in-process as a Tokio task:
//!
//! ```text
//! Telegram Desktop → MTProto (127.0.0.1:port) → bridge task → WebSocket (TLS) → Telegram DC
//! ```
//!
//! The WebSocket transport is the actual circumvention: traffic looks like
//! ordinary HTTPS to `web.telegram.org` and passes DPI that blocks raw
//! MTProto or Telegram IP ranges. The local MTProto listener is just the
//! interface Telegram clients know how to speak.
//!
//! The frontend keeps talking to the same IPC surface (`get_tgproxy_status`,
//! `start_tgproxy`, `stop_tgproxy`, `set_tgproxy_config`,
//! `regenerate_tgproxy_secret`); the "download binary" step is gone because
//! there is nothing to download anymore.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use rand::rngs::OsRng;
use rand::RngCore;
use crate::engine::events::{EventSink, SinkSlot};

use crate::engine::supervisor::{Supervisor, SupervisorState};
use tg_ws_proxy_rs::check::BridgeProbeResult;

/// Loopback bind address — the default. The bridge never listens on more
/// than the user explicitly allows.
pub const TGWS_DEFAULT_HOST: &str = "127.0.0.1";
/// Bind address when LAN access is enabled (phones on the local network).
pub const TGWS_LAN_HOST: &str = "0.0.0.0";
/// Default MTProto listen port (Telegram clients default to 1443 for proxies).
pub const TGWS_DEFAULT_PORT: u16 = 1443;

/// Direct-WebSocket targets for Telegram DC 2 and DC 4.
///
/// The bridge's own built-in default (`DEFAULT_DC_IP_TARGETS` in the vendored
/// crate) is only applied when *neither* `--cf-domain` nor `--default-domains`
/// is set (`config.rs`: `if self.dc_ip.is_empty() && self.cf_domains.is_empty()
/// && !self.default_domains`). Our `auto` and `cfproxy` modes always pass
/// `--default-domains`, so that default never fires and the direct-WS tier is
/// skipped for every DC: the ladder starts at `not in --dc-ip config`, walks
/// the Cloudflare domains, and ends on raw TCP to `149.154.167.51`/`.91`.
///
/// On networks where the CF domain list is DNS-poisoned or its edges are
/// blocked, that leaves the bridge with no working egress at all - the user
/// sees a proxy that accepts the client handshake and then never loads
/// anything. Passing the targets explicitly restores the direct-WS tier
/// regardless of the CF flags.
pub const TGWS_DC_IP_TARGETS: &[(&str, &str)] =
    &[("2", "149.154.167.220"), ("4", "149.154.167.220")];

/// Cloudflare edge IPs for the CF-proxy tier, pinned via `--cf-ip`.
///
/// On poisoned-DNS networks the `kws{N}.<cf-domain>` names resolve to
/// addresses that accept TCP but never complete the TLS handshake, so the
/// CF tier fails for every domain in the list even though Cloudflare itself
/// is reachable. `--cf-ip` makes those tiers dial a known edge directly while
/// keeping the real SNI/Host, so Cloudflare still routes to the right zone.
///
/// These are Cloudflare anycast edges, not zone-specific: any of them serves
/// any zone. They are a static fallback by design (there is no probe here),
/// so if one is blocked in the future it can be swapped for another edge.
pub const TGWS_CF_EDGE_IPS: &[&str] = &["104.16.0.1", "104.17.0.1", "162.159.140.1"];

/// `tracing` target prefix of the vendored bridge crate.
///
/// Used to keep its DEBUG lines while every other crate is held at INFO:
/// the stale-secret detection reads the bridge's `handshake ok` and
/// `bad handshake` events, which the vendor emits at DEBUG.
const VENDOR_LOG_TARGET: &str = "tg_ws_proxy_rs";

/// Level filter for the bridge's `tracing` subscriber.
///
/// The subscriber used to have no filter at all, so every crate in the process
/// pushed its TRACE/DEBUG chatter into our log. The measured cost was
/// `hyper-util`'s connection-pool lifecycle - `Http::connect;` (a TRACE line),
/// `connecting to`, `waiting for connection to be ready`, `connection is
/// ready`, `http1 handshake complete`, `put; add idle connection`, `reuse idle
/// connection`, `take? ... expiration` - at 3507 `Http::connect` and 5507 pool
/// lines against 385 real bridge events. That alone rotated the 5 MB log out of
/// its own history.
///
/// So: default everything to INFO, then re-enable DEBUG for the vendored crate
/// only. Its `handshake ok:` and `bad handshake (wrong secret or reserved
/// prefix)` lines are emitted at DEBUG and the stale-secret detection in
/// `BridgeLogLayer::on_event` is built on exactly those two. Filtering by
/// target rather than by level keeps that detection working while dropping the
/// dependency noise. `Targets` also reports DEBUG as its max-level hint, so
/// TRACE callsites stay disabled in the hot path.
fn bridge_log_filter() -> tracing_subscriber::filter::Targets {
    use tracing_subscriber::filter::{LevelFilter, Targets};
    Targets::new()
        .with_default(LevelFilter::INFO)
        .with_target(VENDOR_LOG_TARGET, LevelFilter::DEBUG)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaRoute {
    #[default]
    Inherit,
    Direct,
    Worker,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TelegramRoutes {
    pub workers: Vec<String>,
    pub media: MediaRoute,
}

impl TelegramRoutes {
    fn normalized(&self) -> Result<Self, TgProxyError> {
        let mut workers = Vec::<String>::new();
        for input in &self.workers {
            let raw = input.trim().to_ascii_lowercase();
            let host = raw.strip_prefix("https://").unwrap_or(&raw).trim_end_matches('/');
            if host.len() > 253 || !host.contains('.')
                || !host.rsplit('.').next().unwrap_or_default().bytes().any(|b| b.is_ascii_alphabetic())
                || host.split('.').any(|label| label.is_empty() || label.len() > 63
                    || label.starts_with('-') || label.ends_with('-')
                    || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            {
                return Err(TgProxyError::BadWorkers);
            }
            if !workers.iter().any(|w| w == host) {
                if workers.len() == 8 { return Err(TgProxyError::BadWorkers); }
                workers.push(host.to_owned());
            }
        }
        if self.media == MediaRoute::Worker && workers.is_empty() {
            return Err(TgProxyError::BadWorkers);
        }
        Ok(Self { workers, media: self.media })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TgProxyStatus {
    pub state: SupervisorState,
    pub host: String,
    pub port: u16,
    /// 32-hex-char MTProto secret; empty when not generated yet.
    pub secret: String,
    /// The secret exactly as it appears in the `tg://proxy` link: the
    /// library prefixes the raw key with `dd` (MTProto mode marker),
    /// so the UI must show this value, not `secret`, or the user sees
    /// one secret in the app and a different-looking one in Telegram.
    /// Empty when no secret yet. Serde default keeps older svc replies
    /// decodable (the UI falls back to `secret` then).
    #[serde(default)]
    pub link_secret: String,
    /// Ready-to-use `tg://proxy?...` deep link (empty when no secret yet).
    pub tg_link: String,
    pub uptime_secs: u64,
    pub last_error: Option<String>,
    /// Active health-check failure while the bridge process is still running.
    #[serde(default)]
    pub degraded_reason: Option<String>,
    /// Connection mode: "auto", "cfproxy" or "direct".
    pub mode: String,
    /// None indicates an older service without route editing support.
    #[serde(default)]
    pub routes: Option<TelegramRoutes>,
    /// Whether LAN access is enabled (bridge bound to 0.0.0.0).
    pub lan_enabled: bool,
    /// This machine's LAN IPv4 address (for the phone QR code); None when
    /// LAN mode is off or the address could not be determined.
    pub lan_ip: Option<String>,
    /// Stale-secret pattern live right now: at least
    /// [`STALE_BAD_HANDSHAKE_THRESHOLD`] bad handshakes inside
    /// [`STALE_BAD_HANDSHAKE_WINDOW`]. Most likely a Telegram client still
    /// configured with an old tg:// link. Cleared by a good handshake or a
    /// bridge restart. Serde defaults keep older svc replies decodable.
    #[serde(default)]
    pub stale_secret_detected: bool,
    /// The bridge start() found a stored-but-unusable secret and generated
    /// a fresh one, so old tg:// links stopped working. This is NOT set on
    /// a first run (no secret was ever stored). Cleared by a good handshake
    /// or an explicit secret change.
    #[serde(default)]
    pub secret_rotated: bool,
    /// Telegram transports unreachable right now: at least
    /// [`CF_TIMEOUT_THRESHOLD`] CF transport timeouts inside
    /// [`CF_TIMEOUT_WINDOW`] with no successful session since. The bridge
    /// itself is listening; the network path to Telegram is not answering.
    #[serde(default)]
    pub telegram_unreachable: bool,
    /// Monotonic unreachable-episode generation for this process.
    #[serde(default)]
    pub unreachable_trip_count: u64,
    /// Bad handshakes inside the current window (diagnostics, not a secret).
    #[serde(default)]
    pub bad_handshake_count: usize,
    /// Monotonic rotation generation for this process (see BridgeHealth).
    #[serde(default)]
    pub rotation_count: u64,
    /// Monotonic stale-episode generation for this process (see BridgeHealth).
    #[serde(default)]
    pub stale_trip_count: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum TgProxyError {
    #[error("bridge error: {0}")]
    Bridge(String),
    #[error("bridge is already running")]
    AlreadyRunning,
    #[error("port must be 1..=65535, got {0}")]
    BadPort(u16),
    #[error("secret must be exactly 32 hex chars (0-9, a-f)")]
    BadSecret,
    #[error("unknown connection mode: {0} (expected auto, cfproxy or direct)")]
    BadMode(String),
    #[error("invalid Worker domains (up to 8 hostnames, no paths or ports)")]
    BadWorkers,
    #[error("stop the bridge before changing its config")]
    ConfigLocked,
    #[error("settings: {0}")]
    Settings(String),
}

/// Valid connection modes for the bridge. Unknown values fall back to
/// "auto" — a corrupt settings file must never break the bridge.
pub fn normalize_mode(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "cfproxy" => "cfproxy",
        "direct" => "direct",
        _ => "auto",
    }
}

/// Strict validation for user input (the mode picker).
fn validate_mode(raw: &str) -> Result<&'static str, TgProxyError> {
    match raw.trim().to_lowercase().as_str() {
        "auto" => Ok("auto"),
        "cfproxy" => Ok("cfproxy"),
        "direct" => Ok("direct"),
        other => Err(TgProxyError::BadMode(other.to_string())),
    }
}

/// Stale-secret detection: how many bad handshakes inside what window
/// count as a pattern, not an accident.
///
/// Why 5 in 60 s: a single typo or a casual port probe produces one or two
/// attempts and must never raise a banner. A real Telegram client with an
/// old secret retries persistently (the 27.10 case produced dozens within
/// seconds), so 5 trips within seconds while staying far above probe
/// noise. The window slides: bursts older than 60 s stop counting.
///
/// Known limit, by design: a client that tries fewer than 5 times in
/// 60 s never trips the banner. That is the price of not crying wolf
/// on probes and typos. The residual gap is narrow: such a slow client
/// is invisible to the app (the connection check uses the current
/// secret, so it passes, and per-attempt bad lines are suppressed at
/// any rate), and only the user's Telegram client itself shows the
/// failure. Lowering the threshold would trade false banners for
/// slow-client coverage, which is worse than the gap.
const STALE_BAD_HANDSHAKE_THRESHOLD: usize = 5;
const STALE_BAD_HANDSHAKE_WINDOW: Duration = Duration::from_secs(60);

/// Transport-unreachable detection: CF timeouts inside the window that
/// count as "Telegram transports are not answering", plus how often the
/// summary line may repeat while the state lasts. Individual timeout
/// lines are suppressed: a dead-transport storm produced 230 of them in
/// one log tail, drowning everything else and churning sockets/log I/O.
const CF_TIMEOUT_THRESHOLD: usize = 20;
const CF_TIMEOUT_WINDOW: Duration = Duration::from_secs(60);

/// In-memory stale-secret state for one bridge process.
///
/// Lives on the manager, not in settings: it describes the current run
/// (recent handshakes, whether this start rotated the secret). It never
/// touches the secret or the bridge config — detection only observes and
/// reports. A good handshake proves a client with the current secret
/// connected, so it clears both warnings; a bridge restart re-arms the
/// counter from zero.
struct BridgeHealth {
    /// The single in-flight check shared by the timer and the test button.
    probe_peer: Mutex<Option<SocketAddr>>,
    /// Timestamps of bad handshakes inside the current window.
    bad_times: Mutex<VecDeque<Instant>>,
    /// Threshold reached in the current window.
    stale: RwLock<bool>,
    /// This process's start() replaced a stored-but-unusable secret.
    rotated: RwLock<bool>,
    /// Monotonic rotation generation for this process. Never reset by
    /// reset_run() or a good handshake: the frontend re-arms a dismissed
    /// rotation banner when this changes, even if `rotated` never left
    /// true (dismiss → second DPAPI loss → second rotation).
    rotation_count: RwLock<u64>,
    /// Monotonic stale-episode generation for this process. Incremented
    /// exactly when a fresh stale pattern trips (false -> true), never
    /// reset by reset_run() or a good handshake: the frontend re-arms a
    /// dismissed stale banner when this changes, even if the poll missed
    /// the false gap between two episodes (good handshake + retrip
    /// inside one 5 s poll would otherwise look like true -> true).
    stale_trip_count: RwLock<u64>,
    /// Timestamps of CF transport timeouts inside the current window.
    cf_timeout_times: Mutex<VecDeque<Instant>>,
    /// Transport-unreachable state live right now.
    unreachable: RwLock<bool>,
    /// Monotonic unreachable-episode generation (same re-arm role as
    /// `stale_trip_count`).
    unreachable_trip_count: RwLock<u64>,
    /// Last summary line emission while unreachable.
    last_unreachable_summary: RwLock<Option<Instant>>,
}

struct ProbePeer<'a> {
    health: &'a BridgeHealth,
    peer: SocketAddr,
}

impl Drop for ProbePeer<'_> {
    fn drop(&mut self) {
        let mut current = self.health.probe_peer.lock();
        if *current == Some(self.peer) {
            *current = None;
        }
    }
}

impl BridgeHealth {
    fn new() -> Self {
        Self {
            probe_peer: Mutex::new(None),
            bad_times: Mutex::new(VecDeque::new()),
            stale: RwLock::new(false),
            rotated: RwLock::new(false),
            rotation_count: RwLock::new(0),
            stale_trip_count: RwLock::new(0),
            cf_timeout_times: Mutex::new(VecDeque::new()),
            unreachable: RwLock::new(false),
            unreachable_trip_count: RwLock::new(0),
            last_unreachable_summary: RwLock::new(None),
        }
    }

    fn register_probe(&self, peer: SocketAddr) -> ProbePeer<'_> {
        *self.probe_peer.lock() = Some(peer);
        ProbePeer { health: self, peer }
    }

    // Both inbound log messages start with the accepted peer in brackets.
    // A probe uses the current settings even if the real client still has
    // an old link. Only a client can confirm that the link is up to date.
    fn is_probe_handshake(&self, text: &str) -> bool {
        let Some(peer) = *self.probe_peer.lock() else { return false };
        text.strip_prefix('[')
            .and_then(|line| line.split_once("] "))
            .and_then(|(addr, _)| addr.parse::<SocketAddr>().ok()) == Some(peer)
    }

    /// Records one bad handshake. Returns (became_stale, count_in_window).
    fn record_bad_handshake(&self) -> (bool, usize) {
        let mut times = self.bad_times.lock();
        let now = Instant::now();
        times.retain(|t| now.duration_since(*t) <= STALE_BAD_HANDSHAKE_WINDOW);
        times.push_back(now);
        let count = times.len();
        let mut stale = self.stale.write();
        if count >= STALE_BAD_HANDSHAKE_THRESHOLD && !*stale {
            *stale = true;
            *self.stale_trip_count.write() += 1;
            return (true, count);
        }
        (false, count)
    }

    /// Records one CF transport timeout. Returns Some(count) when a
    /// summary line should be logged: on the transition into the
    /// unreachable state, then at most once per window while it lasts.
    fn record_cf_timeout(&self) -> Option<usize> {
        let now = Instant::now();
        let count = {
            let mut times = self.cf_timeout_times.lock();
            times.retain(|t| now.duration_since(*t) <= CF_TIMEOUT_WINDOW);
            times.push_back(now);
            times.len()
        };
        if count < CF_TIMEOUT_THRESHOLD {
            return None;
        }
        let mut unreachable = self.unreachable.write();
        if !*unreachable {
            *unreachable = true;
            *self.unreachable_trip_count.write() += 1;
            *self.last_unreachable_summary.write() = Some(now);
            return Some(count);
        }
        let mut last = self.last_unreachable_summary.write();
        if last.map(|t| now.duration_since(t) >= CF_TIMEOUT_WINDOW).unwrap_or(true) {
            *last = Some(now);
            return Some(count);
        }
        None
    }

    /// Clears the unreachable state on proof of reachability (good
    /// handshake or a successful probe). Returns true when it was live.
    fn clear_unreachable(&self) -> bool {
        self.cf_timeout_times.lock().clear();
        let was = *self.unreachable.read();
        if was {
            *self.unreachable.write() = false;
            *self.last_unreachable_summary.write() = None;
        }
        was
    }

    /// Only a real client can clear a stale link or rotation warning.
    fn record_good_handshake(&self, text: &str) -> bool {
        if self.is_probe_handshake(text) {
            return false;
        }
        // An inbound handshake proves the client uses the current
        // secret; it does NOT prove Telegram is reachable (the client
        // reconnects to the bridge even while every transport is dead),
        // so it must not clear the unreachable state.
        let mut times = self.bad_times.lock();
        times.clear();
        let was_stale = *self.stale.read();
        let was_rotated = *self.rotated.read();
        if was_stale || was_rotated {
            *self.stale.write() = false;
            *self.rotated.write() = false;
            true
        } else {
            false
        }
    }

    /// Fresh counting for a new bridge run. Rotation deliberately survives:
    /// a stop/start does not fix the user's stale client.
    fn reset_run(&self) {
        self.bad_times.lock().clear();
        *self.stale.write() = false;
        self.clear_unreachable();
    }

    fn snapshot(&self) -> (bool, bool, usize, u64, u64, bool, u64) {
        let mut times = self.bad_times.lock();
        let now = Instant::now();
        times.retain(|t| now.duration_since(*t) <= STALE_BAD_HANDSHAKE_WINDOW);
        (
            *self.stale.read(),
            *self.rotated.read(),
            times.len(),
            *self.rotation_count.read(),
            *self.stale_trip_count.read(),
            *self.unreachable.read(),
            *self.unreachable_trip_count.read(),
        )
    }
}

/// `tracing` layer funneling the bridge library's diagnostics into the
/// supervisor log buffer.
///
/// m2: without a subscriber the library's WS errors and fallback-ladder
/// decisions are invisible (it logs via `tracing`). The library also prints
/// the MTProto secret in its startup banner, so every message is scrubbed
/// against the current secret by exact match before it reaches our logs
/// (which users can export as a diagnostic package).
///
/// Stale-secret detection hooks in here because the library reports
/// handshakes ONLY via tracing: there is no callback API, and forking the
/// vendored library for a counter would be worse than matching its two
/// stable debug strings. Per-event bad-handshake lines are the log flood
/// from the 27.10 case, so they are counted and suppressed; only state
/// transitions reach the log (one line each). Good-handshake lines are kept:
/// they are infrequent and are the evidence that the bridge itself is fine.
struct BridgeLogLayer {
    supervisor: std::sync::Weak<Supervisor>,
    redact: Arc<RwLock<String>>,
    health: Arc<BridgeHealth>,
}

struct MsgVisitor {
    message: String,
}

impl tracing::field::Visit for MsgVisitor {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        }
    }
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        }
    }
}

impl<S> tracing_subscriber::Layer<S> for BridgeLogLayer
where
    S: tracing::Subscriber,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let Some(supervisor) = self.supervisor.upgrade() else { return };
        let mut visitor = MsgVisitor {
            message: String::new(),
        };
        event.record(&mut visitor);
        if visitor.message.is_empty() {
            return;
        }
        // Stale-secret detection: the library's only handshake signals.
        // A bad handshake cannot be attributed to the user's client (any
        // TCP speaker on the loopback port trips it), which is exactly why
        // a single one is never enough — only the thresholded pattern
        // raises the UI banner, and only transitions are logged.
        // Match on the two reason markers, not the full vendor sentence:
        // the label prefix and the parenthetical punctuation are the
        // parts most likely to move on a vendor bump. The pair is
        // narrower than either marker alone, and a stray match still
        // needs 5 hits in 60 s to raise anything (and only a state
        // transition is logged), so the blast radius stays small. If
        // the vendor rewords the reasons themselves, detection silently
        // stops matching: re-check this predicate on every vendor bump.
        let text = visitor.message.as_str();
        // Transport-timeout storm suppression: individual CF timeout and
        // dial lines are counted, not logged. One summary line per
        // window carries the same information without flooding the log
        // (and the UI log view) when every transport is dead.
        if text.contains("CF WS trying") || text.contains("CF Worker trying") {
            return;
        }
        if text.contains("timed out on")
            && (text.contains("CF WS") || text.contains("CF Worker") || text.starts_with("WS DC"))
        {
            if let Some(count) = self.health.record_cf_timeout() {
                supervisor.log(
                    "warn",
                    &format!(
                        "[tg-bridge] Telegram-транспорты не отвечают: {count} таймаутов за минуту. Telegram сейчас недостижим, мост продолжит попытки."
                    ),
                );
            }
            return;
        }
        if text.contains("bad handshake")
            && (text.contains("wrong secret") || text.contains("reserved prefix"))
        {
            if self.health.is_probe_handshake(text) {
                return;
            }
            let (became_stale, count) = self.health.record_bad_handshake();
            if became_stale {
                supervisor.log(
                    "warn",
                    &format!(
                        "[tg-bridge] Похоже, Telegram стучится со старым секретом: {count} неудачных подключений за 60 секунд. Обновите ссылку в Telegram."
                    ),
                );
            }
            return;
        }
        let mut warning_cleared = false;
        let mut unreachable_cleared = false;
        if visitor.message.contains("handshake ok:") {
            warning_cleared = self.health.record_good_handshake(text);
        }
        // Only a connected upstream (or a successful probe) proves the
        // transports answer again.
        if text.contains("CF proxy connected")
            || text.contains("CF Worker connected")
            || text.contains("WS connected via")
        {
            unreachable_cleared = self.health.clear_unreachable();
        }
        let secret = self.redact.read();
        let msg = if secret.is_empty() {
            visitor.message
        } else {
            visitor.message.replace(secret.as_str(), "[redacted]")
        };
        let level = match *event.metadata().level() {
            tracing::Level::ERROR => "error",
            tracing::Level::WARN => "warn",
            _ => "info",
        };
        supervisor.log(level, &format!("[tg-bridge] {msg}"));
        if warning_cleared {
            supervisor.log(
                "info",
                "[tg-bridge] Подключение с актуальным секретом: предупреждение о старой ссылке снято",
            );
        }
        if unreachable_cleared {
            supervisor.log(
                "info",
                "[tg-bridge] Telegram снова отвечает: предупреждение о недостижимости снято",
            );
        }
    }
}

/// Manual and scheduled checks share only an in-flight measurement. Ending
/// a bridge run wakes the waiters and detaches that run's measurement.
#[derive(Default)]
struct BridgeChecks {
    pending: Mutex<std::sync::Weak<tokio::sync::OnceCell<BridgeProbeResult>>>,
    cancelled: tokio::sync::Notify,
}

struct BridgeCheck<'a> {
    result: Arc<tokio::sync::OnceCell<BridgeProbeResult>>,
    cancelled: tokio::sync::futures::Notified<'a>,
}

impl BridgeChecks {
    fn cancel(&self) {
        let mut pending = self.pending.lock();
        *pending = std::sync::Weak::new();
        self.cancelled.notify_waiters();
    }

    // Register synchronously while the caller still holds the running-state
    // read lock. notify_waiters also reaches an unpolled Notified future.
    fn begin(&self) -> BridgeCheck<'_> {
        let mut pending = self.pending.lock();
        let result = pending.upgrade().unwrap_or_else(|| {
            let cell = Arc::new(tokio::sync::OnceCell::new());
            *pending = Arc::downgrade(&cell);
            cell
        });
        BridgeCheck { result, cancelled: self.cancelled.notified() }
    }
}

impl BridgeCheck<'_> {
    async fn measure(
        self,
        probe: impl std::future::Future<Output = BridgeProbeResult>,
    ) -> Result<BridgeProbeResult, TgProxyError> {
        tokio::select! {
            biased;
            _ = self.cancelled => Err(TgProxyError::Bridge("проверка отменена".into())),
            result = self.result.get_or_init(|| probe) => Ok(result.clone()),
        }
    }
}

/// Manages the embedded MTProto→WebSocket bridge lifecycle.
///
/// The bridge itself runs as a Tokio task inside this process; `stop()`
/// signals it through a oneshot channel and awaits its completion, so no
/// orphaned state can survive us.
pub struct TgProxyManager {
    /// Serializes start()/stop() so they can never interleave.
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    state: Arc<RwLock<SupervisorState>>,
    start_time: Arc<RwLock<Option<Instant>>>,
    last_error: Arc<RwLock<Option<String>>>,
    degraded_reason: Arc<RwLock<Option<String>>>,
    /// Latest `tg://proxy?...` link reported by the bridge on bind.
    tg_link: Arc<RwLock<String>>,
    bridge_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    health_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    checks: BridgeChecks,
    shutdown_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    /// Current MTProto secret, mirrored for log redaction (see BridgeLogLayer).
    log_redact: Arc<RwLock<String>>,
    /// Stale-secret detection state (see BridgeHealth). Same lifetime
    /// reasoning as log_redact: the manager is a process singleton, so the
    /// Once-installed log layer keeps pointing at the right object.
    health: Arc<BridgeHealth>,
    sink: SinkSlot,
    supervisor: Arc<Supervisor>,
}

impl TgProxyManager {
    pub fn new(supervisor: Arc<Supervisor>) -> Self {
        Self {
            lifecycle: Arc::new(tokio::sync::Mutex::new(())),
            state: Arc::new(RwLock::new(SupervisorState::Stopped)),
            start_time: Arc::new(RwLock::new(None)),
            last_error: Arc::new(RwLock::new(None)),
            degraded_reason: Arc::new(RwLock::new(None)),
            tg_link: Arc::new(RwLock::new(String::new())),
            bridge_task: Arc::new(Mutex::new(None)),
            health_task: Arc::new(Mutex::new(None)),
            checks: BridgeChecks::default(),
            shutdown_tx: Arc::new(Mutex::new(None)),
            log_redact: Arc::new(RwLock::new(String::new())),
            health: Arc::new(BridgeHealth::new()),
            sink: SinkSlot::new(),
            supervisor,
        }
    }

    /// Installs the UI event sink.
    pub fn set_event_sink(&self, sink: Arc<dyn EventSink>) {
        self.sink.set(sink);
    }

    fn emit_state(&self, state: SupervisorState) {
        self.sink.emit_tgproxy_state(state);
    }

    fn is_valid_secret(s: &str) -> bool {
        s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit())
    }

    /// The secret as it appears in the `tg://proxy` link, mirroring the
    /// library's `link_secret_for` (config.rs): the raw 32-hex key with
    /// the `dd` MTProto mode marker in front, unless it already carries
    /// a `dd`/`ee` prefix. Our bridge configures no FakeTLS domain, so
    /// the `ee`+domain form cannot occur here; when the canonical link
    /// exists, `secret_from_link` is authoritative instead.
    fn link_secret_for(secret: &str) -> String {
        if secret.starts_with("dd") || secret.starts_with("ee") {
            secret.to_string()
        } else {
            format!("dd{secret}")
        }
    }

    /// Extracts the `secret=` value from a `tg://proxy?...` link.
    /// Returns None when the link has no secret parameter.
    fn secret_from_link(link: &str) -> Option<String> {
        let rest = link.split("secret=").nth(1)?;
        let value = rest.split('&').next().unwrap_or("");
        if value.is_empty() {
            None
        } else {
            Some(value.to_string())
        }
    }

    /// Scrubs the current bridge secret out of a vendor-supplied string
    /// before it reaches the log — the same redaction the tracing layer
    /// applies. Today's vendor error shapes never carry the secret, but
    /// a future vendor version echoing a payload in an error must not
    /// turn into a leak in an exportable log file.
    fn redact_secret(&self, text: &str) -> String {
        let secret = self.log_redact.read();
        if secret.is_empty() {
            text.to_string()
        } else {
            text.replace(secret.as_str(), "[redacted]")
        }
    }

    /// Picks the tg:// link to advertise. The live link the bridge reported
    /// on bind is authoritative only while the bridge is alive
    /// (Starting/Running). A bridge that died into Error leaves its last
    /// link behind; trusting it after the user changed the secret would
    /// advertise a secret nothing listens with — the card and the form
    /// then disagree, and "Open in Telegram" hands Telegram a dead secret.
    fn advertised_link(state: SupervisorState, live_link: &str, fallback: String) -> String {
        match state {
            SupervisorState::Starting | SupervisorState::Running if !live_link.is_empty() => {
                live_link.to_string()
            }
            _ => fallback,
        }
    }

    /// Accepts a secret the user pasted back from the UI: the displayed
    /// value carries the `dd` marker (34 chars), the stored key does
    /// not (32 chars). Strips the marker only on the 34-char form, so
    /// a raw 32-hex key that happens to start with `dd` is untouched.
    fn normalize_secret_input(secret: &str) -> String {
        let secret = secret.trim().to_lowercase();
        if secret.len() == 34 && secret.starts_with("dd") {
            secret[2..].to_string()
        } else {
            secret
        }
    }

    fn generate_secret() -> String {
        let mut buf = [0u8; 16];
        OsRng.fill_bytes(&mut buf);
        let mut out = String::with_capacity(32);
        for b in buf {
            out.push_str(&format!("{:02x}", b));
        }
        out
    }

    fn normalize_port(raw: u16) -> u16 {
        if raw == 0 {
            TGWS_DEFAULT_PORT
        } else {
            raw
        }
    }

    /// Finds a free TCP port, starting from the preferred one. If the
    /// preferred port is busy (another app, a stale bridge), walks up to 20
    /// ports ahead instead of failing. The chosen port is persisted so the
    /// UI and the tg:// link always show the real one.
    fn find_free_port(host: &str, preferred: u16) -> u16 {
        for p in preferred..preferred.saturating_add(20) {
            if p == 0 {
                continue;
            }
            if std::net::TcpListener::bind(format!("{host}:{p}")).is_ok() {
                return p;
            }
            if p == 65535 {
                break;
            }
        }
        preferred
    }

    /// Detects this machine's LAN IPv4 address via the standard UDP trick:
    /// "connect" a datagram socket (no packets are sent) and read the local
    /// address the OS would use. Returns None when offline.
    fn detect_lan_ip() -> Option<String> {
        let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        sock.connect("8.8.8.8:80").ok()?;
        let ip = sock.local_addr().ok()?.ip();
        match ip {
            std::net::IpAddr::V4(v4) if !v4.is_loopback() => Some(v4.to_string()),
            _ => None,
        }
    }

    fn bind_host(lan: bool) -> &'static str {
        if lan {
            TGWS_LAN_HOST
        } else {
            TGWS_DEFAULT_HOST
        }
    }

    /// The IP to advertise in the tg:// link (`--link-ip` for the bridge).
    /// The library auto-detects the LAN IP whenever the bind address is
    /// loopback or wildcard — but with LAN off the bridge listens on
    /// 127.0.0.1 only, so a LAN IP in the link is unreachable (connection
    /// refused) and Telegram never connects. Advertise loopback unless LAN
    /// mode is on, where the bridge binds 0.0.0.0 and phones on the LAN
    /// need the real LAN address; fall back to loopback when detection
    /// fails (the local client still works).
    fn link_ip_for(lan_enabled: bool, detected_lan_ip: Option<String>) -> String {
        if lan_enabled {
            detected_lan_ip.unwrap_or_else(|| TGWS_DEFAULT_HOST.to_string())
        } else {
            TGWS_DEFAULT_HOST.to_string()
        }
    }

    /// Keep upstream pool settings and tune connect timeouts in fallback modes.
    ///
    /// The mode pins the upstream tier order: "auto" leaves the library's
    /// default ladder alone (CF-proxy → TCP fallback; the direct WS tier is
    /// skipped when no --dc-ip targets are configured); "cfproxy" tries
    /// Cloudflare first; "direct" skips Cloudflare entirely. A pinned list
    /// never falls through to unlisted tiers — that is the point of pinning.
    fn bridge_config(
        host: &str,
        port: u16,
        secret: &str,
        mode: &str,
        link_ip: &str,
        routes: &TelegramRoutes,
    ) -> Result<tg_ws_proxy_rs::config::Config, TgProxyError> {
        // M1 hardening: the library declares `env = "TG_..."` on ~40 options.
        // try_parse_from would silently inherit them from our process
        // environment (TG_SKIP_TLS_VERIFY, TG_CHECK, TG_CF_DOMAIN, ...),
        // changing bridge behavior behind the user's back. Nothing else in
        // this app consumes TG_*, so drop them before parsing.
        let tg_keys: Vec<String> = std::env::vars()
            .map(|(k, _)| k)
            .filter(|k| k.starts_with("TG_"))
            .collect();
        for k in tg_keys {
            std::env::remove_var(k);
        }
        use clap::Parser;
        let mut args = vec![
            "zapret2-tgbridge".to_string(),
            "--port".to_string(),
            port.to_string(),
            "--host".to_string(),
            host.to_string(),
            "--secret".to_string(),
            secret.to_string(),
            // Pin the advertised link IP: without --link-ip the library
            // auto-detects the LAN IP even when bound to loopback, and the
            // tg:// link then points at an address nothing listens on.
            "--link-ip".to_string(),
            link_ip.to_string(),
        ];
        // Without a dedicated media preference the library inherits the main route.
        //
        // --default-domains enables the cfproxy tier via the community CF
        // domain list. Without it the cfproxy tier is silently skipped in
        // auto mode (leaving only DPI-blocked direct TCP), and in cfproxy
        // mode the bridge refuses to start at all (pinned to an unconfigured
        // tier). "direct" intentionally skips Cloudflare entirely.
        //
        // --dc-ip is passed unconditionally: `--default-domains` suppresses
        // the crate's own built-in DC targets (see TGWS_DC_IP_TARGETS), and
        // without them the direct-WebSocket tier is skipped for every DC.
        for (dc, ip) in TGWS_DC_IP_TARGETS {
            args.push("--dc-ip".to_string());
            args.push(format!("{dc}:{ip}"));
        }
        let mode = normalize_mode(mode);
        let routes = if mode == "direct" { TelegramRoutes::default() } else { routes.normalized()? };
        if !routes.workers.is_empty() {
            args.extend(["--cf-worker-domain".into(), routes.workers.join(",")]);
        }
        match routes.media {
            MediaRoute::Inherit => {}
            MediaRoute::Direct => args.extend(["--pinned-media-upstream".into(), "ws,tcp".into()]),
            MediaRoute::Worker => args.extend(["--pinned-media-upstream".into(), "cfworker,ws,tcp".into()]),
        }
        match mode {
            "cfproxy" => {
                args.push("--default-domains".to_string());
                args.push("--pinned-upstream".to_string());
                let order = if routes.workers.is_empty() { "cfproxy,ws,tcp" } else { "cfworker,cfproxy,ws,tcp" };
                args.push(order.to_string());
            }
            "direct" => {
                args.push("--pinned-upstream".to_string());
                args.push("ws,tcp".to_string());
            }
            _ => {
                args.push("--default-domains".to_string());
            }
        }
        // Pin Cloudflare edges only for the modes that actually use the CF
        // tier: "direct" skips it, so the flag would be dead weight there.
        if mode != "direct" {
            args.push("--cf-ip".to_string());
            args.push(TGWS_CF_EDGE_IPS.join(","));
            // Leave time for a fallback inside the 15s bridge health check.
            // Keep direct-only connections on the upstream timeout budget.
            args.extend(["--ws-connect-timeout", "4", "--cf-connect-timeout", "5"]
                .into_iter().map(String::from));
        }
        tg_ws_proxy_rs::config::Config::try_parse_from(args)
            // `try_parse_from` only parses; every value that can be defaulted
            // after parsing lives in `with_defaults` (DC targets, secret
            // normalization, Worker-domain normalization, `--cf-priority`
            // expansion). The binary and `try_from_cli_line` both apply it —
            // skipping it here left the bridge with no DC targets at all.
            .map(|config| config.with_defaults())
            .map_err(|e| TgProxyError::Bridge(format!("invalid bridge config: {e}")))
    }

    pub fn get_status(&self) -> TgProxyStatus {
        let settings = crate::platform::settings::settings_snapshot();
        let port = Self::normalize_port(settings.tgproxy_port);
        let secret = settings.tgproxy_secret.clone();
        let uptime_secs = self
            .start_time
            .read()
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        let lan_enabled = settings.tgproxy_lan;
        // The fallback link must advertise a connectable address, not the
        // bind host: with LAN on, bind_host is 0.0.0.0, which no client can
        // dial. Same rule as the bridge's --link-ip (see link_ip_for).
        let lan_ip = if lan_enabled { Self::detect_lan_ip() } else { None };
        let link_host = Self::link_ip_for(lan_enabled, lan_ip.clone());
        // The secret as Telegram sees it: the library prefixes the raw
        // key with `dd` in the canonical link, so the fallback link
        // must carry the same value or the two links disagree.
        let derived_link_secret = if Self::is_valid_secret(&secret) {
            Self::link_secret_for(&secret)
        } else {
            String::new()
        };
        // The library generates the canonical tg:// link on bind; fall back
        // to a locally built one when the bridge has not bound yet — or
        // when it is not alive at all (see advertised_link).
        let fallback_link = if Self::is_valid_secret(&secret) {
            format!(
                "tg://proxy?server={}&port={}&secret={}",
                link_host, port, derived_link_secret
            )
        } else {
            String::new()
        };
        let tg_link = Self::advertised_link(
            *self.state.read(),
            &self.tg_link.read(),
            fallback_link,
        );
        // The canonical link is authoritative for the displayed secret
        // (it also covers the `ee`+domain form, should one ever appear);
        // the derived value is the fallback when no link exists yet.
        let link_secret = Self::secret_from_link(&tg_link).unwrap_or(derived_link_secret);
        let host = Self::bind_host(lan_enabled);
        let (
            stale_secret_detected,
            secret_rotated,
            bad_handshake_count,
            rotation_count,
            stale_trip_count,
            telegram_unreachable,
            unreachable_trip_count,
        ) = self.health.snapshot();
        TgProxyStatus {
            state: *self.state.read(),
            host: host.to_string(),
            port,
            secret,
            link_secret,
            tg_link,
            uptime_secs,
            last_error: self.last_error.read().clone(),
            degraded_reason: self.degraded_reason.read().clone(),
            mode: normalize_mode(&settings.tgproxy_mode).to_string(),
            routes: Some(settings.tgproxy_routes.clone()),
            lan_enabled,
            lan_ip,
            stale_secret_detected,
            secret_rotated,
            telegram_unreachable,
            unreachable_trip_count,
            bad_handshake_count,
            rotation_count,
            stale_trip_count,
        }
    }

    /// Starts the embedded bridge. Generates and persists a secret on first
    /// run so the user never has to think about it.
    pub async fn start(self: Arc<Self>) -> Result<(), TgProxyError> {
        let _lifecycle_guard = self.lifecycle.lock().await;
        {
            let state = self.state.read();
            if *state == SupervisorState::Running || *state == SupervisorState::Starting {
                return Err(TgProxyError::AlreadyRunning);
            }
        }
        let previous_check = self.health_task.lock().take();
        if let Some(old_task) = previous_check {
            old_task.abort();
            let _ = old_task.await;
        }
        *self.degraded_reason.write() = None;

        // Ensure a valid secret exists (persisted via settings; DPAPI at rest
        // is handled transparently by the settings layer).
        let settings = crate::platform::settings::settings_snapshot();
        let mut secret = settings.tgproxy_secret.clone();
        // A fresh counting run: handshakes from a previous run must not
        // combine with the new one. Rotation deliberately survives restarts.
        self.health.reset_run();
        if !Self::is_valid_secret(&secret) {
            // Rotation vs first run: a stored-but-unusable value means old
            // tg:// links just died (e.g. DPAPI unprotect failed after a
            // profile move); an absent value means the user never had one
            // and must not be scared with a rotation warning.
            let had_stored_secret =
                crate::platform::settings::stored_tgproxy_secret_present();
            secret = Self::generate_secret();
            let secret_clone = secret.clone();
            crate::platform::settings::update_settings(|s| {
                s.tgproxy_secret = secret_clone;
            })
            .map_err(|e| TgProxyError::Settings(e.to_string()))?;
            if had_stored_secret {
                *self.health.rotated.write() = true;
                // Monotonic generation: a second rotation must re-arm a
                // dismissed banner even though `rotated` never left true.
                *self.health.rotation_count.write() += 1;
                self.supervisor.log(
                    "warn",
                    "[tg-bridge] Секрет моста был утерян (например, после переноса профиля на другого пользователя или машину) и создан заново. Старые ссылки в Telegram больше не работают.",
                );
            } else {
                self.supervisor.log("info", "[tg-bridge] Сгенерирован новый MTProto-secret");
            }
        }
        let host = Self::bind_host(settings.tgproxy_lan);
        let mut port = Self::normalize_port(settings.tgproxy_port);
        // If the preferred port is busy, pick a free one nearby instead of
        // failing. Persist it so the UI and tg:// link show the real port.
        let free = Self::find_free_port(host, port);
        if free != port {
            self.supervisor.log(
                "info",
                &format!("[tg-bridge] Порт {port} занят, мост использует {free}"),
            );
            port = free;
            crate::platform::settings::update_settings(|s| {
                s.tgproxy_port = port;
            })
            .map_err(|e| TgProxyError::Settings(e.to_string()))?;
        }

        // m2: route the bridge's tracing diagnostics into our log buffer.
        // Installed once per process; the layer holds an Arc to `log_redact`
        // so secret rotations are picked up without reinstalling.
        *self.log_redact.write() = secret.clone();
        Self::install_bridge_logging(
            self.supervisor.clone(),
            self.log_redact.clone(),
            self.health.clone(),
        );

        // M2: a config error must never leave us stuck in `Starting` with no
        // task running — build it before touching the state machine.
        let link_ip = Self::link_ip_for(settings.tgproxy_lan, if settings.tgproxy_lan {
            Self::detect_lan_ip()
        } else { None });
        let config = Self::bridge_config(host, port, &secret, &settings.tgproxy_mode, &link_ip, &settings.tgproxy_routes)?;

        // Clear the old link BEFORE flipping the state: between the two
        // writes get_status could otherwise read Starting + the previous
        // run's link and advertise a dead secret for one poll.
        *self.tg_link.write() = String::new();
        *self.state.write() = SupervisorState::Starting;
        *self.last_error.write() = None;
        self.emit_state(SupervisorState::Starting);
        self.supervisor.log(
            "info",
            &format!("[tg-bridge] Запуск встроенного моста на {host}:{port}…"),
        );

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        *self.shutdown_tx.lock() = Some(shutdown_tx);
        *self.start_time.write() = Some(Instant::now());

        let this = self.clone();
        let handle = tokio::spawn(async move {
            let tg_link = this.tg_link.clone();
            let state = this.state.clone();
            let last_error = this.last_error.clone();
            let supervisor = this.supervisor.clone();

            // on_listen is FnOnce: hand it its own Arc clones so the originals
            // stay usable in the match below after run_with_listen returns.
            let cb_tg_link = tg_link.clone();
            let cb_state = state.clone();
            let cb_supervisor = supervisor.clone();
            let cb_this = this.clone();

            let result = tg_ws_proxy_rs::server::run_with_listen(
                config,
                async move {
                    let _ = shutdown_rx.await;
                },
                move |info| {
                    *cb_tg_link.write() = info.tg_link.clone();
                    // m5: stop() may have fired while we were still binding —
                    // don't flash `Running` on the way to `Stopped`.
                    let mut st = cb_state.write();
                    if *st == SupervisorState::Starting {
                        *st = SupervisorState::Running;
                        drop(st);
                        cb_this.emit_state(SupervisorState::Running);
                    }
                    cb_supervisor.log(
                        "info",
                        &format!(
                            "[tg-bridge] Мост слушает {} — введите параметры в Telegram-клиенте",
                            info.addr
                        ),
                    );
                },
            )
            .await;

            // The task ended. A deliberate stop() owns the state transition
            // (it set Stopping before awaiting us); anything else is either
            // an unexpected death or a bind failure — surface it honestly.
            //
            // No task means no bridge listens with the last reported link
            // any more: drop it, or get_status would keep advertising a
            // dead secret after the user changes it. A stop() in flight
            // clears it again; the write is idempotent.
            *tg_link.write() = String::new();
            let ended = match result {
                Ok(()) => SupervisorState::Stopped,
                Err(e) => {
                    let msg = this.redact_secret(&format!("{e}"));
                    supervisor.log("error", &format!("[tg-bridge] Мост завершён с ошибкой: {msg}"));
                    *last_error.write() = Some(msg);
                    SupervisorState::Error
                }
            };
            let mut st = state.write();
            if matches!(*st, SupervisorState::Starting | SupervisorState::Running) {
                *st = ended;
                this.checks.cancel();
                *this.start_time.write() = None;
                *this.degraded_reason.write() = None;
                drop(st);
                this.emit_state(ended);
            }
        });

        *self.bridge_task.lock() = Some(handle);

        let health_manager = self.clone();
        let health_task = tokio::spawn(async move {
            let mut interval = 8;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
                if *health_manager.state.read() == SupervisorState::Starting {
                    continue;
                }
                if *health_manager.state.read() != SupervisorState::Running {
                    break;
                }
                interval = if health_manager.test_connection_impl(false).await.is_ok() { 60 } else { 20 };
            }
        });
        *self.health_task.lock() = Some(health_task);

        // Persist the "enabled" intent so it survives app restarts.
        let _ = crate::platform::settings::update_settings(|s| s.tgproxy_enabled = true);
        Ok(())
    }

    /// Stops the bridge: signals shutdown, awaits the task, then marks stopped.
    /// Never holds a lock across `.await` — the future must stay `Send` for
    /// Tauri commands.
    pub async fn stop(&self) -> Result<(), TgProxyError> {
        self.stop_impl(true).await
    }

    /// Stops the bridge WITHOUT clearing the persisted enabled-intent.
    /// Used when the bridge migrates into the svc: the intent stays on, the
    /// svc copy autostarts from the same flag, and the user's toggle is not
    /// silently flipped by an internal handover.
    pub async fn stop_transient(&self) -> Result<(), TgProxyError> {
        self.stop_impl(false).await
    }

    async fn stop_impl(&self, persist_intent: bool) -> Result<(), TgProxyError> {
        let _lifecycle_guard = self.lifecycle.lock().await;
        {
            let state = self.state.read();
            if *state == SupervisorState::Stopped {
                return Ok(());
            }
        }
        *self.state.write() = SupervisorState::Stopping;
        self.checks.cancel();
        self.emit_state(SupervisorState::Stopping);
        self.supervisor.log("info", "[tg-bridge] Остановка моста…");
        let previous_check = self.health_task.lock().take();
        if let Some(task) = previous_check {
            task.abort();
            let _ = task.await;
        }
        *self.degraded_reason.write() = None;

        // Signal shutdown first, then take the task handle — each guarded by
        // its own short critical section, never across an await point.
        let tx = self.shutdown_tx.lock().take();
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
        let task = self.bridge_task.lock().take();
        if let Some(mut task) = task {
            // A wedged bridge task must not hang stop() (and with it the svc
            // shutdown and update install): give it a bounded grace period,
            // then abort.
            if tokio::time::timeout(std::time::Duration::from_secs(5), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }

        *self.start_time.write() = None;
        *self.tg_link.write() = String::new();
        *self.state.write() = SupervisorState::Stopped;
        self.emit_state(SupervisorState::Stopped);
        // A stopped bridge cannot produce handshakes; the next start
        // re-arms from zero. Rotation survives: stopping does not fix
        // the user's stale client.
        self.health.reset_run();

        if persist_intent {
            let _ = crate::platform::settings::update_settings(|s| s.tgproxy_enabled = false);
        }
        self.supervisor.log("info", "[tg-bridge] Мост остановлен");
        Ok(())
    }

    /// Installs the global tracing subscriber exactly once. Our app does
    /// not use `tracing` itself, so this only affects the bridge library's
    /// diagnostics — nothing else starts logging unexpectedly.
    fn install_bridge_logging(
        supervisor: Arc<Supervisor>,
        redact: Arc<RwLock<String>>,
        health: Arc<BridgeHealth>,
    ) {
        use tracing_subscriber::layer::SubscriberExt;
        static INSTALLED: std::sync::Once = std::sync::Once::new();
        INSTALLED.call_once(|| {
            let layer = BridgeLogLayer {
                supervisor: Arc::downgrade(&supervisor),
                redact,
                health,
            };
            // The filter goes outermost so it also acts as the global
            // max-level hint: TRACE callsites are registered as `never`
            // instead of being evaluated on every poll.
            let subscriber = tracing_subscriber::registry()
                .with(layer)
                .with(bridge_log_filter());
            if tracing::subscriber::set_global_default(subscriber).is_err() {
                // Another subscriber already owns the global default: the
                // library's diagnostics (handshakes, ladder decisions)
                // would be silently invisible, so say so in our own log.
                supervisor.log(
                    "warn",
                    "[tg-bridge] Не удалось подключить логирование библиотеки: глобальный подписчик tracing уже установлен, события моста не будут видны.",
                );
            }
        });
    }

    fn lock_config(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, TgProxyError> {
        let guard = self.lifecycle.try_lock().map_err(|_| TgProxyError::ConfigLocked)?;
        match *self.state.read() {
            SupervisorState::Stopped | SupervisorState::Error => Ok(guard),
            _ => Err(TgProxyError::ConfigLocked),
        }
    }

    /// Updates port/secret. Refused while running — the bridge reads config
    /// only at startup, so a silent no-op would be worse than an explicit error.
    pub fn set_config(&self, port: u16, secret: String) -> Result<(), TgProxyError> {
        let _guard = self.lock_config()?;
        if port == 0 {
            return Err(TgProxyError::BadPort(port));
        }
        let secret = Self::normalize_secret_input(&secret);
        if !Self::is_valid_secret(&secret) {
            return Err(TgProxyError::BadSecret);
        }
        crate::platform::settings::update_settings(|settings| {
            settings.tgproxy_port = port;
            settings.tgproxy_secret = secret.clone();
        })
        .map_err(|e| TgProxyError::Settings(e.to_string()))?;
        *self.log_redact.write() = secret;
        // A deliberate secret change supersedes any rotation warning: the
        // user set this secret themselves, nothing was silently lost.
        *self.health.rotated.write() = false;
        Ok(())
    }

    /// Updates the connection mode ("auto", "cfproxy", "direct").
    /// Refused while running — the bridge reads the mode only at startup.
    pub fn set_mode(&self, mode: String) -> Result<(), TgProxyError> {
        let _guard = self.lock_config()?;
        let mode = validate_mode(&mode)?.to_string();
        crate::platform::settings::update_settings(|settings| {
            settings.tgproxy_mode = mode.clone();
        })
        .map_err(|e| TgProxyError::Settings(e.to_string()))?;
        Ok(())
    }

    pub fn set_routes(&self, routes: TelegramRoutes) -> Result<(), TgProxyError> {
        let _guard = self.lock_config()?;
        let routes = routes.normalized()?;
        crate::platform::settings::update_settings(|s| s.tgproxy_routes = routes)
            .map_err(TgProxyError::Settings)
    }

    /// Toggles LAN access (bind to 0.0.0.0 so phones on the local network
    /// can use the bridge). Refused while running.
    pub fn set_lan(&self, enabled: bool) -> Result<(), TgProxyError> {
        let _guard = self.lock_config()?;
        crate::platform::settings::update_settings(|settings| {
            settings.tgproxy_lan = enabled;
        })
        .map_err(|e| TgProxyError::Settings(e.to_string()))?;
        Ok(())
    }

    /// Honest end-to-end test of the running bridge: TCP connect to the
    /// listener → obfuscated MTProto handshake → real `req_pq_multi` → the
    /// reply must decrypt to Telegram's `resPQ`. Only the DC's answer proves
    /// the full chain (listener, chosen upstream tier, DC) works.
    ///
    /// Returns the DC round-trip time, or a human-readable failure naming
    /// the broken step.
    pub async fn test_connection(&self) -> Result<std::time::Duration, TgProxyError> {
        self.test_connection_impl(true).await
    }

    async fn test_connection_impl(
        &self,
        log_result: bool,
    ) -> Result<std::time::Duration, TgProxyError> {
        let (started, check) = {
            let state = self.state.read();
            if *state != SupervisorState::Running {
                return Err(TgProxyError::Bridge(
                    "мост не запущен — сначала включите его".to_string(),
                ));
            }
            (*self.start_time.read(), self.checks.begin())
        };
        let settings = crate::platform::settings::settings_snapshot();
        let port = Self::normalize_port(settings.tgproxy_port);
        let secret = settings.tgproxy_secret.clone();
        if !Self::is_valid_secret(&secret) {
            return Err(TgProxyError::BadSecret);
        }
        let mut raw = [0u8; 16];
        for (i, chunk) in secret.as_bytes().chunks(2).enumerate() {
            raw[i] =
                u8::from_str_radix(std::str::from_utf8(chunk).unwrap_or("00"), 16).unwrap_or(0);
        }
        let addr: std::net::SocketAddr = format!("{TGWS_DEFAULT_HOST}:{port}")
            .parse()
            .map_err(|e| TgProxyError::Bridge(format!("bad listener address: {e}")))?;
        // DC 2: a representative data centre, same as the library's own
        // --check-listener probe. dc_idx 0 is not a documented "pick for me".
        let result = check.measure(tg_ws_proxy_rs::check::probe_bridge_listener_observed(
            addr,
            &raw,
            2,
            std::time::Duration::from_secs(15),
            |peer| self.health.register_probe(peer),
        )).await?;
        // A stop may have won the race with the last byte of the reply.
        let state = self.state.read();
        if *state != SupervisorState::Running || *self.start_time.read() != started {
            return Err(TgProxyError::Bridge("мост перезапущен или остановлен".into()));
        }
        match result {
            BridgeProbeResult::Ok(rtt) => {
                self.health.clear_unreachable();
                let recovered = self.degraded_reason.write().take().is_some();
                if log_result {
                    self.supervisor.log(
                        "info",
                        &format!("[tg-bridge] Проверка моста: Telegram ответил за {} мс", rtt.as_millis()),
                    );
                } else if recovered {
                    self.supervisor.log("info", "[tg-bridge] Проверка моста снова проходит, деградация снята");
                }
                Ok(rtt)
            }
            BridgeProbeResult::Fail(e) => {
                let reason = self.redact_secret(&e);
                let previous = self.degraded_reason.write().replace(reason.clone());
                if log_result || previous.as_ref() != Some(&reason) {
                    self.supervisor.log("warn", &format!("[tg-bridge] Проверка моста не прошла: {reason}"));
                }
                Err(TgProxyError::Bridge(format!("проверка не прошла: {reason}")))
            }
        }
    }

    /// Generates a fresh CSPRNG secret and persists it.
    pub fn regenerate_secret(&self) -> Result<String, TgProxyError> {
        let _guard = self.lock_config()?;
        let secret = Self::generate_secret();
        let secret_clone = secret.clone();
        crate::platform::settings::update_settings(|settings| {
            settings.tgproxy_secret = secret_clone;
        })
        .map_err(|e| TgProxyError::Settings(e.to_string()))?;
        *self.log_redact.write() = secret.clone();
        // Same reasoning as set_config: an explicit regeneration is not a loss.
        *self.health.rotated.write() = false;
        Ok(secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SECRET: &str = "0123456789abcdef0123456789abcdef";

    #[tokio::test]
    async fn self_check_cannot_clear_client_warnings_even_with_concurrent_clients() {
        use tokio::io::AsyncReadExt;
        use tokio::net::{TcpListener, TcpStream};

        let health = BridgeHealth::new();
        for _ in 0..STALE_BAD_HANDSHAKE_THRESHOLD {
            health.record_bad_handshake();
        }
        *health.rotated.write() = true;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut check = Box::pin(tg_ws_proxy_rs::check::probe_bridge_listener_observed(
            addr, &[0x11; 16], 2, Duration::from_secs(5), |peer| health.register_probe(peer),
        ));
        let event = |peer| format!("[{peer}] handshake ok: DC2 proto=PaddedIntermediate");
        let (socket, peer) = tokio::select! {
            result = &mut check => panic!("check ended before listener received data: {result:?}"),
            accepted = async {
                let (mut socket, peer) = listener.accept().await.unwrap();
                socket.read_exact(&mut [0; 1]).await.unwrap();
                (socket, peer)
            } => accepted,
        };
        assert!(!health.record_good_handshake(&event(peer)));
        let snapshot = health.snapshot();
        assert!(snapshot.0 && snapshot.1);
        assert_eq!(snapshot.2, STALE_BAD_HANDSHAKE_THRESHOLD);
        let client = TcpStream::connect(addr).await.unwrap();
        assert!(health.record_good_handshake(&event(client.local_addr().unwrap())));
        let snapshot = health.snapshot();
        assert!(!snapshot.0 && !snapshot.1);
        assert_eq!(snapshot.2, 0);
        drop(check);
        assert!(!health.is_probe_handshake(&event(peer)));
        drop(socket);
    }

    #[tokio::test]
    async fn overlapping_checks_share_one_probe_and_stop_cancels_both() {
        let checks = BridgeChecks::default();
        let mut manual = Box::pin(checks.begin().measure(std::future::pending()));
        let mut periodic = Box::pin(checks.begin().measure(async { panic!("duplicate network check") }));
        tokio::select! {
            biased;
            _ = &mut manual => panic!("manual check should wait"),
            _ = &mut periodic => panic!("scheduled check should wait"),
            _ = std::future::ready(()) => {}
        }
        checks.cancel();
        let next = checks.begin().measure(async { BridgeProbeResult::Ok(Duration::from_millis(25)) });
        tokio::time::timeout(Duration::from_secs(1), async {
            let (fresh, old, timer) = tokio::join!(next, manual, periodic);
            assert!(matches!(fresh, Ok(BridgeProbeResult::Ok(d)) if d == Duration::from_millis(25)));
            assert!(old.is_err() && timer.is_err());
        }).await.unwrap();
    }

    #[tokio::test]
    async fn stopped_before_first_poll_cannot_probe_the_restarted_listener() {
        let checks = BridgeChecks::default();
        let old = checks.begin();
        checks.cancel();
        let fresh = checks.begin();
        assert!(old.measure(async { panic!("old probe reached the listener") }).await.is_err());
        let rtt = Duration::from_millis(37);
        let result = fresh.measure(async { BridgeProbeResult::Ok(rtt) }).await;
        assert!(matches!(result, Ok(BridgeProbeResult::Ok(d)) if d == rtt));
    }

    #[test]
    fn status_from_older_svc_defaults_degraded_reason_to_none() {
        let status: TgProxyStatus = serde_json::from_value(serde_json::json!({
            "state": "running",
            "host": "127.0.0.1",
            "port": 1443,
            "secret": TEST_SECRET,
            "link_secret": format!("dd{TEST_SECRET}"),
            "tg_link": "",
            "uptime_secs": 1,
            "last_error": null,
            "mode": "auto",
            "lan_enabled": false,
            "lan_ip": null
        }))
        .unwrap();
        assert_eq!(status.degraded_reason, None);
    }

    #[test]
    fn link_ip_is_loopback_when_lan_off() {
        // Even when a LAN IP is detected, LAN-off means the bridge binds
        // 127.0.0.1 only — advertising anything else is unreachable.
        assert_eq!(
            TgProxyManager::link_ip_for(false, Some("192.168.1.121".to_string())),
            "127.0.0.1"
        );
        assert_eq!(TgProxyManager::link_ip_for(false, None), "127.0.0.1");
    }

    #[test]
    fn link_ip_is_detected_lan_when_lan_on() {
        assert_eq!(
            TgProxyManager::link_ip_for(true, Some("192.168.1.121".to_string())),
            "192.168.1.121"
        );
        // Detection failed: loopback still serves the local client.
        assert_eq!(TgProxyManager::link_ip_for(true, None), "127.0.0.1");
    }

    #[test]
    fn link_secret_adds_dd_marker_once() {
        // The displayed secret is the link secret: raw key + `dd` mode
        // marker, exactly what Telegram shows for the tg:// link.
        assert_eq!(
            TgProxyManager::link_secret_for(TEST_SECRET),
            format!("dd{TEST_SECRET}")
        );
        // Already prefixed: no double marker.
        assert_eq!(
            TgProxyManager::link_secret_for(&format!("dd{TEST_SECRET}")),
            format!("dd{TEST_SECRET}")
        );
    }

    #[test]
    fn secret_from_link_parses_param() {
        assert_eq!(
            TgProxyManager::secret_from_link(
                "tg://proxy?server=127.0.0.1&port=1443&secret=ddabcdef"
            ),
            Some("ddabcdef".to_string())
        );
        // Trailing params stop the value.
        assert_eq!(
            TgProxyManager::secret_from_link(
                "tg://proxy?server=127.0.0.1&port=1443&secret=ddabcdef&foo=1"
            ),
            Some("ddabcdef".to_string())
        );
        assert_eq!(
            TgProxyManager::secret_from_link("tg://proxy?server=127.0.0.1&port=1443"),
            None
        );
        assert_eq!(TgProxyManager::secret_from_link(""), None);
    }

    #[test]
    fn cf_timeout_storm_trips_unreachable_once_per_window() {
        let health = BridgeHealth::new();
        // Below the threshold: silent.
        for _ in 0..(CF_TIMEOUT_THRESHOLD - 1) {
            assert_eq!(health.record_cf_timeout(), None);
        }
        assert!(!health.snapshot().5);
        // Threshold hit: one summary, state live, trip counted.
        assert_eq!(
            health.record_cf_timeout(),
            Some(CF_TIMEOUT_THRESHOLD)
        );
        let snap = health.snapshot();
        assert!(snap.5);
        assert_eq!(snap.6, 1);
        // Further timeouts inside the window stay silent.
        assert_eq!(health.record_cf_timeout(), None);
        // Proof of reachability clears the state.
        assert!(health.clear_unreachable());
        assert!(!health.snapshot().5);
        assert!(!health.clear_unreachable());
    }

    #[test]
    fn advertised_link_trusts_live_link_only_while_alive() {
        // Regression test: a bridge that died into Error left its last
        // tg:// link behind, and get_status advertised its secret even
        // after the user regenerated — the card and the form disagreed,
        // and Telegram got a dead secret.
        let live = "tg://proxy?server=127.0.0.1&port=1443&secret=ddAAAA";
        let fallback = "tg://proxy?server=127.0.0.1&port=1443&secret=ddBBBB".to_string();
        assert_eq!(
            TgProxyManager::advertised_link(SupervisorState::Running, live, fallback.clone()),
            live
        );
        assert_eq!(
            TgProxyManager::advertised_link(SupervisorState::Starting, live, fallback.clone()),
            live
        );
        assert_eq!(
            TgProxyManager::advertised_link(SupervisorState::Error, live, fallback.clone()),
            fallback
        );
        assert_eq!(
            TgProxyManager::advertised_link(SupervisorState::Stopped, live, fallback.clone()),
            fallback
        );
        assert_eq!(
            TgProxyManager::advertised_link(SupervisorState::Stopping, live, fallback.clone()),
            fallback
        );
        // No live link yet: the fallback serves even while alive.
        assert_eq!(
            TgProxyManager::advertised_link(SupervisorState::Running, "", fallback.clone()),
            fallback
        );
    }

    #[test]
    fn normalize_secret_input_strips_only_displayed_form() {
        // Displayed form (dd + 32 hex): the marker comes off.
        assert_eq!(
            TgProxyManager::normalize_secret_input(&format!("DD{TEST_SECRET}")),
            TEST_SECRET
        );
        // Raw 32-hex key: untouched, even when it starts with `dd`.
        assert_eq!(
            TgProxyManager::normalize_secret_input(TEST_SECRET),
            TEST_SECRET
        );
        let dd_start = format!("dd{}", "ab".repeat(15));
        assert_eq!(dd_start.len(), 32);
        assert_eq!(
            TgProxyManager::normalize_secret_input(&dd_start),
            dd_start
        );
        // Whitespace and case are normalized like before.
        assert_eq!(
            TgProxyManager::normalize_secret_input(&format!("  {}  ", TEST_SECRET.to_uppercase())),
            TEST_SECRET
        );
    }

    #[test]
    fn worker_routes_are_checked_and_direct_mode_stays_direct() {
        use tg_ws_proxy_rs::config::UpstreamTier;
        let mut routes = TelegramRoutes { media: MediaRoute::Worker, workers: vec![] };
        assert!(routes.normalized().is_err());
        for invalid in ["user@site.example", "127.0.0.1", "site.example/path", "a.example:443", "-x.example"] {
            routes.workers = vec![invalid.into()];
            assert!(routes.normalized().is_err());
        }
        routes.workers = vec!["https://ONE.example/".into(), "one.example".into(), "two.example".into()];
        let build = |mode| TgProxyManager::bridge_config(TGWS_DEFAULT_HOST, 1443, TEST_SECRET, mode, TGWS_DEFAULT_HOST, &routes).unwrap();
        let cfg = build("auto");
        assert_eq!(cfg.cf_worker_domains(), ["one.example", "two.example"]);
        assert!(cfg.forced_upstreams(false).is_none());
        assert_eq!(cfg.forced_upstreams(true).unwrap()[0], UpstreamTier::Cfworker);
        assert_eq!(build("cfproxy").forced_upstreams(false).unwrap()[0], UpstreamTier::Cfworker);
        let cfg = build("direct");
        assert!(cfg.cf_worker_domains().is_empty());
        assert_eq!(cfg.forced_upstreams(true).unwrap(), [UpstreamTier::Ws, UpstreamTier::Tcp]);
    }

    #[test]
    fn bridge_config_advertises_the_passed_link_ip() {
        // Regression test for issue #3: without --link-ip the library
        // auto-detects the LAN IP even when bound to loopback, so the
        // tg:// link points at an address nothing listens on.
        let cfg = TgProxyManager::bridge_config(
            TGWS_DEFAULT_HOST,
            1443,
            TEST_SECRET,
            "auto",
            TGWS_DEFAULT_HOST,
            &TelegramRoutes::default(),
        )
        .expect("bridge config must parse");
        assert_eq!(cfg.link_host(), "127.0.0.1");

        let cfg = TgProxyManager::bridge_config(
            TGWS_LAN_HOST,
            1443,
            TEST_SECRET,
            "auto",
            "192.168.1.121",
            &TelegramRoutes::default(),
        )
        .expect("bridge config must parse");
        assert_eq!(cfg.link_host(), "192.168.1.121");
    }

    #[test]
    fn bridge_config_always_pins_dc_targets() {
        // Regression: `--default-domains` suppresses the crate's built-in
        // DC targets, so without an explicit `--dc-ip` the direct-WebSocket
        // tier is skipped for every DC and the bridge falls straight to
        // raw TCP. Every mode must carry the targets.
        for mode in ["auto", "cfproxy", "direct"] {
            let cfg = TgProxyManager::bridge_config(
                TGWS_DEFAULT_HOST,
                1443,
                TEST_SECRET,
                mode,
                TGWS_DEFAULT_HOST,
                &TelegramRoutes::default(),
            )
            .expect("bridge config must parse");
            let redirects = cfg.dc_redirects();
            assert_eq!(
                redirects.get(&2).map(String::as_str),
                Some("149.154.167.220"),
                "mode {mode} must route DC 2 to the direct-WS target"
            );
            assert_eq!(
                redirects.get(&4).map(String::as_str),
                Some("149.154.167.220"),
                "mode {mode} must route DC 4 to the direct-WS target"
            );
        }
    }

    #[test]
    fn bridge_config_pins_cf_edges_only_where_cf_is_used() {
        // The CF edge pin keeps the CF tier working when the `kws{N}` names
        // resolve to poisoned addresses. "direct" never uses that tier, so
        // the flag must not be passed there.
        for mode in ["auto", "cfproxy"] {
            let cfg = TgProxyManager::bridge_config(
                TGWS_DEFAULT_HOST,
                1443,
                TEST_SECRET,
                mode,
                TGWS_DEFAULT_HOST,
                &TelegramRoutes::default(),
            )
            .expect("bridge config must parse");
            let pinned: Vec<String> = cfg.cf_ips.iter().map(|ip| ip.to_string()).collect();
            assert_eq!(
                pinned,
                TGWS_CF_EDGE_IPS
                    .iter()
                    .map(|ip| ip.to_string())
                    .collect::<Vec<_>>(),
                "mode {mode} must pin the Cloudflare edges"
            );
        }

        let cfg = TgProxyManager::bridge_config(
            TGWS_DEFAULT_HOST,
            1443,
            TEST_SECRET,
            "direct",
            TGWS_DEFAULT_HOST,
            &TelegramRoutes::default(),
        )
        .expect("bridge config must parse");
        assert!(
            cfg.cf_ips.is_empty(),
            "direct mode must not pin Cloudflare edges"
        );
    }

    #[test]
    fn bridge_log_filter_keeps_vendor_debug_and_drops_dependency_trace() {
        // The stale-secret detection depends on the vendor's DEBUG handshake
        // lines, while the connection-pool chatter that used to rotate the log
        // comes from `hyper-util` at TRACE/DEBUG. Both must keep their current
        // verdicts, or the log either goes silent on real problems or drowns
        // in dependency noise again.
        let filter = bridge_log_filter();

        assert!(filter.would_enable(VENDOR_LOG_TARGET, &tracing::Level::DEBUG));
        assert!(filter.would_enable("tg_ws_proxy_rs::proxy", &tracing::Level::DEBUG));
        assert!(filter.would_enable(VENDOR_LOG_TARGET, &tracing::Level::INFO));

        for target in [
            "hyper_util::client::legacy::connect::http",
            "hyper_util::client::legacy::pool",
            "hyper::proto::h1",
        ] {
            for level in [tracing::Level::TRACE, tracing::Level::DEBUG] {
                assert!(
                    !filter.would_enable(target, &level),
                    "{target} must not log at {level:?}"
                );
            }
            // Warnings and errors from any crate still reach the log.
            assert!(filter.would_enable(target, &tracing::Level::WARN));
        }
        assert!(!filter.would_enable(VENDOR_LOG_TARGET, &tracing::Level::TRACE));
        assert!(filter.would_enable("reqwest::connect", &tracing::Level::ERROR));
    }
}
