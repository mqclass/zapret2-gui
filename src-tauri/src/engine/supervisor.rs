//! zapret2 Supervisor Engine & High-Throughput Micro-Batching Log Pipeline
//!
//! # Responsibilities
//! 1. Life-cycle orchestration (`Stopped` -> `Starting` -> `Running` -> `Stopping` -> `Error`).
//! 2. Spawns `winws2.exe` with selected Lua strategies and WFP filter rules.
//! 3. Binds process to the Windows Job Object immediately.
//! 4. Asynchronously reads stdout/stderr line-by-line via `AsyncBufReadExt`.
//! 5. Ring Buffer + Micro-Batching Engine: Buffers lines and flushes batches every 150 ms
//!    to the installed [`EventSink`](crate::engine::events::EventSink)
//!    (Tauri frontend channel `"log-batch"` in GUI mode).
//! 6. Enforces strict memory footprint by capping the ring buffer to 1,000 entries.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use crate::engine::events::{EventSink, SinkSlot};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(all(test, windows))]
use tokio::io::BufReader;
use tokio::sync::mpsc::{channel, unbounded_channel, Receiver, Sender, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use crate::engine::logger::{bounded_message, read_engine_line, FileLogger};
use crate::platform::job_object::JobObject;
use crate::platform::settings::AppSettings;
use crate::platform::process::{
    cleanup_windivert_driver, discover_strategies, kill_stray_winws2_processes, resolve_binaries,
    spawn_process, spawn_winws2, stop_winws2_gracefully, ProcessError,
    LuaStrategy, ZapretBinaries,
};

mod startup;
use startup::Launch;

/// At most 1,000 messages of up to 8 KiB each in the ring.
pub(crate) const MAX_LOG_CAPACITY: usize = 1_000;

/// Auto-hostlist file name inside the user lists directory. One file
/// shared by every strategy: what was learned about the user's
/// provider stays learned across strategy switches.
pub(crate) const AUTO_HOSTLIST_FILE: &str = "list-auto.txt";

/// Ceiling for the auto-hostlist, enforced by the supervisor cleanup
/// (design §4): past this many entries the oldest (head of file —
/// the engine appends at the end) are dropped.
pub(crate) const AUTO_HOSTLIST_CEILING: usize = 2_000;

/// Header written into a freshly created list-auto.txt. Comment lines
/// are ignored by the engine's list loader and by the lists UI; they
/// explain the file to a human who opens the folder.
#[cfg(windows)]
pub(crate) const AUTO_HOSTLIST_HEADER: &str = "# zapret2-gui: сайты, которые программа сама добавила в обход.\r\n# Движок дописывает сюда домены, похожие на заблокированные, чтобы дальше открывать их через обход.\r\n# Строки можно удалять: удалённый отсюда домен программа заносит в исключения и больше не добавляет.\r\n";
#[cfg(not(windows))]
pub(crate) const AUTO_HOSTLIST_HEADER: &str = "# zapret2-gui: сайты, которые программа сама добавила в обход.\n# Движок дописывает сюда домены, похожие на заблокированные, чтобы дальше открывать их через обход.\n# Строки можно удалять: удалённый отсюда домен программа заносит в исключения и больше не добавляет.\n";

/// List paths for the auto-hostlist gating of the Lua branch
/// (branch 4). `auto_path` is the one absolute path (the engine
/// writes to the file, so it must land in the user lists directory,
/// never in the bundled bin/lists copy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AutoLists {
    pub auto_path: String,
}

/// List paths for the Lua branch (branch 4) that are NOT part of the
/// auto-hostlist feature, i.e. everything the presets need whether or
/// not that feature is on.
///
/// `general`/`general_user` are the include lists. They are used by the
/// TCP section only as part of the auto gate, but the QUIC section uses
/// them unconditionally: that section is gated by the same lists at all
/// times, because otherwise it fakes every QUIC Initial on the machine.
///
/// The `*_exclude` lists are the exclusions. They are NOT part of the
/// gate either: the gate decides WHICH hosts get desync at all, while
/// these lists keep desync off hosts that are known to break with it
/// (Steam downloads, NVIDIA, Visual Studio caches) and off
/// local/private address space. Every TCP and QUIC section carries them
/// unconditionally, with or without the auto gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PresetLists {
    pub general: String,
    pub general_user: String,
    pub host_exclude: String,
    pub host_exclude_user: String,
    pub ipset_exclude: String,
    pub ipset_exclude_user: String,
}

/// Absolute, slash-normalized path of the auto-hostlist inside the
/// user lists directory — the form builders pass to `--hostlist-auto`.
pub(crate) fn auto_hostlist_path(lists_dir: &Path) -> String {
    lists_dir
        .join(AUTO_HOSTLIST_FILE)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Reads a hostlist file into a normalized domain set (lowercase,
/// `^` prefix stripped, comments and blanks skipped). A missing or
/// unreadable file yields an empty set: coverage checks must never
/// fail the cleanup that uses them.
fn read_list_domain_set(path: &Path) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    if let Ok(content) = std::fs::read_to_string(path) {
        for line in content.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            set.insert(t.trim_start_matches('^').to_lowercase());
        }
    }
    set
}

/// True when `entry` adds nothing over `set`: the set holds the
/// entry itself or any of its parent domains (the engine matches
/// subdomains automatically, so a static `example.com` already
/// covers a learned `cdn.example.com`).
fn domain_covered_by(entry: &str, set: &std::collections::HashSet<String>) -> bool {
    let mut candidate = entry;
    loop {
        if set.contains(candidate) {
            return true;
        }
        match candidate.split_once('.') {
            Some((_, rest)) if rest.contains('.') => candidate = rest,
            _ => return false,
        }
    }
}

/// True when an engine stderr line reports the FWP_E_IN_USE variant of the
/// WinDivert open-filter failure: the driver loaded, but registering its
/// WFP callouts was refused because the objects are referenced elsewhere.
/// The engine formats the Win32 error in English
/// ("The object is referenced by other objects so cannot be deleted"), so
/// the match is on that stable text. A running game's anti-cheat is the
/// known blocker; unlike a stale driver, a recovery restart cannot help.
fn is_windivert_in_use_line(lowered: &str) -> bool {
    lowered.contains("windivert")
        && lowered.contains("error opening filter")
        && lowered.contains("referenced by other objects")
}

/// True when `entry` is an IP literal (IPv4 or IPv6), not a domain.
/// The engine's `--hostlist-auto` learner records whatever identifier it
/// saw on a failed connection — for SNI-less or raw-IP flows (QUIC probes,
/// HTTPDNS endpoints like 203.107.1.1) that is a bare IP. IP lines in a
/// domain hostlist are poison: they never match a hostname, they bloat
/// the file, and they make the engine desync traffic toward arbitrary
/// shared infrastructure (design §4 keeps the auto list domain-only).
/// A domain always carries at least one letter, an IP never does; the
/// parse makes the check exact.
fn entry_is_ip(entry: &str) -> bool {
    entry
        .trim_start_matches('^')
        .trim()
        .parse::<std::net::IpAddr>()
        .is_ok()
}

/// Supervisor-side hygiene for list-auto.txt (design §4): dedupe,
/// drop IP literals the learner picked up from raw-IP flows, drop
/// entries already covered by the static include lists or by
/// the exclude lists (graduation — once upstream ships a domain in
/// list-general/list-google the learned copy is dead weight), and
/// enforce the FIFO ceiling. Runs only where the engine is stopped
/// or where a lost fresh append costs at most one re-learn (engine
/// start, after a remote-lists sync); the file is never rewritten
/// while nothing changed, so a no-op cleanup does not even bump
/// the mtime the engine watches for list reloads.
pub(crate) fn cleanup_auto_hostlist(
    lists_dir: &Path,
    bundle_lists_dir: &Path,
) -> Result<(), String> {
    let auto_path = lists_dir.join(AUTO_HOSTLIST_FILE);
    if !auto_path.is_file() {
        return Ok(());
    }
    let content = std::fs::read_to_string(&auto_path)
        .map_err(|e| format!("cannot read {}: {}", auto_path.display(), e))?;

    let mut comments: Vec<String> = Vec::new();
    let mut entries: Vec<String> = Vec::new();
    for line in content.lines() {
        let t = line.trim();
        if t.starts_with('#') {
            comments.push(t.to_string());
        } else if !t.is_empty() {
            entries.push(t.to_string());
        }
    }

    // Coverage: the union of the static include lists and the
    // exclude lists, from both the user lists directory and the
    // bundled bin/lists copies (builders prefer the bundle, so a
    // domain shipped there has graduated too).
    let mut covered = std::collections::HashSet::new();
    for dir in [lists_dir, bundle_lists_dir] {
        for file in [
            "list-general.txt",
            "list-general-user.txt",
            "list-google.txt",
            "list-exclude.txt",
            "list-exclude-user.txt",
        ] {
            covered.extend(read_list_domain_set(&dir.join(file)));
        }
    }

    let mut seen = std::collections::HashSet::new();
    let mut kept: Vec<String> = Vec::new();
    for entry in &entries {
        let key = entry.trim_start_matches('^').to_lowercase();
        if !seen.insert(key.clone()) {
            continue; // exact duplicate (modulo case/^)
        }
        if entry_is_ip(&key) {
            continue; // the learner picked up a bare IP, not a domain
        }
        if domain_covered_by(&key, &covered) {
            continue; // graduated into statics, or excluded by the user
        }
        kept.push(entry.clone());
    }
    // FIFO ceiling: the engine appends at the end, so the tail of
    // the file is the newest learning; drop from the head.
    if kept.len() > AUTO_HOSTLIST_CEILING {
        kept.drain(..kept.len() - AUTO_HOSTLIST_CEILING);
    }

    if kept == entries {
        return Ok(()); // nothing to do — leave the file untouched
    }

    let eol = if cfg!(windows) { "\r\n" } else { "\n" };
    let mut out = String::new();
    for comment in &comments {
        out.push_str(comment);
        out.push_str(eol);
    }
    for entry in &kept {
        out.push_str(entry);
        out.push_str(eol);
    }
    crate::platform::settings::atomic_write(&auto_path, out.as_bytes())
        .map_err(|e| format!("cannot rewrite {}: {}", auto_path.display(), e))?;
    Ok(())
}

/// Micro-batching flush interval for frontend IPC (150 ms).
const BATCH_FLUSH_INTERVAL_MS: u64 = 150;

/// High-level supervisor operational lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupervisorState {
    Stopped,
    Starting,
    Running,
    Stopping,
    Error,
}

/// Outcome of the QUIC→TCP injection (`inject_quic_kill_switch`):
/// the engine log names the real reason when the mode is enabled
/// but the drop did not land. A wrong reason in the log is worse
/// than none — it sends the user debugging the wrong thing.
#[derive(Debug, PartialEq, Eq)]
enum QuicKillSwitch {
    /// The drop profile is now the first `--new` profile.
    Injected,
    /// No `--lua-init` loads zapret-antidpi.lua, so `drop` is
    /// undefined (Flowseal/winws, or a custom profile that never
    /// loads the library).
    NoAntidpi,
    /// Args already contain `--lua-desync=drop`.
    AlreadyDropping,
    /// No `--filter-` arg at all: no safe insertion point.
    NoFilters,
    /// No `--wf-udp`/`--wf-udp-out` flag: WinDivert diverts no UDP,
    /// so the drop would never see a packet.
    NoUdpCapture,
}

impl QuicKillSwitch {
    fn reason(&self) -> &'static str {
        match self {
            QuicKillSwitch::Injected => "injected",
            QuicKillSwitch::NoAntidpi => "the strategy does not load zapret-antidpi.lua",
            QuicKillSwitch::AlreadyDropping => "the strategy already drops UDP",
            QuicKillSwitch::NoFilters => "the strategy has no --filter- profile",
            QuicKillSwitch::NoUdpCapture => "no --wf-udp flag diverts UDP traffic",
        }
    }
}

/// Structured single log event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp: u64,
    pub level: String, // "stdout", "stderr", "info", "warn", "error"
    pub message: String,
    /// Assigned by the ring's sole writer, shared by snapshots and live events.
    #[serde(default)]
    pub sequence: Option<u64>,
}

#[derive(Debug)]
enum LogCommand {
    Line(LogEntry),
    Clear(oneshot::Sender<u64>),
}

/// Running means the child was spawned; only the child can confirm capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    Pending,
    Ready,
    Exited,
    Unknown,
}

#[derive(Default, Clone)]
struct CaptureSignal(Arc<AtomicBool>);

impl CaptureSignal {
    fn observe(&self, line: &str) {
        if line.trim().eq_ignore_ascii_case("windivert initialized. capture is started.") {
            self.0.store(true, Ordering::Release);
        }
    }

    fn state(&self, child: Option<&mut tokio::process::Child>) -> CaptureState {
        // The monitor checks every 500 ms. A fast probe can now start AND
        // finish in that window. Tokio retains the exit code for the monitor.
        let Some(child) = child else { return CaptureState::Exited };
        match child.try_wait() {
            Ok(Some(_)) => CaptureState::Exited,
            Err(_) => CaptureState::Unknown,
            Ok(None) if self.0.load(Ordering::Acquire) => CaptureState::Ready,
            Ok(None) => CaptureState::Pending,
        }
    }
}

/// Snapshot of the supervisor status for UI rendering.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupervisorStatus {
    pub state: SupervisorState,
    pub pid: Option<u32>,
    /// Absent on older services and platforms without a WinDivert signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_state: Option<CaptureState>,
    pub active_strategy: Option<String>,
    /// True when the running engine was started with one-off custom
    /// arguments. The fallback active_strategy id (flowseal-alt) says
    /// nothing about such a launch, so this flag — not a null id —
    /// is what the UI must test for a custom run.
    #[serde(default)]
    pub active_custom_args: bool,
    /// Active camouflage transport id, if one was applied at launch.
    pub active_transport: Option<String>,
    pub binary_path: Option<String>,
    pub uptime_secs: u64,
    pub total_logs_buffered: usize,
    /// Last fatal engine error code, e.g. "windivert_conflict"; null when the
    /// last start attempt did not end in a recognized failure.
    #[serde(default)]
    pub last_engine_error: Option<String>,
    /// App split as configured right now in settings ("disabled" |
    /// "allowlist" | "blocklist"). Always live, even while stopped.
    #[serde(default)]
    pub app_split_configured_mode: Option<String>,
    /// App split mode actually passed to the running engine, if any.
    /// None while stopped or when split was not applied.
    #[serde(default)]
    pub app_split_applied_mode: Option<String>,
    /// True only when the running engine really is winws2-split.exe with
    /// --app-split-* arguments. Never true for Flowseal strategies.
    #[serde(default)]
    pub app_split_enforced: bool,
    /// Why split is not enforced, when it is not. Codes: "disabled" |
    /// "flowseal" | "binary_missing" | "not_running". None when enforced.
    #[serde(default)]
    pub app_split_not_enforced_reason: Option<String>,
    /// Split tunnel mode the running engine's arguments were built
    /// with, in settings spelling ("full" | "strict" | "game_mode").
    /// None while stopped, and None when the mode does not apply to
    /// the launched strategy (flagship, custom-args launches): the UI
    /// compares it against the selected mode to decide whether a
    /// restart would change anything.
    #[serde(default)]
    pub split_tunnel_applied_mode: Option<String>,
}

/// App split outcome of the last launch, kept so get_status() can report
/// what the RUNNING engine actually does (as opposed to what settings
/// currently say, which may have changed since the launch).
#[derive(Debug, Clone)]
struct AppSplitLaunchState {
    applied_mode: Option<String>,
    enforced: bool,
    reason: Option<String>,
}

impl Default for AppSplitLaunchState {
    fn default() -> Self {
        Self {
            applied_mode: None,
            enforced: false,
            reason: Some("not_running".to_string()),
        }
    }
}

/// A temporary measurement (including its recovery retry) must never
/// replace the user's saved choice for the tray or the next logon.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StartMode {
    User,
    Probe,
    Recovery,
}

/// The main Supervisor managing the WinDivert and winws2 lifecycle.
pub struct Supervisor {
    /// Serializes start()/stop() so they can never interleave: a stop() racing
    /// a start() either runs fully before it or fully after it, never in the
    /// middle of a half-initialized engine.
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    state: Arc<RwLock<SupervisorState>>,
    active_pid: Arc<RwLock<Option<u32>>>,
    active_child: Arc<Mutex<Option<tokio::process::Child>>>,
    capture_signal: RwLock<CaptureSignal>,
    active_strategy: Arc<RwLock<Option<String>>>,
    /// Set from custom_args.is_some() on successful spawn in
    /// start_locked; cleared when a new real start attempt begins,
    /// on stop, and when the monitored child dies.
    active_custom_args: Arc<AtomicBool>,
    active_transport: Arc<RwLock<Option<String>>>,
    binary_path: Arc<RwLock<Option<String>>>,
    start_time: Arc<RwLock<Option<Instant>>>,

    job_object: Arc<JobObject>,

    ring_buffer: Arc<Mutex<VecDeque<LogEntry>>>,
    log_tx: Sender<LogCommand>,
    file_logger: Arc<FileLogger>,

    sink: SinkSlot,

    /// Last fatal engine error code surfaced to the UI, e.g. "windivert_conflict".
    /// Cleared on every start attempt; set by the monitor task when the child
    /// dies with a recognized failure signature.
    last_engine_error: Arc<RwLock<Option<String>>>,
    /// App split outcome of the last launch (see AppSplitLaunchState).
    /// Reset on stop and when the monitored child dies, so a dead engine
    /// never keeps advertising an enforcement that no longer runs.
    app_split_launch: Arc<RwLock<AppSplitLaunchState>>,
    /// Split tunnel mode of the last launch, in settings spelling;
    /// None when the launched strategy does not consume the mode
    /// (flagship, custom args) or nothing was launched. Reset in the
    /// same places as app_split_launch.
    split_tunnel_launch: Arc<RwLock<Option<String>>>,
    /// Unlike the user request generation, only changes on a real spawn.
    launch_id: std::sync::atomic::AtomicU64,
    #[cfg(all(windows, feature = "native-stop"))]
    native_user_launch: AtomicBool,
    /// Whether the one-shot WinDivert recovery restart already ran for the
    /// current user-initiated start. Re-armed by user starts only, after the
    /// early-return checks in start_locked; never by the recovery restart
    /// itself, so recovery cannot loop.
    windivert_recovery_done: Arc<AtomicBool>,
    /// Parameters of the last start attempt, so the recovery restart can
    /// relaunch exactly the same strategy and custom arguments.
    last_start_params: Arc<RwLock<(Option<String>, Option<Vec<String>>)>>,
    /// Monotonic start/stop generation. The recovery worker captures it
    /// before cleanup and aborts if a newer user start/stop happened meanwhile.
    generation: Arc<RwLock<u64>>,
    /// Channel to the one-shot WinDivert recovery worker. The monitor only
    /// sends a restart request here (a sync send, never an await of the
    /// restart itself): awaiting the restart from the monitor would close a
    /// type-level cycle through the spawn Send bound and rustc rejects it.
    recovery_tx: UnboundedSender<(u64, Option<String>, Option<Vec<String>>)>,
    recovery_rx: Arc<Mutex<Option<UnboundedReceiver<(u64, Option<String>, Option<Vec<String>>)>>>>,
    recovery_worker_started: Arc<AtomicBool>,
}

impl Supervisor {
    /// Initializes a new supervisor instance with Windows Job Object and micro-batching worker.
    pub fn new() -> Result<Self, ProcessError> {
        let job_object = Arc::new(JobObject::create()?);
        let ring_buffer = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOG_CAPACITY)));
        let file_logger = Arc::new(FileLogger::new());

        let (log_tx, log_rx) = channel(2_000);
        let (recovery_tx, recovery_rx) = unbounded_channel::<(u64, Option<String>, Option<Vec<String>>)>();

        let supervisor = Self {
            lifecycle: Arc::new(tokio::sync::Mutex::new(())),
            state: Arc::new(RwLock::new(SupervisorState::Stopped)),
            active_pid: Arc::new(RwLock::new(None)),
            active_child: Arc::new(Mutex::new(None)),
            capture_signal: RwLock::default(),
            active_strategy: Arc::new(RwLock::new(None)),
            active_custom_args: Arc::new(AtomicBool::new(false)),
            active_transport: Arc::new(RwLock::new(None)),
            binary_path: Arc::new(RwLock::new(None)),
            start_time: Arc::new(RwLock::new(None)),
            job_object,
            ring_buffer,
            log_tx,
            file_logger: file_logger.clone(),
            sink: SinkSlot::new(),
            last_engine_error: Arc::new(RwLock::new(None)),
            app_split_launch: Arc::new(RwLock::new(AppSplitLaunchState::default())),
            split_tunnel_launch: Arc::new(RwLock::new(None)),
            launch_id: std::sync::atomic::AtomicU64::new(0),
            #[cfg(all(windows, feature = "native-stop"))]
            native_user_launch: AtomicBool::new(false),
            windivert_recovery_done: Arc::new(AtomicBool::new(false)),
            last_start_params: Arc::new(RwLock::new((None, None))),
            generation: Arc::new(RwLock::new(0)),
            recovery_tx,
            recovery_rx: Arc::new(Mutex::new(Some(recovery_rx))),
            recovery_worker_started: Arc::new(AtomicBool::new(false)),
        };

        // Spawn high-throughput micro-batching engine
        supervisor.spawn_micro_batching_worker(log_rx);

        file_logger.spawn_flush_worker();

        supervisor.log("info", "zapret2 v1.0.9 initialized. WinDivert and WFP subsystem ready.");
        supervisor.log("info", "Ready to start DPI bypass. Select a strategy to begin.");

        Ok(supervisor)
    }

    /// The desktop owns the diagnostic loop, even when the service runs the engine.
    pub fn set_event_sink(&self, sink: Arc<dyn EventSink>) {
        self.sink.set(sink);
    }

    fn spawn_micro_batching_worker(&self, log_rx: Receiver<LogCommand>) {
        tokio::spawn(Self::run_log_worker(log_rx, self.ring_buffer.clone(), self.sink.clone()));
    }

    // One ordered queue for appends and clears. A clear discards even the
    // partially collected batch and acknowledges only after the ring is empty.
    async fn run_log_worker(
        mut rx: Receiver<LogCommand>, ring: Arc<Mutex<VecDeque<LogEntry>>>, sink: SinkSlot,
    ) {
        let mut batch = Vec::with_capacity(100);
        // Start a new range on service restart. Unix microseconds fit exactly in JS.
        let mut sequence = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_micros() as u64;
        while let Some(first) = rx.recv().await {
            let deadline = tokio::time::sleep(Duration::from_millis(BATCH_FLUSH_INTERVAL_MS));
            tokio::pin!(deadline);
            let mut command = first;
            loop {
                match command {
                    LogCommand::Clear(done) => {
                        batch.clear();
                        ring.lock().clear();
                        sink.emit_logs_cleared(sequence);
                        let _ = done.send(sequence);
                        break;
                    }
                    LogCommand::Line(mut entry) => {
                        sequence += 1;
                        entry.sequence = Some(sequence);
                        batch.push(entry);
                    }
                }
                if batch.len() == 100 { break; }
                command = tokio::select! {
                    biased;
                    _ = &mut deadline => break,
                    next = rx.recv() => match next { Some(next) => next, None => break },
                };
            }
            if batch.is_empty() { continue; }
            let listener = {
                let mut buffer = ring.lock();
                let overflow = (buffer.len() + batch.len()).saturating_sub(MAX_LOG_CAPACITY);
                buffer.drain(..overflow);
                // Check while holding the ring lock. A listener that registers
                // just after this check must see this batch in its snapshot.
                let Some(listener) = sink.log_listener() else {
                    buffer.extend(batch.drain(..));
                    continue;
                };
                buffer.extend(batch.iter().cloned());
                listener
            };
            listener.emit_log_batch(&batch);
            batch.clear();
        }
    }

    /// Emits a structured log event into the supervisor pipeline.
    pub fn log(&self, level: &str, message: &str) {
        self.file_logger.write_entry(level, message);

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let entry = LogEntry {
            timestamp: now,
            level: level.to_string(),
            message: bounded_message(message),
            sequence: None,
        };

        let _ = self.log_tx.try_send(LogCommand::Line(entry));
    }

    /// Opens the logs folder in Windows Explorer. Returns the opened path
    /// so the UI can surface it on failure instead of failing silently.
    pub fn open_logs_folder(&self) -> Result<std::path::PathBuf, String> {
        self.file_logger.open_in_explorer()
    }

    /// Retrieves the absolute file path to the active log file.
    pub fn get_log_file_path(&self) -> String {
        self.file_logger.get_log_file_path().to_string_lossy().to_string()
    }

    /// Retrieves current operational status.
    pub fn get_status(&self) -> SupervisorStatus {
        // Keep a Running snapshot on the same child through the liveness
        // check. A switch must publish Starting before replacing the child.
        let state_guard = self.state.read();
        let state = *state_guard;
        let pid = *self.active_pid.read();
        let active_strategy = self.active_strategy.read().clone();
        let active_custom_args = self.active_custom_args.load(Ordering::SeqCst);
        let capture_state = (cfg!(windows) && state == SupervisorState::Running)
            .then(|| self.capture_signal.read().state(self.active_child.lock().as_mut()));
        drop(state_guard);
        let active_transport = self.active_transport.read().clone();
        let binary_path = self.binary_path.read().clone();
        let uptime_secs = self
            .start_time
            .read()
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        let total_logs_buffered = self.ring_buffer.lock().len();
        let last_engine_error = self.last_engine_error.read().clone();

        // Configured mode is always live from settings; the applied side
        // is meaningful only while an engine runs. A stopped engine
        // enforces nothing, whatever the last launch did.
        let app_split_configured_mode = Some(
            format!(
                "{:?}",
                crate::platform::settings::settings_snapshot().app_split_mode
            )
            .to_lowercase(),
        );
        let (app_split_applied_mode, app_split_enforced, app_split_not_enforced_reason) =
            if state == SupervisorState::Running {
                let launch = self.app_split_launch.read().clone();
                (
                    launch.applied_mode,
                    launch.enforced,
                    launch.reason,
                )
            } else if app_split_configured_mode.as_deref() == Some("disabled") {
                (None, false, Some("disabled".to_string()))
            } else {
                (None, false, Some("not_running".to_string()))
            };

        // Same gating as the app split applied side: the tunnel mode a
        // launch was built with is meaningful only while that engine
        // runs; a stopped engine applies no mode at all.
        let split_tunnel_applied_mode = if state == SupervisorState::Running {
            self.split_tunnel_launch.read().clone()
        } else {
            None
        };

        SupervisorStatus {
            state,
            pid,
            capture_state,
            active_strategy,
            active_custom_args,
            active_transport,
            binary_path,
            uptime_secs,
            total_logs_buffered,
            last_engine_error,
            app_split_configured_mode,
            app_split_applied_mode,
            app_split_enforced,
            app_split_not_enforced_reason,
            split_tunnel_applied_mode,
        }
    }

    /// Clone only the requested tail, in chronological order.
    pub fn recent_logs(&self, limit: usize) -> Vec<LogEntry> {
        let buffer = self.ring_buffer.lock();
        buffer.range(buffer.len().saturating_sub(limit)..).cloned().collect()
    }

    /// Clears the log ring buffer.
    pub async fn clear_logs(&self) -> Result<u64, String> {
        let (done, cleared) = oneshot::channel();
        self.log_tx.send(LogCommand::Clear(done)).await.map_err(|_| "log worker stopped")?;
        cleared.await.map_err(|_| "log worker stopped".to_owned())
    }

    /// User-initiated start (UI, tray, autostart). Bumps the generation and
    /// runs the shared start sequence; a real (non-no-op) start re-arms the
    /// one-shot recovery, a no-op start does not.
    pub async fn start(
        self: Arc<Self>,
        strategy_id: Option<String>,
        custom_args: Option<Vec<String>>,
    ) -> Result<(), ProcessError> {
        self.request_start(strategy_id, custom_args, StartMode::User).await
    }

    pub async fn start_probe(self: Arc<Self>, id: String) -> Result<(), ProcessError> {
        self.request_start(Some(id), None, StartMode::Probe).await
    }

    async fn request_start(
        self: Arc<Self>,
        strategy_id: Option<String>,
        custom_args: Option<Vec<String>>,
        mode: StartMode,
    ) -> Result<(), ProcessError> {
        let generation = {
            let mut current = self.generation.write();
            *current += 1;
            *current
        };
        // The recovery worker is spawned once, on the first user start. It
        // owns the restart path so the monitor never awaits a restart itself.
        if !self
            .recovery_worker_started
            .swap(true, Ordering::SeqCst)
        {
            if let Some(rx) = self.recovery_rx.lock().take() {
                // The supervisor owns the sender. Holding it across recv would
                // keep both ends of the channel alive after migration to svc.
                let owner = Arc::downgrade(&self);
                tokio::spawn(async move {
                    let mut rx = rx;
                    while let Some((generation, strategy_id, custom_args)) =
                        rx.recv().await
                    {
                        let Some(worker) = owner.upgrade() else { break };
                        // Hold the lifecycle lock for the whole cleanup and
                        // restart: a user start/stop can only bump the
                        // generation (before blocking on this lock) or run
                        // after we release it, so it can never spawn an engine
                        // that our stray-kill would then destroy. Without the
                        // lock, the checks below race user starts: the kill
                        // runs after the first check but before the second,
                        // and would kill a freshly spawned engine.
                        let guard = worker.lifecycle.lock().await;
                        if *worker.generation.read() != generation {
                            continue;
                        }
                        if *worker.state.read() != SupervisorState::Stopped {
                            continue;
                        }
                        worker.log(
                            "info",
                            "WinDivert conflict detected: cleaning up stray engines and retrying once...",
                        );
                        // No supervised child can exist here: state is Stopped
                        // under the lock, and every spawn stores its child
                        // under this same lock, so exclude=None is safe.
                        let _ = kill_stray_winws2_processes(None);
                        let _ = cleanup_windivert_driver().await;
                        if *worker.generation.read() != generation {
                            continue;
                        }
                        if *worker.state.read() != SupervisorState::Stopped {
                            continue;
                        }
                        if let Err(e) = worker
                            .clone()
                            .start_locked(strategy_id, custom_args, StartMode::Recovery, generation, &guard)
                            .await
                        {
                            worker.log(
                                "error",
                                &format!("WinDivert recovery restart failed: {}", e),
                            );
                            // The restart itself failed (spawn, binaries,
                            // transport): no child exists to die and set the
                            // error, so set it here or the UI would silently
                            // fall back to stopped with no explanation. The
                            // retry ran in the WinDivert-conflict context, so
                            // this code is the honest label for it.
                            *worker.last_engine_error.write() =
                                Some("windivert_conflict".to_string());
                        }
                    }
                });
            }
        }
        let guard = self.lifecycle.lock().await;
        self.clone().start_locked(strategy_id, custom_args, mode, generation, &guard)
            .await
    }

    /// Start body, run with the lifecycle lock already held (see request_start).
    /// Must never acquire the lifecycle lock itself.
    async fn start_locked(
        self: Arc<Self>,
        strategy_id: Option<String>,
        custom_args: Option<Vec<String>>,
        mode: StartMode,
        _launch_generation: u64,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), ProcessError> {
        // SECURITY (M-1): fail-closed privilege gate lives INSIDE the start
        // path, not only in the IPC command. The tray "Включить обход" item and
        // the --autostart path call start() directly; without this gate the engine
        // would start half-broken (WinDivert fails without admin rights) and
        // the UI would never show the admin prompt. On Windows the error string
        // keeps the ADMIN_REQUIRED prefix so the frontend opens the admin gate
        // modal. On Linux the GUI is unprivileged by design and the engine
        // lives in zapret2-svc, so this gate only fires when the attach probe
        // failed and the backend stayed Local: the message says that, and the
        // error carries SVC_UNREACHABLE (no admin modal on Linux, issue #9).
        if !crate::platform::privileges::is_elevated().unwrap_or(false) {
            #[cfg(target_os = "linux")]
            {
                self.log(
                    "error",
                    "Запуск движка пропущен: интерфейс не подключился к службе zapret2-svc",
                );
                return Err(ProcessError::SvcUnreachable);
            }
            #[cfg(not(target_os = "linux"))]
            {
                self.log(
                    "error",
                    "Запуск движка требует прав администратора — пропуск запуска",
                );
                return Err(ProcessError::NotElevated);
            }
        }

        // Fail loudly on an explicitly requested but unknown strategy id.
        // Previously an unknown id silently fell through to flowseal-alt
        // in the resolution below, so a typo or a stale selection started
        // a different strategy than the user asked for, and even overwrote
        // last_strategy_id with it. This check runs before any state
        // mutation, so a rejected start leaves a running engine untouched.
        // The None path (tray/autostart/first run) keeps its compatibility
        // fallback below, with logging.
        let strategies = discover_strategies()?;
        if let Some(ref id) = strategy_id {
            if !strategies.iter().any(|s| &s.id == id) {
                let msg = format!("Неизвестная стратегия: {}", id);
                self.log(
                    "error",
                    &format!("{} — запуск отменён, другая стратегия не подменялась", msg),
                );
                return Err(ProcessError::InvalidStrategy(msg));
            }
        }

        // Support seamless strategy switching or fresh start
        {
            let mut state = self.state.write();
            if *state == SupervisorState::Starting || *state == SupervisorState::Stopping {
                return Ok(());
            }
            if *state == SupervisorState::Running {
                let active = self.active_strategy.read().clone();
                let requested = strategy_id.clone().or_else(|| {
                    crate::platform::settings::settings_snapshot().last_strategy_id.clone()
                }).unwrap_or_else(|| "flowseal-alt".into());
                if active.as_deref() == Some(&requested) && custom_args.is_none()
                    && !self.active_custom_args.load(Ordering::SeqCst) {
                    // The user can explicitly select the currently probed preset.
                    drop(state);
                    if mode == StartMode::User {
                        self.remember_strategy(requested);
                    }
                    return Ok(());
                }
                *state = SupervisorState::Starting;
            } else {
                *state = SupervisorState::Starting;
            }
        }

        // A real (non-no-op) attempt supersedes any previous launch:
        // forget the old custom-args flag now, so a failed attempt
        // cannot keep advertising a custom run. It is set again on
        // successful spawn below, from custom_args.is_some().
        *self.last_engine_error.write() = None;
        *self.last_start_params.write() = (strategy_id.clone(), custom_args.clone());
        self.active_custom_args.store(false, Ordering::SeqCst);
        let is_custom_args = custom_args.is_some();

        // A real start attempt (not a no-op early return above) re-arms the
        // one-shot WinDivert recovery allowance, and only for user starts.
        if mode != StartMode::Recovery {
            self.windivert_recovery_done
                .store(false, Ordering::SeqCst);
        }

        // If another child process is active, stop it cleanly before spawning the new strategy
        let old_pid_opt = *self.active_pid.read();
        let maybe_child = self.active_child.lock().take();
        // Linux: remember whether the switch above actually took (and
        // stops below) a previous engine. Its monitor task exits
        // silently once the child is taken, so if this start then
        // fails before the nftables apply step further down, nobody
        // else removes the old launch's rules — the early error paths
        // below do it when this is set.
        #[cfg(target_os = "linux")]
        let stopped_previous_engine = maybe_child.is_some();
        if let Some(mut old_child) = maybe_child {
            if let Some(old_pid) = old_pid_opt {
                self.log("info", &format!("Switching config: stopping previous engine (PID {})", old_pid));
                let _ = stop_winws2_gracefully(&mut old_child, &self.job_object).await;
            }
        }

        self.emit_state_change(SupervisorState::Starting);
        self.log("info", "Initiating zapret background supervisor...");

        // 1. Resolve binaries
        let binaries = match resolve_binaries() {
            Ok(b) => b,
            Err(e) => {
                self.log("error", &format!("Binary discovery failure: {}", e));
                #[cfg(target_os = "linux")]
                if stopped_previous_engine {
                    let _ = crate::platform::nftables::remove_rules();
                }
                *self.state.write() = SupervisorState::Error;
                self.emit_state_change(SupervisorState::Error);
                return Err(e);
            }
        };

        // 1b. The stock and hidden drivers share the `\\.\WinDivert`
        // device name, so the idle one's service must not stay loaded —
        // otherwise the second driver fails to create its device object
        // (bol-van's windivert-hide README says the same: stop the
        // original service first). Best-effort: a service that is not
        // running simply reports false, and a stop failure is logged,
        // not fatal. After the stop signal, poll until the service is
        // actually gone (same 20x100ms pattern as the repair): spawning
        // winws2 while the other driver is still unloading could fail
        // with the exit-177 signature, or worse, open the device
        // object still owned by the other driver.
        #[cfg(target_os = "windows")]
        {
            let idle_service =
                crate::platform::windivert_common::driver_service_name(!binaries.monkey_mode);
            if crate::platform::conflicts::stop_service_native(idle_service) {
                for _ in 0..20 {
                    if !crate::platform::conflicts::is_service_running(idle_service) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                if crate::platform::conflicts::is_service_running(idle_service) {
                    self.log(
                        "warn",
                        &format!(
                            "Idle {} driver service did not stop within 2s; engine start may fail",
                            idle_service
                        ),
                    );
                } else {
                    self.log(
                        "info",
                        &format!("Stopped idle {} driver service", idle_service),
                    );
                }
            }
        }

        // Determine target strategy & engine
        let target_strat = if let Some(ref id) = strategy_id {
            strategies.iter().find(|s| &s.id == id).cloned()
        } else {
            // Compatibility: no explicit id (tray/autostart/first run). A
            // stale stored last_strategy_id (deleted custom profile,
            // retired preset) still falls back to the default, but loudly:
            // this is the only substitution left, and it is logged both
            // to stderr and to the engine log.
            let last_id = crate::platform::settings::settings_snapshot().last_strategy_id.clone();
            let from_last = last_id
                .as_ref()
                .and_then(|lid| strategies.iter().find(|s| s.id == *lid).cloned());
            if let (Some(lid), None) = (&last_id, &from_last) {
                eprintln!(
                    "start: stored last_strategy_id '{}' is no longer known, falling back to default",
                    lid
                );
                self.log(
                    "info",
                    &format!(
                        "Сохранённая стратегия '{}' больше недоступна, запуск по умолчанию",
                        lid
                    ),
                );
            }
            from_last
                .or_else(|| strategies.iter().find(|s| s.id == "flowseal-alt").cloned())
                .or_else(|| strategies.first().cloned())
        };

        // Never silently substitute another preset for an explicit id.
        if strategy_id.is_some() && target_strat.is_none() {
            #[cfg(target_os = "linux")]
            if stopped_previous_engine {
                let _ = crate::platform::nftables::remove_rules();
            }
            return Err(ProcessError::InvalidStrategy(format!(
                "Неизвестная стратегия: {}",
                strategy_id.as_deref().unwrap_or_default()
            )));
        }

        let active_id = target_strat
            .as_ref()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "flowseal-alt".into());

        let use_winws1 = target_strat.as_ref().map_or(false, |s| s.engine == "winws");
        let mut target_exe = if use_winws1 {
            if let Some(ref w1) = binaries.winws_exe {
                w1.clone()
            } else {
                binaries.bin_dir.join("winws.exe")
            }
        } else {
            binaries.winws2_exe.clone()
        };

        // Linux: Flowseal strategies are winws argument lists built
        // entirely on --dpi-desync-*, and the pinned Linux engine
        // (nfqws2 v1.0.7) accepts none of them — its desync is
        // Lua-only, verified against the binary's own --help and
        // --dry-run ("unrecognized option: dpi-desync"). There is no
        // honest way to run them here, so refuse with the reason
        // instead of spawning an engine that dies on its first
        // argument and looks like a random crash.
        #[cfg(target_os = "linux")]
        if use_winws1 {
            let msg = format!(
                "Стратегия '{}' — пресет Flowseal для winws (--dpi-desync), а движок Linux (nfqws2) эти флаги не поддерживает: desync у него только через Lua. Выберите Lua-стратегию zapret2.",
                active_id
            );
            self.log("error", &msg);
            if stopped_previous_engine {
                let _ = crate::platform::nftables::remove_rules();
            }
            *self.state.write() = SupervisorState::Error;
            self.emit_state_change(SupervisorState::Error);
            return Err(ProcessError::EngineUnavailable(msg));
        }

        // App split binary selection. The split build is a winws2 fork, so
        // it can only replace winws2.exe: Flowseal strategies run on
        // winws.exe, whose flag set (--dpi-desync-*) winws2.exe does not
        // even accept, and a missing split binary is a normal pre-fork
        // state, not a start failure. Every branch is logged, so the
        // engine log alone explains which binary runs and why.
        let split_settings = crate::platform::settings::settings_snapshot();
        let split_mode_str = format!("{:?}", split_settings.app_split_mode).to_lowercase();
        let mut split_launch = AppSplitLaunchState {
            applied_mode: None,
            enforced: false,
            reason: Some("disabled".to_string()),
        };
        if split_settings.app_split_mode == crate::platform::settings::AppSplitMode::Disabled {
            self.log(
                "info",
                "App split disabled: running the standard engine binary",
            );
        } else if use_winws1 {
            // Flowseal keeps winws.exe; split is honestly not applied.
            split_launch.reason = Some("flowseal".to_string());
            self.log(
                "info",
                &format!(
                    "App split '{}' configured but strategy '{}' is Flowseal (winws): split does not apply to winws.exe, keeping the standard binary",
                    split_mode_str, active_id
                ),
            );
        } else if let Some(ref split_exe) = binaries.winws2_split_exe {
            target_exe = split_exe.clone();
            split_launch = AppSplitLaunchState {
                applied_mode: Some(split_mode_str.clone()),
                enforced: true,
                reason: None,
            };
            self.log(
                "info",
                &format!(
                    "App split '{}' enforced: using winws2-split.exe for strategy '{}' ({} app paths)",
                    split_mode_str,
                    active_id,
                    split_settings.app_split_list.len().min(100)
                ),
            );
        } else {
            // Fork binary absent: fall back to the plain engine rather
            // than failing the start the user asked for. On Windows the
            // fork build may simply not be installed yet; on Linux it
            // can never exist (winws2-split is a Windows build), so the
            // log says exactly that instead of "not installed yet".
            // The status reason code stays "binary_missing" on both:
            // it is part of the fixed UI vocabulary.
            split_launch.reason = Some("binary_missing".to_string());
            #[cfg(windows)]
            self.log(
                "info",
                &format!(
                    "App split '{}' configured but winws2-split.exe is not installed yet: falling back to winws2.exe without app split",
                    split_mode_str
                ),
            );
            #[cfg(target_os = "linux")]
            self.log(
                "info",
                &format!(
                    "App split '{}' configured but per-app split is not available on Linux (winws2-split is a Windows build of the fork): running nfqws2 without app split",
                    split_mode_str
                ),
            );
        }
        *self.app_split_launch.write() = split_launch;

        // Split tunnel mode of this launch. The mode is consumed by
        // exactly two argument builders: Flowseal (branch 1) and the
        // discovered-Lua presets (branch 4). The flagship's argument
        // list is fixed and ignores the mode, and a custom profile (or
        // a one-off custom_args launch) runs caller-supplied arguments:
        // for those the honest applied value is None, matching the UI
        // scope note. Written here, before build_arguments, from the
        // same fresh settings the builders will read.
        let tunnel_applied = if is_custom_args
            || active_id == "zapret2-ru-ultimate"
            || crate::engine::imported_strategies::is_imported(&active_id)
            || target_strat
                .as_ref()
                .map_or(false, |s| s.category == "custom")
        {
            None
        } else {
            Some(Self::split_tunnel_mode_str(split_settings.split_tunnel_mode).to_string())
        };
        *self.split_tunnel_launch.write() = tunnel_applied;

        *self.binary_path.write() = Some(target_exe.to_string_lossy().to_string());
        self.log(
            "info",
            &format!(
                "Using bypass engine: {} [{}]",
                target_exe.file_name().unwrap_or_default().to_string_lossy(),
                active_id
            ),
        );

        // 2. Fast pre-launch setup: enable TCP timestamps asynchronously without blocking.
        //    Windows-only: netsh is the Windows TCP-stack knob, and winws.exe
        //    (use_winws1) is itself a Windows engine — Linux defaults TCP
        //    timestamps on and nfqws2 needs no equivalent tweak.
        #[cfg(windows)]
        if use_winws1 {
            tokio::spawn(async {
                let _ = tokio::process::Command::new(crate::platform::system32("netsh.exe"))
                    .args(["interface", "tcp", "set", "global", "timestamps=enabled"])
                    .creation_flags(0x08000000)
                    .output()
                    .await;
            });
        }

        // 3. Assemble command-line arguments (reset state on failure: the engine
        // is not Starting anymore, it failed to start)
        let args = match self.build_arguments(&binaries, &active_id, custom_args, &strategies, &split_settings) {
            Ok(args) => args,
            Err(e) => {
                self.log("error", &format!("Failed to build engine arguments: {}", e));
                #[cfg(target_os = "linux")]
                if stopped_previous_engine {
                    let _ = crate::platform::nftables::remove_rules();
                }
                *self.state.write() = SupervisorState::Error;
                self.emit_state_change(SupervisorState::Error);
                return Err(e);
            }
        };

        // 3b. Apply the active camouflage transport (if any) on top of the
        // strategy arguments. Transports never change which strategy was
        // selected — they only transform the final argument list, and they
        // fail closed with an explicit reason instead of silently doing nothing.
        let (args, applied_transport) = match crate::engine::transport::apply_active_transport(args) {
            Ok(result) => result,
            Err(e) => {
                self.log("error", &format!("Transport refused engine start: {}", e));
                #[cfg(target_os = "linux")]
                if stopped_previous_engine {
                    let _ = crate::platform::nftables::remove_rules();
                }
                *self.state.write() = SupervisorState::Error;
                self.emit_state_change(SupervisorState::Error);
                return Err(e.into());
            }
        };
        if let Some(ref transport_id) = applied_transport {
            self.log(
                "info",
                &format!("Camouflage transport '{}' applied to launch arguments", transport_id),
            );
        }
        *self.active_transport.write() = applied_transport;

        // App split arguments for winws2-split.exe only (interface fixed
        // with the fork side). Appended after the transport transform and
        // before spawn. The parameters log below shows the launch line
        // with app-split paths masked (see below), never the real paths.
        // The supervisor's own PID is excluded so the tgproxy
        // bridge traffic (which runs inside this process) is not split.
        // The 100-entry cap mirrors set_app_split_config; the take() here
        // is a second line of defence against direct settings edits.
        let mut args = args;
        let split_launch_snapshot = self.app_split_launch.read().clone();
        if split_launch_snapshot.enforced {
            // Paths and the PID exclusion ride only with --app-split-mode:
            // enforced == true with applied_mode == None must never send
            // bare paths to the engine (unreachable today, but the two
            // constructors could drift apart).
            if let Some(ref applied) = split_launch_snapshot.applied_mode {
                args.push(format!("--app-split-mode={}", applied));
                for path in split_settings.app_split_list.iter().take(100) {
                    args.push(format!("--app-split-path={}", path));
                }
                args.push(format!(
                    "--app-split-exclude-pid={}",
                    std::process::id()
                ));
            }
        }

        // Linux: translate the Windows root capture into NFQUEUE +
        // nftables before spawning (and before the parameter log below,
        // so the log shows the command line nfqws2 actually receives).
        // nfqws2 rejects every --wf-* argument, so the list is
        // rewritten — root filters out, --qnum in — and the exact port
        // sets those filters carried become queue rules in our own
        // nftables table. Installing the rules is part of the start:
        // if nft refuses them, the engine must not run capturing only
        // half the intended traffic, so the start fails with the
        // reason. Between here and the spawn there is no other early
        // return, so installed rules can only outlive this start via
        // the spawn-failure path, which removes them (see below).
        #[cfg(target_os = "linux")]
        let args = {
            let rewritten = crate::platform::nftables::rewrite_args_for_nfqws2(args);
            if rewritten.port_sets.is_empty() {
                self.log(
                    "info",
                    "Linux: в аргументах нет корневых --wf-фильтров, правила nftables не устанавливаются (перехватывать нечего)",
                );
            }
            if let Err(e) = crate::platform::nftables::apply_rules(
                &rewritten.port_sets,
                rewritten.queue_num,
            ) {
                let msg = format!(
                    "Не удалось установить правила nftables для движка: {}",
                    e
                );
                self.log("error", &msg);
                *self.state.write() = SupervisorState::Error;
                self.emit_state_change(SupervisorState::Error);
                return Err(ProcessError::EngineUnavailable(msg));
            }
            if !rewritten.port_sets.is_empty() {
                self.log(
                    "info",
                    &format!(
                        "Linux: перехват через NFQUEUE {}, правила nftables установлены (таблица inet zapret2)",
                        rewritten.queue_num
                    ),
                );
            }
            rewritten.args
        };

        // Log the launch line with app-split paths masked: full paths
        // (including the user profile directory) must not land in engine
        // logs, matching the C-side no-paths policy. Only the mode and
        // the path count are printed; the arguments passed to the engine
        // above are unchanged.
        let split_path_count = args
            .iter()
            .filter(|a| a.starts_with("--app-split-path="))
            .count();
        let masked_args: Vec<&str> = args
            .iter()
            .filter(|a| !a.starts_with("--app-split-path="))
            .map(|s| s.as_str())
            .collect();
        self.log(
            "info",
            &format!(
                "Bypass parameters: {}{}",
                masked_args.join(" "),
                if split_path_count > 0 {
                    format!(" [--app-split-path: {} path(s) hidden]", split_path_count)
                } else {
                    String::new()
                }
            ),
        );

        // 4. Fast spawn process in isolated process group and bind to Job Object
        let proc_attempt = spawn_process(
            &target_exe,
            &binaries.bin_dir,
            &args,
            self.job_object.clone(),
        );

        let process = match proc_attempt {
            Ok(proc) => proc,
            Err(first_err) => {
                // If initial spawn failed (e.g. driver contention), perform cleanup and retry once
                self.log(
                    "warn",
                    &format!("Direct launch encountered contention ({}), executing driver cleanup retry...", first_err),
                );
                let _ = kill_stray_winws2_processes(None);
                let _ = cleanup_windivert_driver().await;

                match spawn_process(
                    &target_exe,
                    &binaries.bin_dir,
                    &args,
                    self.job_object.clone(),
                ) {
                    Ok(proc) => proc,
                    Err(e) => {
                        self.log("error", &format!("Failed to spawn {}: {}", target_exe.display(), e));
                        // Linux: the engine never came up, so the
                        // nftables queue rules installed for it above
                        // must not outlive the failed start.
                        #[cfg(target_os = "linux")]
                        {
                            let _ = crate::platform::nftables::remove_rules();
                        }
                        *self.state.write() = SupervisorState::Error;
                        self.emit_state_change(SupervisorState::Error);
                        return Err(e);
                    }
                }
            }
        };

        let launch = Launch::from(process);
        #[cfg(windows)]
        let launch = match launch.initialize(|| {
            let generation = self.generation.read();
            if *generation != _launch_generation {
                return Err(ProcessError::LaunchSuperseded);
            }
            spawn_process(&target_exe, &binaries.bin_dir, &args, self.job_object.clone()).map(Launch::from)
        }, |message| self.log("warn", message)).await {
            Ok(launch) => launch,
            Err(error) => {
                self.log("error", &format!("Engine initialization failed: {error}"));
                *self.active_pid.write() = None;
                *self.active_strategy.write() = None;
                *self.start_time.write() = None;
                *self.active_transport.write() = None;
                *self.binary_path.write() = None;
                *self.app_split_launch.write() = AppSplitLaunchState::default();
                *self.split_tunnel_launch.write() = None;
                if matches!(error, ProcessError::DllInitFailed) {
                    *self.last_engine_error.write() = Some("engine_dll_init_failed".into());
                }
                *self.state.write() = SupervisorState::Error;
                self.emit_state_change(SupervisorState::Error);
                return Err(error);
            }
        };
        let Launch { child, pid, stdout, stderr } = launch;

        // Store the child BEFORE announcing Running: otherwise a concurrent stop()
        // could observe Running with no child stored yet and leave winws running
        // while the UI reports "stopped".
        // Never reuse a signal: a previous child's pipes can still be draining.
        let capture = CaptureSignal::default();
        *self.capture_signal.write() = capture.clone();
        *self.active_child.lock() = Some(child);
        *self.active_pid.write() = Some(pid);
        *self.active_strategy.write() = Some(active_id.clone());
        self.active_custom_args
            .store(is_custom_args, Ordering::SeqCst);
        *self.start_time.write() = Some(Instant::now());
        *self.state.write() = SupervisorState::Running;

        self.emit_state_change(SupervisorState::Running);
        self.log(
            "info",
            &format!("Bypass service active (PID: {}) assigned to Windows Job Object", pid),
        );

        // 5. Spawn asynchronous log readers
        let log_tx_stdout = self.log_tx.clone();
        let file_logger_stdout = self.file_logger.clone();
        if let Some(mut reader) = stdout {
            let capture = capture.clone();
            tokio::spawn(async move {
                let mut scratch = Vec::new();
                while let Ok(Some(line)) = read_engine_line(&mut reader, &mut scratch).await {
                    capture.observe(&line);
                    file_logger_stdout.write_entry("ENGINE", &line);
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let _ = log_tx_stdout.try_send(LogCommand::Line(LogEntry {
                        timestamp: now,
                        level: "stdout".into(),
                        message: line,
                        sequence: None,
                    }));
                }
            });
        }

        let log_tx_stderr = self.log_tx.clone();
        let file_logger_stderr = self.file_logger.clone();
        // Late stderr from a terminated child must never affect its successor.
        let open_error = Arc::new(AtomicBool::new(false));
        let in_use_error = Arc::new(AtomicBool::new(false));
        let windivert_open_error = open_error.clone();
        let windivert_in_use_error = in_use_error.clone();
        if let Some(mut reader) = stderr {
            tokio::spawn(async move {
                let mut scratch = Vec::new();
                while let Ok(Some(line)) = read_engine_line(&mut reader, &mut scratch).await {
                    capture.observe(&line);
                    // WinDivert open-filter failure: the driver could not be
                    // opened (held by another bypass tool, or its service
                    // registration is broken). The monitor task pairs this
                    // flag with the exit code to tell the two modes apart.
                    // The FWP_E_IN_USE variant (registration blocked, e.g.
                    // by a game's anti-cheat) is stored first, so a monitor
                    // that sees the open-error flag also sees this one.
                    let lowered = line.to_lowercase();
                    if is_windivert_in_use_line(&lowered) {
                        windivert_in_use_error.store(true, Ordering::SeqCst);
                    }
                    if lowered.contains("windivert")
                        && lowered.contains("error opening filter")
                    {
                        windivert_open_error.store(true, Ordering::SeqCst);
                    }
                    file_logger_stderr.write_entry("STDERR", &line);
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let _ = log_tx_stderr.try_send(LogCommand::Line(LogEntry {
                        timestamp: now,
                        level: "stderr".into(),
                        message: line,
                        sequence: None,
                    }));
                }
            });
        }

        // 6. Spawn monitor task for process exit (reads the child via active_child)
        let launch_id = self.launch_id.fetch_add(1, Ordering::SeqCst) + 1;
        #[cfg(all(windows, feature = "native-stop"))]
        self.native_user_launch.store(mode == StartMode::User && !is_custom_args, Ordering::SeqCst);
        #[cfg(target_os = "windows")]
        let monkey_mode = binaries.monkey_mode;
        let supervisor_clone = self.clone();
        tokio::spawn(async move {
            // The guard must not live across any await below: it is not Send,
            // so exit handling runs after the loop, outside the guard's scope.
            let _exit_guard;
            let exited_status;
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let guard = supervisor_clone.lifecycle.lock().await;
                if supervisor_clone.launch_id.load(Ordering::SeqCst) != launch_id {
                    return;
                }
                let mut child_guard = supervisor_clone.active_child.lock();
                if let Some(child) = child_guard.as_mut() {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            supervisor_clone.log(
                                "info",
                                &format!("Bypass process (PID {}) terminated with status: {}", pid, status),
                            );
                            *child_guard = None;
                            drop(child_guard);
                            _exit_guard = guard;
                            exited_status = Some(status);
                            break;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            supervisor_clone.log("error", &format!("Error checking process status: {}", e));
                            // Keep ownership so stop() can still terminate the child.
                            continue;
                        }
                    }
                } else {
                    return;
                }
            }

            if let Some(status) = exited_status {
                {
                    let mut state = supervisor_clone.state.write();
                    if *state == SupervisorState::Running || *state == SupervisorState::Stopping {
                        *state = SupervisorState::Stopped;
                    }
                    *supervisor_clone.active_pid.write() = None;
                    *supervisor_clone.start_time.write() = None;
                    // The engine is gone — drop stale strategy/binary or the UI
                    // would keep advertising a configuration that no longer runs.
                    *supervisor_clone.active_strategy.write() = None;
                    supervisor_clone
                        .active_custom_args
                        .store(false, Ordering::SeqCst);
                    *supervisor_clone.active_transport.write() = None;
                    *supervisor_clone.binary_path.write() = None;
                    *supervisor_clone.app_split_launch.write() =
                        AppSplitLaunchState::default();
                    *supervisor_clone.split_tunnel_launch.write() = None;
                }

                // Capture the generation and params BEFORE the grace poll: a
                // user stop/start during the poll must cancel recovery, and
                // reading them after the poll would see the new generation
                // and mistake it for the one this death belongs to.
                let generation_before = *supervisor_clone.generation.read();
                let (strategy_id, custom_args) =
                    supervisor_clone.last_start_params.read().clone();

                // WinDivert open-filter failure: the stderr signature plus the
                // exit code tells the two failure modes apart.
                // - Exit 10: the driver is held by another bypass tool (or
                //   left stale); one recovery restart may shake it loose.
                //   The FWP_E_IN_USE variant (stderr carries the
                //   "referenced by other objects" text) is different: the
                //   driver loaded, but a running game's anti-cheat blocks
                //   its WFP registration, and retrying cannot help.
                // - Other codes (including 177) need a service check before
                //   offering repair. The signature alone is inconclusive.
                // The stderr reader drains the pipes asynchronously, so give
                // it a short grace period before deciding. The flag is
                // usually already set by the time the monitor notices the
                // exit, so check it once for free before polling — the poll
                // itself only runs for the known codes (10/177).
                let mut windivert_signature = open_error.load(Ordering::SeqCst);
                if !windivert_signature
                    && (status.code() == Some(10) || status.code() == Some(177))
                {
                    for _ in 0..10 {
                        if open_error.load(Ordering::SeqCst) {
                            windivert_signature = true;
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
                let superseded =
                    *supervisor_clone.generation.read() != generation_before;
                let mut recovery_requested = false;
                // Only present repair for the two conditions the repair command supports.
                if windivert_signature
                    && status.code().is_some_and(|c| c != 10)
                    && !superseded
                {
                    #[cfg(target_os = "windows")]
                    let repairable = matches!(
                        crate::platform::windivert::check_windivert_driver_with_mode(monkey_mode).state.as_str(),
                        "service_disabled" | "stale_path"
                    );
                    #[cfg(not(target_os = "windows"))]
                    let repairable = false;
                    *supervisor_clone.last_engine_error.write() = Some(if repairable {
                        "windivert_driver_broken"
                    } else { "windivert_open_failed" }.to_string());
                    supervisor_clone.log(
                        "error",
                        &format!(
                            "WinDivert filter open failed (exit code {}, repairable registration: {})",
                            status.code().unwrap_or(-1), repairable,
                        ),
                    );
                }
                if windivert_signature && status.code() == Some(10) && !superseded {
                    if in_use_error.load(Ordering::SeqCst) {
                        // FWP_E_IN_USE: the driver loaded, but registering
                        // its WFP callouts was refused - the known blocker
                        // is a running game's anti-cheat. A recovery
                        // restart cannot help while it stays active, so
                        // surface the honest banner at once.
                        *supervisor_clone.last_engine_error.write() =
                            Some("windivert_in_use".to_string());
                        supervisor_clone.log(
                            "error",
                            "WinDivert filter open failed (exit code 10): the driver registration is blocked (FWP_E_IN_USE), likely by a running game's anti-cheat.",
                        );
                    } else if !supervisor_clone
                        .windivert_recovery_done
                        .swap(true, Ordering::SeqCst)
                    {
                        supervisor_clone.log(
                            "info",
                            "WinDivert conflict detected: scheduling one recovery attempt...",
                        );
                        let _ = supervisor_clone.recovery_tx.send((
                            generation_before,
                            strategy_id,
                            custom_args,
                        ));
                        recovery_requested = true;
                    } else {
                        // Second failure with the same conflict: recovery was
                        // already spent, so the banner text ("already tried
                        // once") is true from the moment it appears.
                        *supervisor_clone.last_engine_error.write() =
                            Some("windivert_conflict".to_string());
                        supervisor_clone.log(
                            "error",
                            "WinDivert filter open failed (exit code 10): the driver is held by another bypass tool or left in a stale state.",
                        );
                    }
                }

                // Linux: the engine died on its own, so the nftables
                // queue rules installed for it are removed here. When
                // the death was superseded, a newer start already owns
                // the table (its apply deleted and recreated it) and
                // must not lose it; a scheduled recovery restart
                // manages the table itself. The generation is rechecked
                // immediately before the removal as well: a start that
                // began after the `superseded` snapshot above (during
                // the grace poll or the recovery dispatch) may already
                // have installed its own fresh table, and removing the
                // rules now would strip capture from that engine.
                #[cfg(target_os = "linux")]
                if !superseded && !recovery_requested {
                    if *supervisor_clone.generation.read() == generation_before {
                        let _ = crate::platform::nftables::remove_rules();
                    }
                }

                // Finish cleanup before releasing lifecycle to a new launch.
                if !recovery_requested && !superseded {
                    let _ = cleanup_windivert_driver().await;
                }

                // A superseded death must not emit Stopped over a fresh
                // Starting/Running: the new start emits its own events.
                if !superseded {
                    supervisor_clone.emit_state_change(SupervisorState::Stopped);
                }
            }
        });

        // Persist only a successfully spawned profile, after readers and monitor are live.
        if mode == StartMode::User && !is_custom_args {
            self.remember_strategy(active_id);
        }
        Ok(())
    }

    fn remember_strategy(&self, id: String) {
        if crate::platform::settings::settings_snapshot().last_strategy_id.as_deref() != Some(&id) {
            if let Err(error) = crate::platform::settings::update_settings(|s| s.last_strategy_id = Some(id)) {
                self.log("warn", &format!("Could not remember selected strategy: {error}"));
            }
        }
    }

    /// Hold the lifecycle through the service's final update acknowledgement
    /// and exit. A start from another pipe must either win or stay blocked.
    pub(crate) fn reserve_idle_for_update(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let guard = self.lifecycle.try_lock().ok()?;
        if *self.state.read() != SupervisorState::Stopped || self.active_pid.read().is_some()
            || self.active_child.lock().is_some() || self.active_custom_args.load(Ordering::SeqCst)
        {
            return None;
        }
        Some(guard)
    }

    /// Only an ordinary preset launch with a live owned child can be stopped
    /// remotely. A transition, recovery or probe never produces a stop offer.
    #[cfg(all(windows, feature = "native-stop"))]
    pub(crate) fn native_snapshot(&self) -> (SupervisorStatus, Option<(u64, u64)>) {
        let guard = self.lifecycle.try_lock().ok();
        let generation = *self.generation.read();
        let status = self.get_status();
        let eligible = guard.is_some() && self.native_user_launch.load(Ordering::SeqCst)
            && status.state == SupervisorState::Running && !status.active_custom_args
            && status.pid.is_some_and(|pid| pid != 0)
            && status.active_strategy.as_ref().is_some_and(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
            && matches!(status.capture_state, Some(CaptureState::Ready | CaptureState::Pending));
        (status, eligible.then(|| (self.launch_id.load(Ordering::SeqCst), generation)))
    }

    #[cfg(all(test, windows, feature = "native-stop"))]
    pub(crate) fn attach_native_test_child(&self, child: tokio::process::Child) {
        let pid = child.id().unwrap();
        self.job_object.assign_pid(pid).unwrap();
        *self.active_pid.write() = Some(pid);
        *self.active_child.lock() = Some(child);
        *self.active_strategy.write() = Some("test-preset".into());
        self.native_user_launch.store(true, Ordering::SeqCst);
        self.launch_id.store(42, Ordering::SeqCst);
        *self.generation.write() = 7;
        *self.state.write() = SupervisorState::Running;
    }

    #[cfg(all(windows, feature = "native-stop"))]
    pub(crate) async fn stop_native(&self, expected: (u64, u64)) -> Result<bool, ProcessError> {
        let Ok(guard) = self.lifecycle.try_lock() else { return Ok(false) };
        {
            let mut generation = self.generation.write();
            if expected != (self.launch_id.load(Ordering::SeqCst), *generation)
                || !self.native_user_launch.load(Ordering::SeqCst)
                || *self.state.read() != SupervisorState::Running {
                return Ok(false);
            }
            let mut child = self.active_child.lock();
            let Some(child) = child.as_mut() else { return Ok(false) };
            if child.id().is_none() || child.id() != *self.active_pid.read()
                || !matches!(child.try_wait(), Ok(None)) {
                return Ok(false);
            }
            *generation += 1;
        }
        // Keep validation and termination under the same lock. This command
        // may only affect our child/job, never system-wide driver services.
        self.stop_locked(&guard, false).await?;
        Ok(true)
    }

    /// Stops the bypass engine and releases WinDivert.
    pub async fn stop(&self) -> Result<(), ProcessError> {
        // A user stop cancels any pending WinDivert recovery restart and
        // dismisses its banner.
        *self.generation.write() += 1;
        *self.last_engine_error.write() = None;
        // Serialized with start(): either the start fully completed before us
        // or it will run after we finish — never interleaved (see 1.1).
        let guard = self.lifecycle.lock().await;
        self.stop_locked(&guard, true).await
    }

    async fn stop_locked(&self, _guard: &tokio::sync::MutexGuard<'_, ()>, release_driver: bool) -> Result<(), ProcessError> {
        // Re-clear under the lock: a recovery worker finishing its restart
        // attempt while we waited on the lock could have set the error after
        // our pre-lock clear; an explicit stop must always dismiss the banner.
        *self.last_engine_error.write() = None;

        let pid = {
            let mut state = self.state.write();
            if *state == SupervisorState::Stopped || *state == SupervisorState::Stopping {
                return Ok(());
            }
            *state = SupervisorState::Stopping;
            *self.active_pid.read()
        };

        self.emit_state_change(SupervisorState::Stopping);
        self.log("info", "Initiating shutdown of bypass engine...");

        let maybe_child = self.active_child.lock().take();
        let mut child_to_restore = None;
        let stop_result = if let Some(mut child) = maybe_child {
            let result = if let Some(pid_val) = pid {
                self.log("info", &format!("Executing shutdown protocol on PID {}", pid_val));
                stop_winws2_gracefully(&mut child, &self.job_object).await
            } else {
                Ok(())
            };
            if result.is_err() {
                child_to_restore = Some(child);
            }
            result
        } else {
            Ok(())
        };
        if let Some(child) = child_to_restore {
            *self.active_child.lock() = Some(child);
        }
        if let Err(e) = stop_result {
            self.log("error", &format!("Engine shutdown failed: {e}"));
            *self.state.write() = SupervisorState::Error;
            self.emit_state_change(SupervisorState::Error);
            return Err(e);
        }

        // Clean WinDivert only after the engine process has exited.
        if release_driver {
            let _ = cleanup_windivert_driver().await;
        }

        // Linux: remove our nftables table so no queue rules outlive
        // the stopped engine. The rules carry the bypass verdict, so a
        // stale table would not break traffic — but it is our state,
        // and leaving it behind would make the next start's stale
        // cleanup guess whether it is ours.
        #[cfg(target_os = "linux")]
        {
            let _ = crate::platform::nftables::remove_rules();
        }

        // Persist any buffered log data before reporting the stopped state.
        self.file_logger.flush();

        {
            *self.state.write() = SupervisorState::Stopped;
            *self.active_pid.write() = None;
            *self.start_time.write() = None;
            *self.active_strategy.write() = None;
            self.active_custom_args.store(false, Ordering::SeqCst);
            *self.active_transport.write() = None;
            *self.app_split_launch.write() = AppSplitLaunchState::default();
            *self.split_tunnel_launch.write() = None;
        }

        self.emit_state_change(SupervisorState::Stopped);
        self.log("info", "zapret supervisor stopped successfully");

        Ok(())
    }

    /// Comprehensive list of domains for Discord media, gateway, CDNs, and GIF search providers (Tenor, Giphy).
    pub const DISCORD_MEDIA_DOMAINS: &str = "discord.media,gateway.discord.gg,discord.com,discordapp.com,discordapp.net,discordcdn.com,discord.gg,dis.gd,discord.co,discord.app,tenor.com,tenor.co,giphy.com";

    /// Builds Flowseal preset command-line arguments.
    /// Validates a user-supplied port range spec (e.g. `1024-65535`, `80,443`).
    /// Falls back to the safe default on any unexpected characters so arbitrary
    /// settings content can never leak into the winws command line.
    fn sanitize_port_spec(raw: &str) -> String {
        crate::platform::sanitize_port_spec(raw)
    }

    /// True when a winws `--wf-*` port spec (comma-separated ports and
    /// `lo-hi` ranges) covers `port`. Malformed tokens are ignored, not
    /// fatal: the caller only uses this to decide whether to append.
    fn port_spec_covers(spec: &str, port: u16) -> bool {
        spec.split(',').any(|token| {
            let token = token.trim();
            if token.is_empty() {
                return false;
            }
            if let Some((lo, hi)) = token.split_once('-') {
                let (Ok(lo), Ok(hi)) = (
                    lo.trim().parse::<u16>(),
                    hi.trim().parse::<u16>(),
                ) else {
                    return false;
                };
                lo <= port && port <= hi
            } else {
                token.parse::<u16>() == Ok(port)
            }
        })
    }

    /// QUIC→TCP mode (roadmap #2): inject a UDP/443 drop profile so
    /// browsers fall back to TCP/TLS immediately instead of hanging on
    /// provider-mangled QUIC (multi-second timeouts, stalled
    /// handshakes). The drop is the FIRST `--new` profile — winws2
    /// tries profiles in order and the first match wins (per
    /// zapret2's documented profile order; the live smoke test must
    /// confirm this discriminatingly), so it must precede any
    /// `--filter-udp=443` fake block the strategy itself carries.
    /// Pure and unit-tested; `build_arguments` is the only caller.
    ///
    /// Guards (all fail-closed, the strategy launches unchanged):
    /// - no `--lua-init` loading zapret-antidpi.lua: the `drop` desync
    ///   is defined there, so without it the flag would be undefined
    ///   (Flowseal/winws, or a custom profile that never loads the
    ///   library);
    /// - args already contain `--lua-desync=drop`: a custom profile
    ///   that drops already — no double injection;
    /// - no `--filter-` arg at all: no safe insertion point;
    /// - no `--wf-udp`/`--wf-udp-out` flag at all: WinDivert diverts
    ///   no UDP, so the drop would be inert — better to skip it with
    ///   an honest log than to claim a success that never fires.
    ///
    /// The WinDivert filter must also divert UDP/443 or the drop never
    /// sees a packet: every `--wf-udp-out=` (winws2 builders) and
    /// `--wf-udp=` (Flowseal spelling, kept for custom profiles) flag
    /// that does not cover 443 gets `,443` appended.
    ///
    /// The drop is global (no `--hostlist`). VPN transports that use
    /// UDP/443, including some MASQUE connections, may be affected.
    fn inject_quic_kill_switch(args: &mut Vec<String>) -> QuicKillSwitch {
        // The exact vendored filename, not a substring: a custom
        // `--lua-init=@my-antidpi-tweaks.lua` without `drop` would
        // pass a loose "antidpi" check and kill the engine at start.
        let loads_antidpi = args
            .iter()
            .any(|a| a.starts_with("--lua-init") && a.contains("zapret-antidpi.lua"));
        if !loads_antidpi {
            return QuicKillSwitch::NoAntidpi;
        }
        if args.iter().any(|a| a == "--lua-desync=drop") {
            return QuicKillSwitch::AlreadyDropping;
        }
        let Some(insert_at) = args.iter().position(|a| a.starts_with("--filter-")) else {
            return QuicKillSwitch::NoFilters;
        };
        let mut saw_wf_udp = false;
        for arg in args.iter_mut() {
            let spec = arg
                .strip_prefix("--wf-udp-out=")
                .or_else(|| arg.strip_prefix("--wf-udp="));
            if let Some(spec) = spec {
                saw_wf_udp = true;
                if !Self::port_spec_covers(spec, 443) {
                    arg.push_str(",443");
                }
            }
        }
        if !saw_wf_udp {
            return QuicKillSwitch::NoUdpCapture;
        }
        args.splice(
            insert_at..insert_at,
            [
                "--filter-udp=443".to_string(),
                "--lua-desync=drop".to_string(),
                "--new".to_string(),
            ],
        );
        QuicKillSwitch::Injected
    }

    fn build_flowseal_args(preset_id: &str, bin_dir: &Path, lists_dir: &Path, settings: &AppSettings) -> Vec<String> {
        let auto = if settings.auto_hostlist_enabled {
            Some(auto_hostlist_path(lists_dir))
        } else {
            None
        };
        Self::build_flowseal_args_inner(
            preset_id,
            bin_dir,
            lists_dir,
            settings.split_tunnel_mode,
            &settings.game_filter_tcp,
            &settings.game_filter_udp,
            auto.as_deref(),
        )
    }

    fn build_flowseal_args_inner(
        preset_id: &str,
        bin_dir: &Path,
        lists_dir: &Path,
        mode: crate::platform::settings::SplitTunnelMode,
        game_filter_tcp: &str,
        game_filter_udp: &str,
        auto: Option<&str>,
    ) -> Vec<String> {
        let is_game = mode == crate::platform::settings::SplitTunnelMode::GameMode;
        let is_strict = mode == crate::platform::settings::SplitTunnelMode::Strict;

        let game_tcp = Self::sanitize_port_spec(game_filter_tcp);
        let game_udp = Self::sanitize_port_spec(game_filter_udp);

        let wf_tcp = if is_game {
            format!("--wf-tcp=80,443,2053,2083,2087,2096,8443,{}", game_tcp)
        } else {
            "--wf-tcp=80,443,2053,2083,2087,2096,8443".into()
        };

        let wf_udp = if is_game {
            format!("--wf-udp=443,19294-19344,50000-65535,{}", game_udp)
        } else {
            "--wf-udp=443,19294-19344,50000-65535".into()
        };

        let b = |file: &str| {
            let p = bin_dir.join(file);
            if p.is_file() {
                file.to_string()
            } else {
                p.to_string_lossy().replace('\\', "/")
            }
        };
        let l = |file: &str| {
            if bin_dir.join("lists").join(file).is_file() {
                format!("lists/{}", file)
            } else {
                lists_dir.join(file).to_string_lossy().replace('\\', "/")
            }
        };

        let mut args = match preset_id {
            "flowseal-alt11" => vec![
                wf_tcp.clone(),
                wf_udp.clone(),
                "--filter-udp=443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=11".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-udp=19294-19344,50000-65535".into(),
                "--dpi-desync=fake".into(),
                "--dpi-desync-any-protocol=1".into(),
                "--dpi-desync-cutoff=n4".into(),
                format!("--dpi-desync-fake-discord={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-stun={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-unknown-udp={}", b("ACTIVE_DISCORD_UDP.bin")),
                "--dpi-desync-repeats=6".into(),
                "--new".into(),
                "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
                format!("--hostlist-domains={}", Self::DISCORD_MEDIA_DOMAINS),
                "--dpi-desync=fake,multisplit".into(),
                "--dpi-desync-split-seqovl=681".into(),
                "--dpi-desync-split-pos=1".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-repeats=8".into(),
                format!("--dpi-desync-split-seqovl-pattern={}", b("tls_clienthello_www_google_com.bin")),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=443".into(),
                format!("--hostlist={}", l("list-google.txt")),
                "--ip-id=zero".into(),
                "--dpi-desync=fake,multisplit".into(),
                "--dpi-desync-split-seqovl=681".into(),
                "--dpi-desync-split-pos=1".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-repeats=8".into(),
                format!("--dpi-desync-split-seqovl-pattern={}", b("tls_clienthello_www_google_com.bin")),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake,multisplit".into(),
                "--dpi-desync-split-seqovl=664".into(),
                "--dpi-desync-split-pos=1".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-repeats=8".into(),
                format!("--dpi-desync-split-seqovl-pattern={}", b("tls_clienthello_max_ru.bin")),
                format!("--dpi-desync-fake-tls={}", b("stun2.bin")),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_max_ru.bin")),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
                "--new".into(),
                "--filter-udp=443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=11".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443,8443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake,multisplit".into(),
                "--dpi-desync-split-seqovl=664".into(),
                "--dpi-desync-split-pos=1".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-repeats=8".into(),
                format!("--dpi-desync-split-seqovl-pattern={}", b("tls_clienthello_max_ru.bin")),
                format!("--dpi-desync-fake-tls={}", b("stun2.bin")),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_max_ru.bin")),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
            ],
            "flowseal-alt" => vec![
                wf_tcp.clone(),
                wf_udp.clone(),
                "--filter-udp=443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-udp=19294-19344,50000-65535".into(),
                "--dpi-desync=fake".into(),
                "--dpi-desync-any-protocol=1".into(),
                "--dpi-desync-cutoff=n4".into(),
                format!("--dpi-desync-fake-discord={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-stun={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-unknown-udp={}", b("ACTIVE_DISCORD_UDP.bin")),
                "--dpi-desync-repeats=6".into(),
                "--new".into(),
                "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
                format!("--hostlist-domains={}", Self::DISCORD_MEDIA_DOMAINS),
                "--dpi-desync=fake,multisplit".into(),
                "--dpi-desync-split-pos=1".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-fooling=ts".into(),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=443".into(),
                format!("--hostlist={}", l("list-google.txt")),
                "--ip-id=zero".into(),
                "--dpi-desync=fake,fakedsplit".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-fakedsplit-pattern=0x00".into(),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake,fakedsplit".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-fakedsplit-pattern=0x00".into(),
                format!("--dpi-desync-fake-tls={}", b("stun.bin")),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
                "--new".into(),
                "--filter-udp=443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443,8443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake,fakedsplit".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-fakedsplit-pattern=0x00".into(),
                format!("--dpi-desync-fake-tls={}", b("stun.bin")),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
            ],
            "flowseal-fake-tls-auto" => vec![
                wf_tcp.clone(),
                wf_udp.clone(),
                "--filter-udp=443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=11".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-udp=19294-19344,50000-65535".into(),
                "--dpi-desync=fake".into(),
                "--dpi-desync-any-protocol=1".into(),
                "--dpi-desync-cutoff=n4".into(),
                format!("--dpi-desync-fake-discord={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-stun={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-unknown-udp={}", b("ACTIVE_DISCORD_UDP.bin")),
                "--dpi-desync-repeats=6".into(),
                "--new".into(),
                "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
                format!("--hostlist-domains={}", Self::DISCORD_MEDIA_DOMAINS),
                "--dpi-desync=fake,multidisorder".into(),
                "--dpi-desync-split-pos=1,midsld".into(),
                "--dpi-desync-repeats=11".into(),
                "--dpi-desync-fooling=badseq".into(),
                "--dpi-desync-fake-tls=0x00000000".into(),
                "--dpi-desync-fake-tls=!".into(),
                "--dpi-desync-fake-tls-mod=rnd,dupsid,sni=www.google.com".into(),
                "--new".into(),
                "--filter-tcp=443".into(),
                format!("--hostlist={}", l("list-google.txt")),
                "--ip-id=zero".into(),
                "--dpi-desync=fake,multidisorder".into(),
                "--dpi-desync-split-pos=1,midsld".into(),
                "--dpi-desync-repeats=11".into(),
                "--dpi-desync-fooling=badseq".into(),
                "--dpi-desync-fake-tls=0x00000000".into(),
                "--dpi-desync-fake-tls=!".into(),
                "--dpi-desync-fake-tls-mod=rnd,dupsid,sni=www.google.com".into(),
                "--new".into(),
                "--filter-tcp=80,443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake,multidisorder".into(),
                "--dpi-desync-split-pos=1,midsld".into(),
                "--dpi-desync-repeats=11".into(),
                "--dpi-desync-fooling=badseq".into(),
                "--dpi-desync-fake-tls=0x00000000".into(),
                "--dpi-desync-fake-tls=!".into(),
                "--dpi-desync-fake-tls-mod=rnd,dupsid,sni=www.google.com".into(),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
                "--new".into(),
                "--filter-udp=443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=11".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443,8443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake,multidisorder".into(),
                "--dpi-desync-split-pos=1,midsld".into(),
                "--dpi-desync-repeats=11".into(),
                "--dpi-desync-fooling=badseq".into(),
                "--dpi-desync-fake-tls=0x00000000".into(),
                "--dpi-desync-fake-tls=!".into(),
                "--dpi-desync-fake-tls-mod=rnd,dupsid,sni=www.google.com".into(),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
            ],
            "flowseal-simple-fake" => vec![
                wf_tcp.clone(),
                wf_udp.clone(),
                "--filter-udp=443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-udp=19294-19344,50000-65535".into(),
                "--dpi-desync=fake".into(),
                "--dpi-desync-any-protocol=1".into(),
                "--dpi-desync-cutoff=n4".into(),
                format!("--dpi-desync-fake-discord={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-stun={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-unknown-udp={}", b("ACTIVE_DISCORD_UDP.bin")),
                "--dpi-desync-repeats=6".into(),
                "--new".into(),
                "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
                format!("--hostlist-domains={}", Self::DISCORD_MEDIA_DOMAINS),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-fooling=ts".into(),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=443".into(),
                format!("--hostlist={}", l("list-google.txt")),
                "--ip-id=zero".into(),
                "--dpi-desync=hostfakesplit".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-hostfakesplit-mod=host=www.google.com".into(),
                "--new".into(),
                "--filter-tcp=80,443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-fooling=ts".into(),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
                "--new".into(),
                "--filter-udp=443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443,8443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-fooling=ts".into(),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
            ],
            _ /* flowseal-general: the only id reaching here; unknown flowseal-* ids are rejected in resolve_strategy_args */ => vec![
                wf_tcp.clone(),
                wf_udp.clone(),
                "--filter-udp=443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-udp=19294-19344,50000-65535".into(),
                "--dpi-desync=fake".into(),
                "--dpi-desync-any-protocol=1".into(),
                "--dpi-desync-cutoff=n4".into(),
                format!("--dpi-desync-fake-discord={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-stun={}", b("ACTIVE_DISCORD_UDP.bin")),
                format!("--dpi-desync-fake-unknown-udp={}", b("ACTIVE_DISCORD_UDP.bin")),
                "--dpi-desync-repeats=6".into(),
                "--new".into(),
                "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
                format!("--hostlist-domains={}", Self::DISCORD_MEDIA_DOMAINS),
                "--dpi-desync=multisplit".into(),
                "--dpi-desync-split-seqovl=681".into(),
                "--dpi-desync-split-pos=1".into(),
                format!("--dpi-desync-split-seqovl-pattern={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=443".into(),
                format!("--hostlist={}", l("list-google.txt")),
                "--ip-id=zero".into(),
                "--dpi-desync=multisplit".into(),
                "--dpi-desync-split-seqovl=681".into(),
                "--dpi-desync-split-pos=1".into(),
                format!("--dpi-desync-split-seqovl-pattern={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443".into(),
                format!("--hostlist={}", l("list-general.txt")),
                format!("--hostlist={}", l("list-general-user.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=multisplit".into(),
                "--dpi-desync-split-seqovl=568".into(),
                "--dpi-desync-split-pos=1".into(),
                format!("--dpi-desync-split-seqovl-pattern={}", b("tls_clienthello_4pda_to.bin")),
                "--new".into(),
                "--filter-udp=443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=6".into(),
                format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
                "--new".into(),
                "--filter-tcp=80,443,8443".into(),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--hostlist-exclude={}", l("list-exclude.txt")),
                format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=multisplit".into(),
                "--dpi-desync-split-seqovl=568".into(),
                "--dpi-desync-split-pos=1".into(),
            ],
        };

        // Auto-hostlist (design §3): into every TCP section gated
        // on list-general, after its exclude lines. Runs before the
        // game extension (its sections are ipset-based — out of
        // scope) and before the STRICT filter below, which drops
        // general blocks whole, auto lines included: STRICT stays
        // free of auto by construction, as the design requires.
        if let Some(auto_path) = auto {
            args = Self::inject_auto_hostlist(args, auto_path);
        }

        // 1. If Game Mode is active, attach game port filtering and ACTIVE_GAME_UDP desync
        // SECURITY (L-4): game port specs come from user settings — sanitize them
        // like everywhere else so a malformed value cannot break engine startup.
        let game_tcp = Self::sanitize_port_spec(game_filter_tcp);
        let game_udp = Self::sanitize_port_spec(game_filter_udp);
        if is_game {
            args.extend([
                "--new".into(),
                format!("--filter-tcp={}", game_tcp),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake,fakedsplit".into(),
                "--dpi-desync-repeats=6".into(),
                "--dpi-desync-any-protocol=1".into(),
                "--dpi-desync-cutoff=n4".into(),
                "--dpi-desync-fooling=ts".into(),
                "--dpi-desync-fakedsplit-pattern=0x00".into(),
                format!("--dpi-desync-fake-tls={}", b("stun.bin")),
                format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
                format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
                format!("--dpi-desync-fake-unknown={}", b("stun.bin")),
                format!("--dpi-desync-fake-unknown={}", b("tls_clienthello_www_google_com.bin")),
                "--new".into(),
                format!("--filter-udp={}", game_udp),
                format!("--ipset={}", l("ipset-all.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude.txt")),
                format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
                "--dpi-desync=fake".into(),
                "--dpi-desync-repeats=12".into(),
                "--dpi-desync-any-protocol=1".into(),
                format!("--dpi-desync-fake-unknown-udp={}", b("ACTIVE_GAME_UDP.bin")),
                "--dpi-desync-cutoff=n3".into(),
            ]);
        }

        // 2. If Strict Split-Tunneling is active, bypass all other websites and ipset-all
        if is_strict {
            let mut filtered = Vec::new();
            let mut current_block = Vec::new();
            for arg in args {
                if arg == "--new" {
                    let has_general = current_block.iter().any(|a: &String| a.contains("list-general.txt") || a.contains("ipset-all.txt"));
                    if !has_general {
                        if !filtered.is_empty() {
                            filtered.push("--new".to_string());
                        }
                        filtered.extend(current_block);
                    }
                    current_block = Vec::new();
                } else if !arg.starts_with("--wf-tcp") && !arg.starts_with("--wf-udp") {
                    current_block.push(arg);
                }
            }
            if !current_block.is_empty() {
                let has_general = current_block.iter().any(|a: &String| a.contains("list-general.txt") || a.contains("ipset-all.txt"));
                if !has_general {
                    if !filtered.is_empty() {
                        filtered.push("--new".to_string());
                    }
                    filtered.extend(current_block);
                }
            }
            let mut final_args = vec![wf_tcp.clone(), wf_udp.clone()];
            final_args.extend(filtered);
            args = final_args;
        }

        // 3. Ensure WinDivert root port filters are updated
        if let Some(first) = args.first_mut() {
            if first.starts_with("--wf-tcp") {
                *first = wf_tcp;
            }
        }
        if args.len() > 1 && args[1].starts_with("--wf-udp") {
            args[1] = wf_udp;
        }

        args
    }

    /// Builds winws2 arguments for an imported kinlay0 strategy.
    /// Pure: the caller resolves the filesystem-shaped inputs (the
    /// auto-hostlist path and the list resolver, same shape as
    /// branch 4's l()) so tests can pin the output.
    ///
    /// Layout mirrors the flagship: our standard root capture
    /// filters, the three stock lua-init libraries the collection
    /// loads (minus its blobs.lua — blobs are registered our way,
    /// only the ones this strategy references), then the strategy's
    /// profiles in the .bat's own order as --new=<slug> sections.
    ///
    /// Honest scope limits, same as the flagship: the split-tunnel
    /// Lua modes do not reshape these lists (start_locked reports
    /// the mode as not applied for imported ids), and the .bat
    /// gamefilter sections are not carried over — the GUI's own
    /// game sections belong to the Flowseal/Lua-preset builders.
    ///
    /// Auto-hostlist (design §3): with the setting on, the
    /// domain_tls section — the TCP section gated on list-general —
    /// gains --hostlist-auto after its exclude lines, like the
    /// flagship's general sections. The QUIC section stays out:
    /// the UDP failure detector is out of phase-1 scope there too.
    fn build_imported_args(
        imported: &crate::engine::imported_strategies::ImportedStrategy,
        auto: Option<&str>,
        list_path: &dyn Fn(&str) -> String,
    ) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "--wf-tcp-out=80,443,2053,2083,2087,2096,8443".into(),
            "--wf-udp-out=443,19294-19344,50000-50100".into(),
            "--lua-init=@zapret-lib.lua".into(),
            "--lua-init=@zapret-antidpi.lua".into(),
            "--lua-init=@zapret-auto.lua".into(),
        ];
        for name in imported.blobs {
            if let Some(file) = crate::engine::imported_strategies::blob_file(name) {
                args.push(format!("--blob={}:@{}", name, file));
            }
        }
        for (index, (slug, profile_args)) in imported.profiles.iter().enumerate() {
            // The first profile already exists. Opening another leaves an empty filter.
            let header = if index == 0 { "name" } else { "new" };
            args.push(format!("--{header}={slug}"));
            for arg in *profile_args {
                if let Some(pos) = arg.find("{L}") {
                    let file = &arg[pos + 3..];
                    args.push(format!("{}{}", &arg[..pos], list_path(file)));
                } else {
                    args.push(arg.to_string());
                }
            }
        }
        if let Some(auto_path) = auto {
            let anchor = format!(
                "--hostlist-exclude={}",
                list_path("list-exclude-user.txt")
            );
            Self::insert_after_in_section(
                &mut args,
                "domain_tls",
                &anchor,
                &[format!("--hostlist-auto={}", auto_path)],
            );
        }
        args
    }

    /// Builds zapret2 Ultimate configuration for Russia on winws2 v2.
    /// Thin wrapper: reads the auto-hostlist setting and resolves
    /// the absolute auto path from the user lists directory; the
    /// argument list itself is built by the pure inner function so
    /// tests can pin both states. bin_dir is passed through for the
    /// list-path resolver (relative "lists/..." when the files sit
    /// next to the engine, absolute lists_dir otherwise).
    fn build_zapret2_ru_ultimate_args(bin_dir: &Path, lists_dir: &Path, settings: &AppSettings) -> Vec<String> {
        let auto = if settings.auto_hostlist_enabled {
            Some(auto_hostlist_path(lists_dir))
        } else {
            None
        };
        Self::build_ultimate_args_with_auto(bin_dir, lists_dir, auto.as_deref())
    }

    fn build_ultimate_args_with_auto(
        bin_dir: &Path,
        lists_dir: &Path,
        auto: Option<&str>,
    ) -> Vec<String> {
        // Same resolver as the other builders: prefer the relative
        // "lists/..." path when the file sits next to the engine
        // (stock mode), otherwise the absolute lists_dir path. The
        // relative form MUST NOT be assumed: in Monkey mode the engine
        // spawns with cwd=bin/monkey/, where lists/ is deliberately
        // not mirrored (both modes share the stock bin/lists/), and
        // a missing hostlist file makes the engine silently run with
        // an empty list — a quiet no-op, not an error.
        let l = |file: &str| {
            if bin_dir.join("lists").join(file).is_file() {
                format!("lists/{}", file)
            } else {
                lists_dir.join(file).to_string_lossy().replace('\\', "/")
            }
        };
        let mut args = vec![
            "--wf-tcp-out=80,443,2053,2083,2087,2096,8443".into(),
            "--wf-udp-out=443,19294-19344,50000-65535".into(),

            // Lua library initialization (relative to bin_dir)
            "--lua-init=@zapret-lib.lua".into(),
            "--lua-init=@zapret-antidpi.lua".into(),

            // Load pre-crafted binary packet payloads
            "--blob=quic_google:@quic_initial_www_google_com.bin".into(),
            "--blob=discord_udp:@ACTIVE_DISCORD_UDP.bin".into(),
            "--blob=tls_google:@tls_clienthello_www_google_com.bin".into(),
            "--blob=tls_max_ru:@tls_clienthello_max_ru.bin".into(),
            "--blob=stun2:@stun2.bin".into(),

            // 1. YouTube QUIC Handshake Bypass (UDP 443)
            "--new=quic_youtube".into(),
            "--filter-udp=443".into(),
            format!("--hostlist={}", l("list-general.txt")),
            format!("--hostlist={}", l("list-general-user.txt")),
            format!("--hostlist-exclude={}", l("list-exclude.txt")),
            "--payload=quic_initial".into(),
            "--lua-desync=fake:blob=quic_google:repeats=11".into(),

            // 2. Discord Voice UDP & STUN Media (19294-19344, 50000-65535)
            "--new=discord_voice".into(),
            "--filter-udp=19294-19344,50000-65535".into(),
            "--payload=all".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=discord_udp:repeats=6".into(),

            // 3. Discord Media & Voice Gateway TCP (443, 2053, 2083, 2087, 2096, 8443)
            "--new=discord_media".into(),
            "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
            format!("--hostlist-domains={}", Self::DISCORD_MEDIA_DOMAINS),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_google:repeats=8:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=681:seqovl_pattern=tls_google:tcp_ts=1000".into(),

            // 4. YouTube 4K Google TCP (443) - seqovl=681 + TLS Fake Google + out-range=n1-n4 for 60FPS
            "--new=youtube_4k".into(),
            "--filter-tcp=443".into(),
            format!("--hostlist={}", l("list-google.txt")),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_google:repeats=8:tcp_ts=1000:ip_id=zero".into(),
            "--lua-desync=multisplit:pos=2:seqovl=681:seqovl_pattern=tls_google:tcp_ts=1000:ip_id=zero".into(),

            // 5. General Blocked Websites HTTPS (80,443) - seqovl=664 + TLS Fake max_ru
            "--new=general_https".into(),
            "--filter-tcp=80,443".into(),
            format!("--hostlist={}", l("list-general.txt")),
            format!("--hostlist={}", l("list-general-user.txt")),
            format!("--hostlist-exclude={}", l("list-exclude.txt")),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_max_ru:repeats=8:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=664:seqovl_pattern=tls_max_ru:tcp_ts=1000".into(),

            // 6. General HTTP (80)
            "--new=general_http".into(),
            "--filter-tcp=80".into(),
            format!("--hostlist={}", l("list-general.txt")),
            "--payload=http_req".into(),
            "--lua-desync=fake:blob=tls_max_ru:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=664:seqovl_pattern=tls_max_ru:tcp_ts=1000".into(),

            // 7. IPSet All Fallback
            "--new=ipset_fallback".into(),
            "--filter-tcp=80,443,8443".into(),
            format!("--ipset={}", l("ipset-all.txt")),
            format!("--hostlist-exclude={}", l("list-exclude.txt")),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_max_ru:repeats=8:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=664:seqovl_pattern=tls_max_ru:tcp_ts=1000".into(),
        ];

        if let Some(auto_path) = auto {
            // Auto-hostlist (design §3): only the two general
            // sections learn — youtube_4k/discord_media are gated on
            // their own narrow sets and must not apply their
            // specialized handling to random learned domains, and
            // ipset_fallback is an IP filter, not a domain one. The
            // auto path is absolute (the engine WRITES to this file,
            // so it must land in the user lists directory); every
            // other list path goes through the same l() resolver as
            // the vec above — including the insert anchors, which
            // must match the resolved lines exactly, or the insert
            // silently does nothing. At the same time — and only
            // with the setting on — the general sections gain the
            // exclude pairs they historically lacked, because the
            // invariant "exclude always wins" must hold in every
            // section that carries auto: general_https gets the user
            // exclude next to its static one; general_http gets the
            // whole pair (its include side is NOT extended —
            // list-general-user stays out of this section, as
            // before). With the setting off and stock lists present
            // the argument list above is byte for byte the
            // historical one.
            Self::insert_after_in_section(
                &mut args,
                "general_https",
                &format!("--hostlist-exclude={}", l("list-exclude.txt")),
                &[
                    format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                    format!("--hostlist-auto={}", auto_path),
                ],
            );
            Self::insert_after_in_section(
                &mut args,
                "general_http",
                &format!("--hostlist={}", l("list-general.txt")),
                &[
                    format!("--hostlist-exclude={}", l("list-exclude.txt")),
                    format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
                    format!("--hostlist-auto={}", auto_path),
                ],
            );
        }

        args
    }

    /// Inserts `new_lines` right after `anchor` inside the named
    /// `--new=<section>` span of an argument list. A missing section
    /// or anchor leaves the list untouched (the builders' tests pin
    /// the shapes this is used with).
    fn insert_after_in_section(
        args: &mut Vec<String>,
        section: &str,
        anchor: &str,
        new_lines: &[String],
    ) {
        let marker = format!("--new={}", section);
        let name = format!("--name={section}");
        let Some(start) = args.iter().position(|a| a == &marker || a == &name) else {
            return;
        };
        let end = args
            .iter()
            .skip(start + 1)
            .position(|a| a.starts_with("--new="))
            .map(|p| start + 1 + p)
            .unwrap_or(args.len());
        if let Some(rel) = args[start..end].iter().position(|a| a == anchor) {
            let at = start + rel + 1;
            for (i, line) in new_lines.iter().enumerate() {
                args.insert(at + i, line.clone());
            }
        }
    }

    /// Inserts `--hostlist-auto=<auto_path>` into every section of
    /// a Flowseal argument list that is (a) TCP (`--filter-tcp`)
    /// and (b) gated on list-general.txt, right after the section's
    /// last `--hostlist-exclude` line (design §3). UDP sections
    /// carrying list-general (the QUIC sections at the head of each
    /// preset) are deliberately skipped: the UDP failure detector
    /// is out of phase-1 scope, and google-only / ipset-only /
    /// domains-only sections are not general sections.
    fn inject_auto_hostlist(args: Vec<String>, auto_path: &str) -> Vec<String> {
        let auto_arg = format!("--hostlist-auto={}", auto_path);
        let mut out: Vec<String> = Vec::with_capacity(args.len() + 4);
        let mut block: Vec<String> = Vec::new();
        for arg in args {
            if arg == "--new" {
                Self::inject_auto_into_block(&mut block, &auto_arg);
                out.append(&mut block);
                out.push(arg);
            } else {
                block.push(arg);
            }
        }
        Self::inject_auto_into_block(&mut block, &auto_arg);
        out.append(&mut block);
        out
    }

    fn inject_auto_into_block(block: &mut Vec<String>, auto_arg: &str) {
        let is_tcp = block.iter().any(|a| a.starts_with("--filter-tcp"));
        let has_general = block.iter().any(|a| {
            a.strip_prefix("--hostlist=")
                .map_or(false, |v| v.rsplit('/').next() == Some("list-general.txt"))
        });
        if !is_tcp || !has_general {
            return;
        }
        let insert_at = block
            .iter()
            .rposition(|a| a.starts_with("--hostlist-exclude="))
            .map(|i| i + 1)
            .or_else(|| {
                block
                    .iter()
                    .rposition(|a| a.starts_with("--hostlist="))
                    .map(|i| i + 1)
            });
        if let Some(at) = insert_at {
            block.insert(at, auto_arg.to_string());
        }
    }

    /// Builds command arguments based on selected strategy or custom parameters.
    fn build_arguments(
        &self,
        binaries: &ZapretBinaries,
        strategy_id: &str,
        custom_args: Option<Vec<String>>,
        strategies: &[LuaStrategy],
        settings: &AppSettings,
    ) -> Result<Vec<String>, ProcessError> {
        // Auto-hostlist lifecycle (design §3/§4): every start path —
        // preset or one-off custom args — funnels through here, so
        // the ensure and the cleanup live here and not only in
        // resolve_strategy_args. The auto file must exist before any
        // spawn that could pass --hostlist-auto, and this point of
        // start_locked is guaranteed to run with the previous engine
        // already stopped, which is what makes the cleanup race-free.
        let lists_dir = binaries
            .lists_dir
            .clone()
            .unwrap_or_else(|| binaries.bin_dir.join("../lists"));
        Self::ensure_user_lists_exist(&lists_dir);
        if let Err(e) = cleanup_auto_hostlist(&lists_dir, &binaries.bin_dir.join("lists")) {
            self.log(
                "warn",
                &format!("Auto-hostlist cleanup failed, continuing start: {}", e),
            );
        }

        let mut final_args = match custom_args {
            Some(args) if !args.is_empty() => args,
            _ => self.resolve_strategy_args(binaries, strategy_id, strategies, settings)?,
        };

        // Game-filter variables in caller-supplied arguments (issue #6):
        // a pasted Flowseal command line carries %GameFilterTCP% /
        // %GameFilterUDP% literally, and profiles saved before the parser
        // learned to expand them still contain them. Expand from the same
        // settings the built-in Flowseal presets use, so those profiles
        // launch without re-import. Built-in presets never contain the
        // variables, so the check below is a no-op fast path for them.
        if final_args.iter().any(|a| a.contains("%GameFilter")) {
            for arg in final_args.iter_mut() {
                *arg = crate::platform::expand_game_filter_vars(
                    arg,
                    &settings.game_filter_tcp,
                    &settings.game_filter_udp,
                );
            }
        }

        // Default winws to quiet (--debug=0). At --debug=1 it logs every
        // desynced packet, which floods the log buffer and can saturate the
        // stdout pipe under load; fatal errors (e.g. WinDivert open failures)
        // still reach stderr at 0, so status/error detection is unaffected.
        // The engine_debug setting flips the default to --debug=1 for
        // diagnostics; a user-supplied --debug=N in custom args is respected
        // as-is and wins over the setting.
        if !final_args.iter().any(|a| a.starts_with("--debug")) {
            let debug_flag = if settings.engine_debug {
                "--debug=1"
            } else {
                "--debug=0"
            };
            final_args.insert(0, debug_flag.to_string());
        }

        // Normalize DPI fake-blob file references before the launch: custom
        // args / custom profiles (incl. ones pasted from Flowseal-style .bat
        // configs and the bundled CONFIG_GUIDE templates) may carry a redundant
        // `bin/<file>` prefix (`--dpi-desync=fake-quic=bin/quic_initial_www_google_com.bin`).
        // The engine resolves these values relative to its working directory
        // (the install `bin` dir), where the bare file name is already correct
        // and `bin/<file>` points one level too deep — the engine then aborts
        // with "could not read <file>" and the bypass start fails. Idempotent
        // for already-correct argument lists (bare file names, `--dpi-desync=fake`,
        // `--dpi-desync=fake,multisplit`, `--dpi-desync-cutoff=...` pass through).
        Self::normalize_desync_blob_args(&mut final_args, &binaries.bin_dir);

        // QUIC→TCP mode: drop UDP/443 at the engine so browsers fall
        // back to TCP instead of hanging on broken QUIC. The injection
        // is a no-op for Flowseal (winws has no Lua) and for custom
        // profiles that never load zapret-antidpi.lua; see
        // inject_quic_kill_switch. Logged either way so the engine log
        // alone explains whether QUIC is dead.
        if settings.quic_to_tcp {
            match Self::inject_quic_kill_switch(&mut final_args) {
                QuicKillSwitch::Injected => {
                    self.log(
                        "info",
                        "QUIC→TCP mode: UDP/443 drop profile injected (first profile)",
                    );
                }
                outcome => {
                    self.log(
                        "info",
                        &format!(
                            "QUIC→TCP mode enabled but the drop was not injected ({}): QUIC is left alone",
                            outcome.reason()
                        ),
                    );
                }
            }
        }

        Ok(final_args)
    }

    /// Normalizes `--dpi-desync*` fake-blob file references in an engine
    /// argument list. Only tokens whose key starts with `--dpi-desync` are
    /// touched; sub-options of the form `name=file` are resolved against the
    /// engine binary directory (stripping a redundant `bin/` prefix) when the
    /// referenced file actually exists there. Everything else is passed
    /// through byte-for-byte.
    fn normalize_desync_blob_args(args: &mut [String], bin_dir: &Path) {
        for arg in args {
            if !arg.starts_with("--dpi-desync") || !arg.contains(['/', '\\']) { continue; }
            let Some((key, value)) = arg.split_once('=') else { continue };
            // Split only on commas: colons can be part of an option value.
            let mut rebuilt = String::with_capacity(arg.len());
            rebuilt.push_str(key);
            rebuilt.push('=');
            for (i, sub) in value.split(',').enumerate() {
                if i != 0 { rebuilt.push(','); }
                let (prefix, file) = match sub.split_once('=') {
                    Some((name, file)) if name.contains("fake") => (&sub[..name.len()+1], file.trim()),
                    None if sub.contains('/') => ("", sub),
                    _ => { rebuilt.push_str(sub); continue; }
                };
                let resolved = Self::resolve_engine_blob(file, bin_dir);
                if resolved == file {
                    rebuilt.push_str(sub);
                } else {
                    rebuilt.push_str(prefix);
                    rebuilt.push_str(&resolved);
                }
            }
            if rebuilt != *arg { *arg = rebuilt; }
        }
    }

    /// Resolves a DPI fake-blob file reference against the engine binary
    /// directory, stripping redundant path prefixes (e.g. a leading `bin/`)
    /// that the engine's working-directory-relative resolution cannot honor.
    /// Absolute paths and values that already resolve inside the bin dir are
    /// returned unchanged. The CWD is never consulted: the supervisor runs
    /// with the install root as its working directory, where `bin/<file>`
    /// exists and would mask the very prefix that has to be stripped.
    fn resolve_engine_blob(val: &str, bin_dir: &Path) -> String {
        let trimmed = val.trim();
        if trimmed.is_empty() {
            return val.to_string();
        }
        let path = Path::new(trimmed);
        if path.is_absolute() || bin_dir.join(trimmed).is_file() {
            return trimmed.to_string();
        }
        let s = trimmed.replace('\\', "/");
        let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty()).collect();
        for i in 1..parts.len() {
            let candidate = parts[i..].join("/");
            if bin_dir.join(&candidate).is_file() {
                return candidate;
            }
        }
        trimmed.to_string()
    }

    /// Resolves preset or custom strategy command-line arguments.
    fn resolve_strategy_args(
        &self,
        binaries: &ZapretBinaries,
        strat_id: &str,
        strategies: &[LuaStrategy],
        settings: &AppSettings,
    ) -> Result<Vec<String>, ProcessError> {
        let lists_dir = binaries
            .lists_dir
            .clone()
            .unwrap_or_else(|| binaries.bin_dir.join("../lists"));

        // 1. If it's a Flowseal preset, build Flowseal arguments using resolved directories.
        // Known presets are exactly the five discovered in
        // platform::process::discover_strategies; any other flowseal-* string
        // (e.g. a typo) used to silently get the weakest general preset
        // via the catch-all in build_flowseal_args.
        if strat_id.starts_with("flowseal-") {
            const KNOWN_FLOWSEAL: [&str; 5] = [
                "flowseal-alt",
                "flowseal-alt11",
                "flowseal-general",
                "flowseal-fake-tls-auto",
                "flowseal-simple-fake",
            ];
            if !KNOWN_FLOWSEAL.contains(&strat_id) {
                return Err(ProcessError::InvalidStrategy(format!(
                    "Неизвестная стратегия Flowseal: {}",
                    strat_id
                )));
            }
            return Ok(Self::build_flowseal_args(strat_id, &binaries.bin_dir, &lists_dir, settings));
        }

        // 2. If it's the flagship zapret2 Ultimate Russia preset, build winws2 arguments
        if strat_id == "zapret2-ru-ultimate" {
            return Ok(Self::build_zapret2_ru_ultimate_args(&binaries.bin_dir, &lists_dir, settings));
        }

        // 2b. Imported community strategies (kinlay0 collection,
        // pinned): bundled argument vectors translated from the
        // collection's .bat files (engine::imported_strategies). The
        // list resolution mirrors branch 4's l() exactly: the bundled
        // copy under bin/lists wins over the user lists directory.
        if let Some(imported) = crate::engine::imported_strategies::find(strat_id) {
            let auto = if settings.auto_hostlist_enabled {
                Some(auto_hostlist_path(&lists_dir))
            } else {
                None
            };
            let l = |file: &str| {
                if binaries.bin_dir.join("lists").join(file).is_file() {
                    format!("lists/{}", file)
                } else {
                    lists_dir.join(file).to_string_lossy().replace('\\', "/")
                }
            };
            return Ok(Self::build_imported_args(imported, auto.as_deref(), &l));
        }

        let target_strategy = strategies.iter().find(|s| s.id == strat_id);

        // 3. If it's a custom profile with defined arguments, use them directly
        if let Some(ref strat) = target_strategy {
            if strat.category == "custom" {
                if let Some(ref c_args) = strat.custom_args {
                    if !c_args.is_empty() {
                        return Ok(c_args.clone());
                    }
                }
            }
        }

        // 4. Otherwise, assemble Lua arguments for zapret2 (winws2).
        // The list itself is built by the pure helper
        // build_lua_preset_args; this caller only resolves the
        // filesystem-shaped inputs (lua-init lines, list paths) and
        // reads the current settings, mirroring how
        // build_flowseal_args resolves its l() paths.
        let lib_lua = strategies
            .iter()
            .find(|s| s.filename == "zapret-lib.lua")
            .map(|s| s.path.clone());

        let strat = match target_strategy {
            Some(s) => s,
            None => {
                // No discovered strategy matches: fail loudly instead of
                // starting the engine with generic args for an id nobody
                // resolved (start() already rejects unknown ids, so this is
                // defense in depth against future callers).
                return Err(ProcessError::InvalidStrategy(format!(
                    "Неизвестная стратегия: {}",
                    strat_id
                )));
            }
        };

        // SECURITY (M-5): a custom profile without explicit custom_args has
        // no trustworthy Lua script — its path/filename are server-generated
        // placeholders (see save_custom_profile), never a real script.
        // Refuse fail-closed instead of loading an IPC-supplied path into
        // the privileged engine's command line.
        if strat.category == "custom" {
            return Err(ProcessError::InvalidStrategy(
                "Кастомный профиль не содержит аргументов запуска".to_string(),
            ));
        }

        // Lua library init line: the bin copy wins over the discovered
        // path; absent entirely when neither exists (as before).
        let lib_init: Option<String> =
            if binaries.bin_dir.join("zapret-lib.lua").is_file() {
                Some("--lua-init=@zapret-lib.lua".into())
            } else if let Some(ref lib) = lib_lua {
                Some(format!("--lua-init=@{}", lib.to_string_lossy()))
            } else {
                None
            };

        // Preset script init line: skipped when the preset IS the
        // library (already loaded above, or not loaded at all).
        let preset_init: Option<String> =
            if binaries.bin_dir.join(&strat.filename).is_file() {
                if strat.filename != "zapret-lib.lua" {
                    Some(format!("--lua-init=@{}", strat.filename))
                } else {
                    None
                }
            } else if Some(&strat.path) != lib_lua.as_ref() {
                Some(format!("--lua-init=@{}", strat.path.to_string_lossy()))
            } else {
                None
            };

        // Antidpi library init line: loaded between lib and preset so
        // the stock desync functions (notably `drop`, used by the
        // QUIC→TCP mode) are defined. The preset loads last, so its
        // own fake()/multisplit() overrides still win; antidpi.lua
        // has no top-level side effects (function definitions only),
        // so for the shipped presets this changes nothing when the
        // mode is off. Skipped when the preset IS antidpi (already
        // loaded as the preset itself), when lib is missing
        // (antidpi's functions need lib helpers to run), or when
        // the bundled file is absent.
        // The id covers both spellings of the file (zapret-antidpi.lua
        // and a bare antidpi.lua dropped into strategies/).
        let antidpi_init: Option<String> = if strat.id != "antidpi"
            && lib_init.is_some()
            && binaries.bin_dir.join("zapret-antidpi.lua").is_file()
        {
            Some("--lua-init=@zapret-antidpi.lua".into())
        } else {
            None
        };

        // List resolution mirrors build_flowseal_args' l(): the bundled
        // copy under bin/lists wins over the user lists directory.
        let l = |file: &str| {
            if binaries.bin_dir.join("lists").join(file).is_file() {
                format!("lists/{}", file)
            } else {
                lists_dir.join(file).to_string_lossy().replace('\\', "/")
            }
        };

        let game_tcp = Self::sanitize_port_spec(&settings.game_filter_tcp);
        let game_udp = Self::sanitize_port_spec(&settings.game_filter_udp);

        // Auto-hostlist state (design §3): only the auto file path is
        // gated by the setting, because only that line is part of the
        // gate. The include lists themselves are always passed - the
        // QUIC section needs them regardless of the gate.
        let auto_lists = if settings.auto_hostlist_enabled {
            Some(AutoLists {
                auto_path: auto_hostlist_path(&lists_dir),
            })
        } else {
            None
        };

        // Include and exclusion lists, always: the includes gate the
        // QUIC section and the exclusions are independent of the auto
        // gate in every section.
        let lists = PresetLists {
            general: l("list-general.txt"),
            general_user: l("list-general-user.txt"),
            host_exclude: l("list-exclude.txt"),
            host_exclude_user: l("list-exclude-user.txt"),
            ipset_exclude: l("ipset-exclude.txt"),
            ipset_exclude_user: l("ipset-exclude-user.txt"),
        };
        let wssize = Self::wssize_needs_globals(&strat.id);

        let mut args = Self::build_lua_preset_args(
            settings.split_tunnel_mode,
            &game_tcp,
            &game_udp,
            lib_init.as_deref(),
            antidpi_init.as_deref(),
            preset_init.as_deref(),
            &l("list-google.txt"),
            &l("ipset-all.txt"),
            auto_lists.as_ref(),
            &lists,
            strat.id == "syndata",
            wssize,
        );
        if strat.id == "prism-ws" {
            if !binaries.bin_dir.join("zapret-wssize.lua").is_file() || antidpi_init.is_none() {
                return Err(ProcessError::InvalidStrategy("Prism + WS: отсутствуют модули Lua в bin".into()));
            }
            Self::add_ws_module(&mut args)?;
        }
        Ok(args)
    }

    fn add_ws_module(args: &mut Vec<String>) -> Result<(), ProcessError> {
        let index = args.iter().position(|a| a == "--lua-init=@zapret-antidpi.lua")
            .ok_or_else(|| ProcessError::InvalidStrategy("Prism + WS: zapret-antidpi.lua".into()))?;
        args.insert(index + 1, "--lua-init=@zapret-wssize.lua".into());
        Ok(())
    }

    /// Whether this preset needs the two engine-wide arguments its
    /// technique depends on: `--wf-tcp-empty=1` and
    /// `--ipcache-hostname=1`.
    ///
    /// Both are global, not per-profile, so they cannot ride on the
    /// preset's own section: turning them on for one preset turns them
    /// on for the whole engine run. They also cost real CPU
    /// (`--wf-tcp-empty=1` roughly doubles the intercepted packet
    /// volume on heavy downloads), which is why they are not always on.
    /// The window-size technique needs them both: without the first it
    /// never sees the bare ACKs it rewrites, and without the second the
    /// hostlist does not work in the profile's zero phase, so the
    /// googlevideo-only gate would not hold.
    ///
    /// Single source of truth: the frontend's engine globals in
    /// supervisor.rs read this same id set (see the preset's header).
    fn wssize_needs_globals(strategy_id: &str) -> bool {
        matches!(strategy_id, "wssize" | "prism-ws")
    }

    /// Settings spelling of the split tunnel mode ("full" | "strict" |
    /// "game_mode"), identical to the serde names the frontend sends
    /// to set_split_tunnel_mode, so status values compare directly
    /// against the selected mode.
    fn split_tunnel_mode_str(
        mode: crate::platform::settings::SplitTunnelMode,
    ) -> &'static str {
        use crate::platform::settings::SplitTunnelMode;
        match mode {
            SplitTunnelMode::Full => "full",
            SplitTunnelMode::Strict => "strict",
            SplitTunnelMode::GameMode => "game_mode",
        }
    }

    /// Pure argument builder for the discovered-Lua branch (branch 4
    /// of resolve_strategy_args). Everything filesystem-shaped is
    /// resolved by the caller and passed in: the two --lua-init lines
    /// (None when a script is not loaded), the resolved list paths
    /// used by STRICT and GAME, and the already-sanitized game port
    /// specs. FULL keeps the historical branch-4 layout; STRICT and
    /// GAME deviate from it exactly as documented on each block below.
    ///
    /// `auto` (design §3): when Some, the FULL/GAME main TCP section
    /// gains hostlist gating plus `--hostlist-auto` and stops being
    /// "desync everything captured"; when None the section stays
    /// ungated. STRICT never takes the gate (its sections are narrow
    /// by construction), so the parameter is ignored there.
    ///
    /// `lists` carries everything that is NOT part of that gate: the
    /// include lists (the QUIC section is gated by them at all times,
    /// with or without the auto feature) and the exclusion lists every
    /// TCP and QUIC section carries unconditionally. They are
    /// orthogonal to `auto`: the gate says which hosts get desync at
    /// all, these lists keep it off hosts known to break with it and
    /// off local address space. They are not optional — a preset
    /// without the exclusions desyncs Steam downloads, NVIDIA and
    /// Visual Studio traffic, and a QUIC section without the includes
    /// fakes every QUIC Initial on the machine.
    ///
    /// `syndata`: only the syndata preset (id "syndata") passes true.
    /// Its technique lives in a desync instance of its own (it must
    /// see SYN packets, so it cannot ride the payload-bound fake /
    /// multisplit instances like every other preset variation): the
    /// builder adds one `--lua-desync=syndata:...` line per gated TCP
    /// section, before the section's payload lines, so the instance
    /// inherits the section filters and the auto gate but no payload
    /// restriction. With false the output is unchanged for all
    /// existing presets. The GAME extra sections never get it: game
    /// behaviour stays identical on every preset (fake_plain).
    fn build_lua_preset_args(
        mode: crate::platform::settings::SplitTunnelMode,
        game_tcp: &str,
        game_udp: &str,
        lib_init: Option<&str>,
        antidpi_init: Option<&str>,
        preset_init: Option<&str>,
        google_list: &str,
        ipset_all: &str,
        auto: Option<&AutoLists>,
        lists: &PresetLists,
        syndata: bool,
        wssize: bool,
    ) -> Vec<String> {
        use crate::platform::settings::SplitTunnelMode;
        let is_strict = mode == SplitTunnelMode::Strict;
        let is_game = mode == SplitTunnelMode::GameMode;

        let mut args: Vec<String> = Vec::new();

        // Root WinDivert capture filters. STRICT never narrows them
        // (capture without desync is harmless; parity with Flowseal);
        // GAME widens them by the game port specs.
        if is_game {
            args.push(format!(
                "--wf-tcp-out=80,443,2053,2083,2087,2096,8443,{}",
                game_tcp
            ));
            args.push(format!(
                "--wf-udp-out=443,19294-19344,50000-65535,{}",
                game_udp
            ));
        } else {
            args.push("--wf-tcp-out=80,443,2053,2083,2087,2096,8443".into());
            args.push("--wf-udp-out=443,19294-19344,50000-65535".into());
        }

        // The window-size preset's two engine-wide prerequisites. They
        // are global flags, so they must be emitted next to the capture
        // filters, not inside the preset's section. See
        // wssize_needs_globals for why each one is mandatory. Both are
        // last in this block on purpose: the capture filters above are
        // the ones every preset shares, so the diff for any other
        // preset stays empty.
        if wssize {
            // Intercept bare ACKs. Without this the preset never sees
            // the packets whose window it rewrites.
            args.push("--wf-tcp-empty=1".into());
            // Let hostlist filters work in the profile's zero phase.
            // Without this the googlevideo-only gate does not hold and
            // the preset would cut speed for every TLS host it sees.
            args.push("--ipcache-hostname=1".into());
        }

        // UDP fake payloads, mirrored from the flagship's sections. Without
        // them the UDP sections below would have no blob to send; the
        // files live in bin/ next to the engine, same as the flagship.
        args.push("--blob=discord_udp:@ACTIVE_DISCORD_UDP.bin".into());
        args.push("--blob=quic_google:@quic_initial_www_google_com.bin".into());
        if is_game {
            args.push("--blob=game_udp:@ACTIVE_GAME_UDP.bin".into());
        }

        // The preset's TLS desync pair: identical parameters in the
        // FULL section and in both STRICT gated sections. The mode
        // changes WHERE desync applies, never HOW it desyncs.
        //
        // Three fooling options ride on the fake. They answer
        // different checks, so all three stay together:
        //   tcp_md5        - adds a TCP MD5 signature option. Two
        //                    effects, one solid and one claimed: the
        //                    server did not negotiate MD5, so it
        //                    ignores the segment, which is what a fake
        //                    wants anyway; and the reference presets
        //                    carry it on the theory that a DPI treats
        //                    an MD5-signed packet as authenticated and
        //                    skips deep inspection. The first is how
        //                    TCP works, the second is the reference's
        //                    rationale and is not something we measured.
        //   tcp_ts=-600000 - shifts the timestamp option by 600000 ms,
        //                    i.e. ten minutes into the past. A peer
        //                    that validates timestamps (PAWS) then
        //                    treats the decoy as an old duplicate for
        //                    its sequence number and discards it, so
        //                    the DPI sees the fake while the server
        //                    keeps using the real packet.
        //   ip_id=zero     - zeroes the IPv4 identification field,
        //                    which is the form Windows and Linux emit
        //                    for atomic datagrams (DF set). The decoy
        //                    then carries the same identification
        //                    shape as ordinary traffic.
        // tcp_ts is a no-op when the connection has no timestamp
        // option (apply_fooling logs and moves on), so a client that
        // disabled timestamps loses nothing else. ip_id=zero does not
        // collide with the ipfrag preset: rawsend_dissect_ipfrag
        // already replaces a zero id with a random one because
        // fragments with id 0 are dropped.
        let fake_tls = "--lua-desync=fake:blob=fake_default_tls:tcp_md5:tls_mod=rnd,rndsni,dupsid:tcp_ts=-600000:ip_id=zero";
        let multisplit =
            "--lua-desync=multisplit:pos=2:seqovl=5:seqovl_pattern=0x1603030000";
        // The syndata preset's extra instance: same fake blob and
        // mutation as fake_tls, but delivered inside the SYN packet.
        // Placed before the section's payload lines (see below), so
        // no --payload restriction applies to it.
        let syndata_spec =
            "--lua-desync=syndata:blob=fake_default_tls:tcp_md5:tls_mod=rnd,rndsni,dupsid:tcp_ts=-600000:ip_id=zero";

        // Exclusion lines, split in the two families because the auto
        // gate already emits the host pair and the game sections carry
        // the ipset pair themselves. Order copies the way Flowseal's
        // --template=i imports them: host excludes, then address
        // excludes.
        let host_exclude_lines: Vec<String> = vec![
            format!("--hostlist-exclude={}", lists.host_exclude),
            format!("--hostlist-exclude={}", lists.host_exclude_user),
        ];
        let ipset_exclude_lines: Vec<String> = vec![
            format!("--ipset-exclude={}", lists.ipset_exclude),
            format!("--ipset-exclude={}", lists.ipset_exclude_user),
        ];
        let mut exclude_lines: Vec<String> =
            Vec::with_capacity(host_exclude_lines.len() + ipset_exclude_lines.len());
        exclude_lines.extend(host_exclude_lines.iter().cloned());
        exclude_lines.extend(ipset_exclude_lines.iter().cloned());

        // Include lines for the QUIC section: unlike the TCP section,
        // this section is gated by the lists themselves at all times,
        // not by the auto feature.
        let include_lines: Vec<String> = vec![
            format!("--hostlist={}", lists.general),
            format!("--hostlist={}", lists.general_user),
        ];

        // Window-size profile. Emitted in BOTH modes, because the two
        // engine globals above are emitted in both as well: a preset
        // whose globals are on but whose profile is missing would cost
        // the extra packet interception for nothing.
        //
        // Position is load-bearing: the engine takes the first profile
        // whose filters match and stops scanning. The main TCP section
        // in FULL matches every TLS host on 443, so a WS profile after
        // it would never see a googlevideo connection. Flowseal places
        // its GooglevideoWS profile in the same spot, ahead of Domain
        // Quic and Domain TLS.
        //
        // The body deliberately carries NO leading `--new`: the very
        // first profile of an argument list is implicit, and opening it
        // with `--new=...` would leave an empty profile in front of it.
        // The caller closes the profile by
        // opening the next one.
        let push_wssize_section = |args: &mut Vec<String>| {
            // Label the implicit profile so the engine log names it.
            // `--name` only sets the current profile's name; it does NOT
            // open a new profile, so it is the one header that is safe
            // on the implicit first profile.
            args.push("--name=googlevideo_ws".into());
            // Narrow on purpose: this profile must claim only video
            // delivery, nothing else on the machine.
            args.push("--filter-tcp=443".into());
            args.push("--hostlist-domains=googlevideo.com".into());
            // Positions opened into the past so the profile sees the
            // connection from its SYN once the hostname is cached. The
            // first connection is only seen from ClientHello - that is
            // the one the retry breaks, which is what fills the cache.
            args.push("--payload=all".into());
            args.push("--in-range=-s1".into());
            args.push("--lua-desync=wssize_first_retry".into());
            args.push("--lua-desync=wssize_compensate".into());
            // Back to unrestricted positions for the window rewrite: it
            // must apply to the SYN and to the ACKs that follow, not
            // only to the beginning of the flow.
            args.push("--in-range=x".into());
            // The stock wssize from zapret-antidpi.lua. wsize=1, scale=1
            // follows the preset's reference; the manual calls
            // wsize=1:scale=6 typical, and wsize is deliberately not
            // lowered because a zero window would stop the transfer
            // outright. The release happens at the cutoff in
            // wssize_compensate, not here.
            args.push("--lua-desync=wssize:wsize=1:scale=1".into());
            // The ClientHello split. midsld-1 cuts one byte inside the
            // second-level label, so the SNI does not survive in one
            // segment for a DPI that reassembles only partially.
            args.push("--payload=tls_client_hello".into());
            args.push("--lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero".into());
        };

        if is_strict {
            // STRICT (design variant A): the ungated TCP section is
            // replaced by two gated sections on port 443 only, so
            // desync touches YouTube/Discord traffic and nothing
            // else. No port 80, no http_req pair, no Cloudflare
            // ports. The lua-init lines move in front of the sections:
            // their FULL position was inside the unnamed first
            // section, which STRICT does not have; the flagship
            // places --lua-init before all sections, so this follows
            // its proven layout.
            if let Some(init) = lib_init {
                args.push(init.into());
            }
            // Antidpi between lib and preset: the preset loads last
            // so its fake()/multisplit() overrides win (order is
            // load-bearing — the flagship and the imported builders
            // use the same lib → antidpi order).
            if let Some(init) = antidpi_init {
                args.push(init.into());
            }
            if let Some(init) = preset_init {
                args.push(init.into());
            }
            // The WS profile must come before every other section: it is
            // the only one narrow enough to be claimed first, and in
            // STRICT it matters even more than in FULL, because
            // google_tcp matches list-google, which contains
            // googlevideo.com. A WS section placed after google_tcp
            // would never be reached. The --lua-init lines above are
            // executed once at startup, so their position relative to
            // the sections does not matter.
            if wssize {
                push_wssize_section(&mut args);
            }
            args.push("--new=discord_tcp".into());
            args.push("--filter-tcp=443".into());
            args.push(format!(
                "--hostlist-domains={}",
                Self::DISCORD_MEDIA_DOMAINS
            ));
            // discord_tcp stays free of excludes on purpose: it is
            // already gated by --hostlist-domains=discord.media, and
            // Flowseal's Discord Media section carries no --import
            // either, so it never gets the template's lists.
            if syndata {
                args.push(syndata_spec.into());
            }
            args.push("--payload=tls_client_hello".into());
            args.push(fake_tls.into());
            args.push("--payload=tls_client_hello".into());
            args.push(multisplit.into());
            args.push("--new=google_tcp".into());
            args.push("--filter-tcp=443".into());
            args.push(format!("--hostlist={}", google_list));
            // No excludes needed: this section only matches
            // list-google.txt, which shares nothing with the
            // exclusion lists. Flowseal's Youtube section has no
            // --import either.
            if syndata {
                args.push(syndata_spec.into());
            }
            args.push("--payload=tls_client_hello".into());
            args.push(fake_tls.into());
            args.push("--payload=tls_client_hello".into());
            args.push(multisplit.into());
        } else {
            // Window-size profile, FIRST among FULL's sections for the
            // same reason as in STRICT. See push_wssize_section. The
            // closing --new is needed here (STRICT gets one from its
            // `--new=discord_tcp`): in FULL the main section is a bare
            // `--filter-tcp=...` that relies on being the implicit
            // first profile, so without the separator the WS profile
            // would swallow it.
            //
            // The three lua-init lines move up here for this preset and
            // are skipped in the main section below, so they appear
            // exactly once but BEFORE the first profile. FULL's
            // historical layout declares them inside the main section;
            // that works only because that section is the first
            // profile. With a profile in front, relying on "lua-init is
            // executed at startup anyway" would be a guess about
            // parse order, and the reference puts init first.
            if wssize {
                if let Some(init) = lib_init {
                    args.push(init.into());
                }
                if let Some(init) = antidpi_init {
                    args.push(init.into());
                }
                if let Some(init) = preset_init {
                    args.push(init.into());
                }
                push_wssize_section(&mut args);
                args.push("--new".into());
            }
            // FULL (and the GAME base): the historical ungated TCP
            // section. With auto None it differs from the historical
            // list only by the exclusion lines, which the historical
            // list was missing (that is the bug this fixes).
            args.push("--filter-tcp=80,443,2053,2083,2087,2096,8443".into());
            if auto.is_some() {
                // Auto-hostlist gating (design §3), right after the
                // filter, before the payload lines: listed hosts get
                // desync immediately, unlisted ones go through the
                // engine's failure detector and are learned into the
                // auto file. list-google is part of the gate on
                // purpose, not an option: youtube/googlevideo live
                // only in list-google, and without it a YouTube
                // preset would route its own traffic through the
                // failure detector (and the auto-tune probes with
                // it) instead of the immediate include.
                args.push(format!("--hostlist={}", lists.general));
                args.push(format!("--hostlist={}", lists.general_user));
                args.push(format!("--hostlist={}", google_list));
            }
            // Exclusions come next and are NOT conditional on the
            // gate: they must be there whether the auto-hostlist is
            // on or off, or a preset without the gate desyncs Steam,
            // NVIDIA and Visual Studio traffic as well.
            args.extend(exclude_lines.iter().cloned());
            if let Some(auto) = auto {
                args.push(format!("--hostlist-auto={}", auto.auto_path));
            }
            // The lua-init lines are emitted above, before the WS
            // profile, when this preset is the window-size one; for
            // every other preset they stay here, in their historical
            // spot inside the implicit first section.
            if !wssize {
                if let Some(init) = lib_init {
                    args.push(init.into());
                }
                // Antidpi between lib and preset: the preset loads last
                // so its fake()/multisplit() overrides win (order is
                // load-bearing — the flagship and the imported builders
                // use the same lib → antidpi order).
                if let Some(init) = antidpi_init {
                    args.push(init.into());
                }
                if let Some(init) = preset_init {
                    args.push(init.into());
                }
            }
            if syndata {
                args.push(syndata_spec.into());
            }
            args.push("--payload=tls_client_hello".into());
            args.push(fake_tls.into());
            args.push("--payload=http_req".into());
            args.push("--lua-desync=fake:blob=fake_default_http:tcp_md5:tcp_ts=-600000:ip_id=zero".into());
            args.push("--payload=tls_client_hello,http_req".into());
            args.push(multisplit.into());
        }

        // UDP sections. Previously branch 4 captured voice/QUIC UDP via
        // --wf-udp-out but defined no --filter-udp section, so Discord
        // voice and YouTube QUIC passed through untouched: voice did
        // not work on any discovered preset. These two sections mirror
        // the flagship's discord_voice and quic_youtube sections (same
        // blobs, same repeats). Caveat: presets whose
        // fake() loops (yt4k, tspu-max) triple the UDP fakes too
        // (voice: up to 72 in a burst at flow start, out-range
        // n1-n4 x 18, ~86 KB; QUIC: 33 per Initial, vs the
        // flagship's 6/11), and sites-light's pass-through fake()
        // leaves UDP unprotected by design.
        args.push("--new=discord_voice".into());
        args.push("--filter-udp=19294-19344,50000-65535".into());
        // L7 gate, copied from Flowseal's Discord Voice. Without it
        // the section fakes EVERY outgoing datagram in 50000-65535
        // (six decoys per flow start, --out-range=n1-n4): game
        // traffic, WebRTC, plain DNS-over-UDP and anything else a
        // program picks in that range gets six forged packets before
        // its own. With the gate only datagrams the engine recognises
        // as Discord IP discovery or STUN are touched, which is what
        // Discord voice actually sends.
        //
        // The risk this accepts: if L7 detection misses a real voice
        // datagram, that flow gets no decoy. Flowseal ships the same
        // gate on the same section, and Discord voice is built on
        // exactly these two protocols, so a miss is not expected.
        args.push("--filter-l7=discord,stun".into());
        // No excludes here: Flowseal's Discord Voice section carries
        // no --import either, and a hostname is unknown for a UDP
        // flow anyway.
        args.push("--payload=all".into());
        args.push("--out-range=n1-n4".into());
        args.push("--lua-desync=fake:blob=discord_udp:repeats=6".into());
        if !is_strict {
            // STRICT drops the quic section entirely (parity with
            // Flowseal STRICT): YouTube over QUIC gets no desync and
            // the browser is expected to fall back to TCP. The voice
            // section above stays: voice is Discord.
            args.push("--new=quic".into());
            args.push("--filter-udp=443".into());
            // Host gate, copied from Flowseal's Domain Quic. Without it
            // this section fakes every QUIC Initial on the machine:
            // eleven decoys for each connection to any site that uses
            // QUIC, whether or not the preset was meant to touch it.
            // Flowseal's section is gated by list-general plus
            // list-google; ours uses the same two lists, so the preset
            // covers exactly the hosts it names.
            //
            // The gate is unconditional, unlike the TCP section's: it
            // is what keeps the section narrow, not the auto-hostlist
            // feature, so it stays on with auto off. list-google is
            // here for the same reason as in the TCP gate: YouTube
            // serves video over QUIC from googlevideo.com, which lives
            // only in list-google, and this preset exists for it.
            args.extend(include_lines.iter().cloned());
            args.push(format!("--hostlist={}", google_list));
            // Flowseal's Domain Quic section imports the template
            // (--import=h), so it carries both exclusion families.
            args.extend(exclude_lines.iter().cloned());
            args.push("--payload=quic_initial".into());
            args.push("--lua-desync=fake:blob=quic_google:repeats=11".into());
            // The fakes are decoys; this line touches the REAL Initial.
            // A QUIC client pads its Initial to at least 1200 bytes and
            // usually stops right there, which gives a DPI a stable
            // length to fingerprint. Growing the payload by 32 bytes
            // (only inside the 1200..1300 window, so it never touches
            // the small decoys or the server's own Initials) breaks
            // that length match without touching the encrypted body:
            // the extra bytes are appended after the packet the server
            // parses.
            args
                .push("--lua-desync=udplen:increment=32:min=1200:max=1300".into());
        }

        if is_game {
            // GAME sections go after the base sections (same order
            // as Flowseal). The game range overlaps base ports
            // (2053, 2083, 2087, 2096, 8443); which section the
            // engine picks on overlap is an upstream assumption
            // (first fully matching section), not a verified fact —
            // see the design draft's open checks. Both sections call
            // the neutral fake_plain() from zapret-lib.lua, never the
            // preset's fake(): game behaviour stays identical on
            // every preset (no yt4k triple send, no sites-light
            // pass-through).
            args.push("--new=game_tcp".into());
            args.push(format!("--filter-tcp={}", game_tcp));
            args.push(format!("--ipset={}", ipset_all));
            args.extend(ipset_exclude_lines.iter().cloned());
            args.push("--payload=tls_client_hello,http_req".into());
            args.push("--lua-desync=fake_plain:blob=fake_default_tls".into());
            args.push("--new=game_udp".into());
            args.push(format!("--filter-udp={}", game_udp));
            args.push(format!("--ipset={}", ipset_all));
            args.extend(ipset_exclude_lines.iter().cloned());
            args.push("--payload=all".into());
            args.push("--out-range=n1-n3".into());
            args.push("--lua-desync=fake_plain:blob=game_udp:repeats=12".into());
        }

        args
    }

    fn ensure_user_lists_exist(lists_dir: &Path) {
        if !lists_dir.exists() {
            let _ = std::fs::create_dir_all(lists_dir);
        }
        let defaults = [
            ("list-general-user.txt", "domain.example.abc\n"),
            ("list-exclude-user.txt", "domain.example.abc\n"),
            ("ipset-exclude-user.txt", "203.0.113.113/32\n"),
        ];
        for (filename, default_content) in defaults {
            let file_path = lists_dir.join(filename);
            if !file_path.exists() {
                let _ = std::fs::write(&file_path, default_content);
            }
        }
        // Auto-hostlist (design §3, critical invariant): the file
        // must exist before any engine start that passes
        // --hostlist-auto. Plain hostlists are fatal to the engine
        // when missing ("failed to register hostlist" on the pinned
        // binary), and the Windows builds' behavior for a missing
        // auto file is not something to discover in production, so
        // the app creates the file itself — empty apart from the
        // explanatory header — and never overwrites an existing one.
        let auto_path = lists_dir.join(AUTO_HOSTLIST_FILE);
        if !auto_path.exists() {
            let _ = std::fs::write(&auto_path, AUTO_HOSTLIST_HEADER);
        }
    }

    fn emit_state_change(&self, state: SupervisorState) {
        self.sink.emit_state_changed(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_requires_a_complete_line_from_this_launch() {
        let old = CaptureSignal::default();
        let current = CaptureSignal::default();
        old.observe("windivert initialized. capture is started.");
        for line in ["windivert initialized.", "WinDivert: error opening filter",
                     "log: windivert initialized. capture is started.",
                     "windivert initialized. capture is started. [truncated]"] {
            current.observe(line);
        }
        assert!(!current.0.load(Ordering::Acquire));
        current.clone().observe("WinDivert initialized. Capture is started.\r");
        assert!(current.0.load(Ordering::Acquire));
        assert_eq!(current.state(None), CaptureState::Exited);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn capture_checks_real_child_exit_before_the_monitor_tick() {
        use std::process::Stdio;
        // A harmless child emits the same line and waits for stdin EOF.
        let mut child = tokio::process::Command::new("cmd.exe")
            .args(["/d", "/q", "/c", "echo windivert initialized. capture is started.&set /p x=&exit /b 17"])
            .creation_flags(0x08000000).kill_on_drop(true)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let signal = CaptureSignal::default();
        assert_eq!(signal.state(Some(&mut child)), CaptureState::Pending);
        tokio::time::timeout(Duration::from_secs(5), async {
            let line = read_engine_line(&mut reader, &mut Vec::new()).await.unwrap().unwrap();
            signal.observe(&line);
            assert_eq!(signal.state(Some(&mut child)), CaptureState::Ready);
            drop(child.stdin.take());
            while signal.state(Some(&mut child)) != CaptureState::Exited {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(child.try_wait().unwrap().unwrap().code(), Some(17));
        }).await.unwrap();
    }

    fn log_line(timestamp: u64) -> LogCommand {
        LogCommand::Line(LogEntry { timestamp, level: "info".into(), message: String::new(), sequence: None })
    }

    #[tokio::test]
    async fn log_batches_preserve_order_and_flush_on_close() {
        let (tx, rx) = channel(1105);
        let ring = Arc::default();
        for timestamp in 0..1105 { tx.try_send(log_line(timestamp)).unwrap(); }
        drop(tx);
        Supervisor::run_log_worker(rx, Arc::clone(&ring), SinkSlot::new()).await;
        let logs = ring.lock();
        assert_eq!(logs.iter().map(|e| e.timestamp).collect::<Vec<_>>(), (105..1105).collect::<Vec<_>>());
        assert_eq!(logs.back().unwrap().sequence.unwrap() - logs.front().unwrap().sequence.unwrap(), 999);
    }

    #[tokio::test]
    async fn clearing_queued_logs_keeps_only_entries_after_the_barrier() {
        let (tx, rx) = channel(110);
        let (done, cleared) = oneshot::channel();
        let ring = Arc::default();
        for timestamp in 0..105 { tx.try_send(log_line(timestamp)).unwrap(); }
        tx.try_send(LogCommand::Clear(done)).unwrap();
        tx.try_send(log_line(105)).unwrap();
        drop(tx);
        Supervisor::run_log_worker(rx, Arc::clone(&ring), SinkSlot::new()).await;
        let through = cleared.await.unwrap();
        let logs = ring.lock();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].timestamp, 105);
        assert_eq!(logs[0].sequence, Some(through + 1));
    }

    #[test]
    fn test_windivert_in_use_line_classification() {
        // The exact engine line for FWP_E_IN_USE (FormatMessageA, English).
        assert!(is_windivert_in_use_line(
            "windivert: error opening filter: the object is referenced by other objects so cannot be deleted."
        ));
        // Other open-filter failures are not the in-use variant.
        assert!(!is_windivert_in_use_line(
            "windivert: error opening filter: access is denied."
        ));
        assert!(!is_windivert_in_use_line(
            "windivert: error opening filter: the system cannot find the file specified."
        ));
        // Unrelated lines never match.
        assert!(!is_windivert_in_use_line("windivert initialized. capture is started."));
        assert!(!is_windivert_in_use_line("referenced by other objects"));
        assert!(!is_windivert_in_use_line(
            "error opening filter: the object is referenced by other objects so cannot be deleted."
        ));
    }

    #[test]
    fn test_strict_split_tunnel_must_preserve_wf_filters() {
        let args = vec![
            "--wf-tcp=80,443".to_string(),
            "--wf-udp=443,50000-65535".to_string(),
            "--filter-tcp=80,443".to_string(),
            "--hostlist=lists/list-general.txt".to_string(),
            "--dpi-desync=fake".to_string(),
            "--new".to_string(),
            "--filter-tcp=443".to_string(),
            "--hostlist=lists/list-google.txt".to_string(),
            "--dpi-desync=fake".to_string(),
            "--new".to_string(),
            "--filter-udp=50000-65535".to_string(),
            "--dpi-desync=fake".to_string(),
        ];

        let wf_tcp = "--wf-tcp=80,443".to_string();
        let wf_udp = "--wf-udp=443,19294-19344,50000-65535".to_string();

        let mut filtered = Vec::new();
        let mut current_block = Vec::new();
        for arg in args {
            if arg == "--new" {
                let has_general = current_block.iter().any(|a: &String| a.contains("list-general.txt") || a.contains("ipset-all.txt"));
                if !has_general {
                    if !filtered.is_empty() {
                        filtered.push("--new".to_string());
                    }
                    filtered.extend(current_block);
                }
                current_block = Vec::new();
            } else if !arg.starts_with("--wf-tcp") && !arg.starts_with("--wf-udp") {
                current_block.push(arg);
            }
        }
        if !current_block.is_empty() {
            let has_general = current_block.iter().any(|a: &String| a.contains("list-general.txt") || a.contains("ipset-all.txt"));
            if !has_general {
                if !filtered.is_empty() {
                    filtered.push("--new".to_string());
                }
                filtered.extend(current_block);
            }
        }
        let mut final_args = vec![wf_tcp.clone(), wf_udp.clone()];
        final_args.extend(filtered);

        assert!(final_args.len() >= 2);
        assert_eq!(final_args[0], wf_tcp);
        assert_eq!(final_args[1], wf_udp);
        assert!(!final_args.iter().any(|a| a.contains("list-general.txt")));
        assert!(final_args.iter().any(|a| a.contains("list-google.txt")));
        assert!(final_args.iter().any(|a| a.contains("50000-65535")));
    }

    /// Shared inputs for the branch-4 builder tests: the bin copies of
    /// both scripts loaded relatively, default game port specs, and
    /// bundled list paths (the l() relative form).
    fn lua_test_args(
        mode: crate::platform::settings::SplitTunnelMode,
    ) -> Vec<String> {
        let lists = lua_test_lists();
        Supervisor::build_lua_preset_args(
            mode,
            "1024-65535",
            "1024-65535",
            Some("--lua-init=@zapret-lib.lua"),
            Some("--lua-init=@zapret-antidpi.lua"),
            Some("--lua-init=@zapret-yt4k.lua"),
            "lists/list-google.txt",
            "lists/ipset-all.txt",
            None,
            &lists,
            false,
            false,
        )
    }

    #[test]
    fn test_lua_full_mode_emits_historical_branch4_args_with_exclusions() {
        // FULL is the anchor: byte for byte the list branch 4 builds
        // today, including the antidpi init between lib and preset and
        // the exclusion lists every TCP/UDP section now carries.
        let expected: Vec<String> = [
            "--wf-tcp-out=80,443,2053,2083,2087,2096,8443",
            "--wf-udp-out=443,19294-19344,50000-65535",
            "--blob=discord_udp:@ACTIVE_DISCORD_UDP.bin",
            "--blob=quic_google:@quic_initial_www_google_com.bin",
            "--filter-tcp=80,443,2053,2083,2087,2096,8443",
            "--hostlist-exclude=lists/list-exclude.txt",
            "--hostlist-exclude=lists/list-exclude-user.txt",
            "--ipset-exclude=lists/ipset-exclude.txt",
            "--ipset-exclude=lists/ipset-exclude-user.txt",
            "--lua-init=@zapret-lib.lua",
            "--lua-init=@zapret-antidpi.lua",
            "--lua-init=@zapret-yt4k.lua",
            "--payload=tls_client_hello",
            "--lua-desync=fake:blob=fake_default_tls:tcp_md5:tls_mod=rnd,rndsni,dupsid:tcp_ts=-600000:ip_id=zero",
            "--payload=http_req",
            "--lua-desync=fake:blob=fake_default_http:tcp_md5:tcp_ts=-600000:ip_id=zero",
            "--payload=tls_client_hello,http_req",
            "--lua-desync=multisplit:pos=2:seqovl=5:seqovl_pattern=0x1603030000",
            "--new=discord_voice",
            "--filter-udp=19294-19344,50000-65535",
            "--filter-l7=discord,stun",
            "--payload=all",
            "--out-range=n1-n4",
            "--lua-desync=fake:blob=discord_udp:repeats=6",
            "--new=quic",
            "--filter-udp=443",
            "--hostlist=lists/list-general.txt",
            "--hostlist=lists/list-general-user.txt",
            "--hostlist=lists/list-google.txt",
            "--hostlist-exclude=lists/list-exclude.txt",
            "--hostlist-exclude=lists/list-exclude-user.txt",
            "--ipset-exclude=lists/ipset-exclude.txt",
            "--ipset-exclude=lists/ipset-exclude-user.txt",
            "--payload=quic_initial",
            "--lua-desync=fake:blob=quic_google:repeats=11",
            "--lua-desync=udplen:increment=32:min=1200:max=1300",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let args = lua_test_args(crate::platform::settings::SplitTunnelMode::Full);
        assert_eq!(args, expected);
    }

    #[test]
    fn test_lua_antidpi_loads_between_lib_and_preset() {
        // The load order is load-bearing: the preset must come last
        // so its fake()/multisplit() overrides win over antidpi's.
        // Both insertion points (FULL's in-section inits and
        // STRICT's front-loaded inits) must keep it.
        use crate::platform::settings::SplitTunnelMode;
        for mode in [SplitTunnelMode::Full, SplitTunnelMode::Strict] {
            let args = lua_test_args(mode);
            let lib = args
                .iter()
                .position(|a| a == "--lua-init=@zapret-lib.lua")
                .unwrap();
            let antidpi = args
                .iter()
                .position(|a| a == "--lua-init=@zapret-antidpi.lua")
                .unwrap();
            let preset = args
                .iter()
                .position(|a| a == "--lua-init=@zapret-yt4k.lua")
                .unwrap();
            assert!(
                lib < antidpi && antidpi < preset,
                "lib={lib} antidpi={antidpi} preset={preset}"
            );
        }
    }

    #[test]
    fn test_lua_syndata_preset_adds_syn_instance_before_payloads() {
        use crate::platform::settings::SplitTunnelMode;
        const SYNDATA_SPEC: &str = "--lua-desync=syndata:blob=fake_default_tls:tcp_md5:tls_mod=rnd,rndsni,dupsid:tcp_ts=-600000:ip_id=zero";
        let build = |mode: SplitTunnelMode| {
            let lists = lua_test_lists();
            Supervisor::build_lua_preset_args(
                mode,
                "1024-65535",
                "1024-65535",
                Some("--lua-init=@zapret-lib.lua"),
                Some("--lua-init=@zapret-antidpi.lua"),
                Some("--lua-init=@zapret-syndata.lua"),
                "lists/list-google.txt",
                "lists/ipset-all.txt",
                None,
                &lists,
                true,
                false,
            )
        };
        let count = |args: &[String]| args.iter().filter(|a| a.as_str() == SYNDATA_SPEC).count();

        // FULL: exactly one instance, after the preset init and
        // before the first payload-bound instance (no --payload
        // restriction may precede it, or it would never see a SYN).
        let full = build(SplitTunnelMode::Full);
        assert_eq!(count(&full), 1);
        let syn_idx = full.iter().position(|a| a == SYNDATA_SPEC).unwrap();
        let init_idx = full
            .iter()
            .position(|a| a == "--lua-init=@zapret-syndata.lua")
            .unwrap();
        let payload_idx = full
            .iter()
            .position(|a| a.starts_with("--payload="))
            .unwrap();
        assert!(init_idx < syn_idx && syn_idx < payload_idx);
        // Without the flag the instance is absent (existing presets
        // are byte-identical, as pinned by the FULL test above).
        assert_eq!(count(&lua_test_args(SplitTunnelMode::Full)), 0);

        // STRICT: one instance per gated TCP section.
        let strict = build(SplitTunnelMode::Strict);
        assert_eq!(count(&strict), 2);

        // GAME: still exactly one (the main section); the game
        // sections keep fake_plain and get no syndata.
        let game = build(SplitTunnelMode::GameMode);
        assert_eq!(count(&game), 1);
        assert!(game
            .iter()
            .any(|a| a == "--lua-desync=fake_plain:blob=fake_default_tls"));
    }

    #[test]
    fn test_lua_syndata_preset_stays_behind_auto_gate() {
        use crate::platform::settings::SplitTunnelMode;
        const SYNDATA_SPEC: &str = "--lua-desync=syndata:blob=fake_default_tls:tcp_md5:tls_mod=rnd,rndsni,dupsid:tcp_ts=-600000:ip_id=zero";
        // With auto-hostlist on (FULL and GAME share the gated main
        // section), the instance must stay behind the WHOLE gate -
        // the three includes, the four exclusion lists and the auto
        // line - and still ahead of the first payload line,
        // so no hostlist restriction applies to it either.
        let auto = lua_test_auto();
        let lists = lua_test_lists();
        let gate: Vec<String> = vec![
            format!("--hostlist={}", lists.general),
            format!("--hostlist={}", lists.general_user),
            "--hostlist=lists/list-google.txt".to_string(),
            format!("--hostlist-exclude={}", lists.host_exclude),
            format!("--hostlist-exclude={}", lists.host_exclude_user),
            format!("--ipset-exclude={}", lists.ipset_exclude),
            format!("--ipset-exclude={}", lists.ipset_exclude_user),
            format!("--hostlist-auto={}", auto.auto_path),
        ];
        for mode in [SplitTunnelMode::Full, SplitTunnelMode::GameMode] {
            let args = Supervisor::build_lua_preset_args(
                mode,
                "1024-65535",
                "1024-65535",
                Some("--lua-init=@zapret-lib.lua"),
                Some("--lua-init=@zapret-antidpi.lua"),
                Some("--lua-init=@zapret-syndata.lua"),
                "lists/list-google.txt",
                "lists/ipset-all.txt",
                Some(&auto),
                &lists,
                true,
                false,
            );
            assert_eq!(
                args.iter().filter(|a| a.as_str() == SYNDATA_SPEC).count(),
                1,
                "{:?}: syndata count with auto",
                mode
            );
            let syn_idx = args.iter().position(|a| a == SYNDATA_SPEC).unwrap();
            let last_gate_idx = gate
                .iter()
                .map(|g| {
                    args.iter()
                        .position(|a| a == g)
                        .unwrap_or_else(|| panic!("{:?}: gate line {} missing", mode, g))
                })
                .max()
                .unwrap();
            let payload_idx = args
                .iter()
                .position(|a| a.starts_with("--payload="))
                .unwrap();
            assert!(
                last_gate_idx < syn_idx && syn_idx < payload_idx,
                "{:?}: syndata must sit after the whole auto gate and before the first payload line",
                mode
            );
        }
    }

    #[test]
    fn test_lua_strict_mode_gates_tcp_and_drops_quic() {
        let args = lua_test_args(crate::platform::settings::SplitTunnelMode::Strict);

        // Root capture filters are NOT narrowed (Flowseal parity).
        assert_eq!(args[0], "--wf-tcp-out=80,443,2053,2083,2087,2096,8443");
        assert_eq!(args[1], "--wf-udp-out=443,19294-19344,50000-65535");

        // No ungated TCP section survives: the only --filter-tcp
        // values are the two gated 443 sections.
        assert!(!args
            .iter()
            .any(|a| a == "--filter-tcp=80,443,2053,2083,2087,2096,8443"));
        let tcp_filters: Vec<&String> = args
            .iter()
            .filter(|a| a.starts_with("--filter-tcp="))
            .collect();
        assert_eq!(tcp_filters.len(), 2);
        assert!(tcp_filters.iter().all(|a| *a == "--filter-tcp=443"));

        // No http_req pair anywhere (neither the standalone payload
        // nor the combined one from FULL).
        assert!(!args.iter().any(|a| a.contains("http_req")));

        // Both gated sections exist with their gates.
        assert!(args.iter().any(|a| a == "--new=discord_tcp"));
        assert!(args.iter().any(|a| a
            == &format!(
                "--hostlist-domains={}",
                Supervisor::DISCORD_MEDIA_DOMAINS
            )));
        assert!(args.iter().any(|a| a == "--new=google_tcp"));
        assert!(args
            .iter()
            .any(|a| a == "--hostlist=lists/list-google.txt"));

        // The lua-init lines precede the first gated section.
        let lib_idx = args
            .iter()
            .position(|a| a == "--lua-init=@zapret-lib.lua")
            .expect("lib init present");
        let first_section_idx = args
            .iter()
            .position(|a| a == "--new=discord_tcp")
            .expect("discord_tcp present");
        assert!(lib_idx < first_section_idx);

        // Voice stays; the quic section is gone entirely.
        assert!(args.iter().any(|a| a == "--new=discord_voice"));
        assert!(!args.iter().any(|a| a == "--new=quic"));
        assert!(!args.iter().any(|a| a == "--payload=quic_initial"));
    }

    /// Linux wiring (phase 1, step 3): the port sets translated to
    /// nftables rules must be EXACTLY the wf capture sets the builders
    /// emit for every tunnel mode — no wider (foreign traffic would be
    /// queued), no narrower (the mode would silently under-capture).
    /// Compared token for token against the wf specs as written.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_linux_nft_sets_equal_builder_wf_sets() {
        use crate::platform::nftables;
        use crate::platform::settings::SplitTunnelMode;

        let cases = [
            (SplitTunnelMode::Full, "80,443,2053,2083,2087,2096,8443", "443,19294-19344,50000-65535"),
            (SplitTunnelMode::Strict, "80,443,2053,2083,2087,2096,8443", "443,19294-19344,50000-65535"),
            (
                SplitTunnelMode::GameMode,
                "80,443,2053,2083,2087,2096,8443,1024-65535",
                "443,19294-19344,50000-65535,1024-65535",
            ),
        ];
        for (mode, wf_tcp, wf_udp) in cases {
            let args = lua_test_args(mode);
            let original_sets = nftables::extract_wf_port_sets(&args);
            assert_eq!(original_sets.tcp.join(","), wf_tcp, "wf source drifted for {:?}", mode);
            assert_eq!(original_sets.udp.join(","), wf_udp, "wf source drifted for {:?}", mode);

            let rewritten = nftables::rewrite_args_for_nfqws2(args);
            assert_eq!(rewritten.port_sets, original_sets, "translation changed the sets for {:?}", mode);
            assert!(!rewritten.args.iter().any(|a| a.starts_with("--wf-")));
            assert_eq!(
                rewritten.args.iter().filter(|a| a.starts_with("--qnum=")).count(),
                1
            );
            // The install commands queue exactly those ports.
            let cmds = nftables::build_install_commands(&rewritten.port_sets, rewritten.queue_num);
            let joined: Vec<String> = cmds.iter().flatten().cloned().collect();
            for token in original_sets.tcp.iter().chain(original_sets.udp.iter()) {
                assert!(
                    joined.iter().any(|a| a.contains(token.as_str())),
                    "port token {} missing from nft commands for {:?}",
                    token,
                    mode
                );
            }
        }

        // The flagship builder takes the same path (its wf pair is at
        // the head of the list).
        let ultimate = Supervisor::build_zapret2_ru_ultimate_args(
            std::path::Path::new("bin"),
            std::path::Path::new("lists"),
            &AppSettings::default(),
        );
        let rewritten = nftables::rewrite_args_for_nfqws2(ultimate);
        assert_eq!(rewritten.port_sets.tcp.join(","), "80,443,2053,2083,2087,2096,8443");
        assert_eq!(rewritten.port_sets.udp.join(","), "443,19294-19344,50000-65535");
        assert!(!rewritten.args.iter().any(|a| a.starts_with("--wf-")));
    }

    #[test]
    fn test_lua_game_mode_extends_full_with_game_sections() {
        let args =
            lua_test_args(crate::platform::settings::SplitTunnelMode::GameMode);

        // Capture filters widened by the game specs.
        assert_eq!(
            args[0],
            "--wf-tcp-out=80,443,2053,2083,2087,2096,8443,1024-65535"
        );
        assert_eq!(
            args[1],
            "--wf-udp-out=443,19294-19344,50000-65535,1024-65535"
        );

        // Game blob defined; base sections untouched.
        assert!(args
            .iter()
            .any(|a| a == "--blob=game_udp:@ACTIVE_GAME_UDP.bin"));
        assert!(args
            .iter()
            .any(|a| a == "--filter-tcp=80,443,2053,2083,2087,2096,8443"));
        assert!(args.iter().any(|a| a == "--new=discord_voice"));
        assert!(args.iter().any(|a| a == "--new=quic"));

        // Game sections present, with the neutral fake_plain and the
        // ipset gate, after the base sections.
        assert!(args.iter().any(|a| a == "--new=game_tcp"));
        assert!(args.iter().any(|a| a == "--new=game_udp"));
        assert!(args
            .iter()
            .any(|a| a == "--lua-desync=fake_plain:blob=fake_default_tls"));
        assert!(args
            .iter()
            .any(|a| a == "--lua-desync=fake_plain:blob=game_udp:repeats=12"));
        assert!(args
            .iter()
            .any(|a| a == "--ipset=lists/ipset-all.txt"));
        let quic_idx = args
            .iter()
            .position(|a| a == "--new=quic")
            .expect("quic present");
        let game_idx = args
            .iter()
            .position(|a| a == "--new=game_tcp")
            .expect("game_tcp present");
        assert!(game_idx > quic_idx);
    }

    /// The quic section must be gated by the include lists at ALL
    /// times, independently of the auto-hostlist feature. Without the
    /// gate it fakes every QUIC Initial on the machine (eleven decoys
    /// per connection to any QUIC site), which is what this pins.
    #[test]
    fn test_lua_quic_section_always_gated_by_include_lists() {
        use crate::platform::settings::SplitTunnelMode;
        let expected = [
            "--hostlist=lists/list-general.txt",
            "--hostlist=lists/list-general-user.txt",
            "--hostlist=lists/list-google.txt",
        ];
        // Both builders: with the auto gate and without it, the quic
        // section must look the same.
        for args in [
            lua_test_args(SplitTunnelMode::Full),
            lua_args_with_auto(SplitTunnelMode::Full),
            lua_test_args(SplitTunnelMode::GameMode),
            lua_args_with_auto(SplitTunnelMode::GameMode),
        ] {
            let quic_idx = args
                .iter()
                .position(|a| a == "--new=quic")
                .expect("quic section present");
            let filter_idx = args
                .iter()
                .position(|a| a == "--filter-udp=443")
                .expect("quic filter present");
            assert!(filter_idx > quic_idx);
            for (i, want) in expected.iter().enumerate() {
                assert_eq!(
                    &args[filter_idx + 1 + i],
                    want,
                    "quic gate line {} must follow the quic filter",
                    i
                );
            }
        }
        // STRICT has no quic section at all, so nothing to gate.
        let strict = lua_test_args(SplitTunnelMode::Strict);
        assert!(!strict.iter().any(|a| a == "--new=quic"));
    }

    // ---- Window-size (YouTube WS) ----

    /// Shared inputs for the wssize preset: one GATED builder call
    /// (auto on, the shipped configuration) so the test can prove
    /// both that the WS section exists and that the insert did not
    /// disturb the main section's gate.
    fn lua_wssize_args() -> Vec<String> {
        use crate::platform::settings::SplitTunnelMode;
        let auto = lua_test_auto();
        let lists = lua_test_lists();
        Supervisor::build_lua_preset_args(
            SplitTunnelMode::Full,
            "1024-65535",
            "1024-65535",
            Some("--lua-init=@zapret-lib.lua"),
            Some("--lua-init=@zapret-antidpi.lua"),
            Some("--lua-init=@zapret-wssize.lua"),
            "lists/list-google.txt",
            "lists/ipset-all.txt",
            Some(&auto),
            &lists,
            false,
            true,
        )
    }

    /// The window-size preset needs two engine-wide arguments and a
    /// profile that comes BEFORE the main TCP section.
    ///
    /// All three points are load-bearing, and all three are easy to
    /// lose in a refactor:
    ///   - The two globals must be present, or the technique silently
    ///     does nothing (`--wf-tcp-empty=1` off means no bare ACKs are
    ///     intercepted, so the window is never rewritten).
    ///   - The profile must be first: the engine takes the first
    ///     profile whose filters match, and the main section matches
    ///     every TLS host, so a WS profile after it would never see a
    ///     googlevideo connection.
    ///   - The profile must be narrowly gated: without the domain
    ///     filter it would cut the window of every TLS connection on
    ///     the machine, which costs speed everywhere.
    #[test]
    fn test_lua_wssize_profile_is_first_and_needs_globals() {
        let args = lua_wssize_args();

        // The two engine globals, right after the shared capture
        // filters and before any section.
        assert_eq!(args[0], "--wf-tcp-out=80,443,2053,2083,2087,2096,8443");
        assert_eq!(args[1], "--wf-udp-out=443,19294-19344,50000-65535");
        assert_eq!(args[2], "--wf-tcp-empty=1");
        assert_eq!(args[3], "--ipcache-hostname=1");

        // The WS profile is the IMPLICIT first profile: it must not
        // open with `--new=`, or an empty profile would sit in front of
        // it and the engine would warn about it (the defect the
        // imported kinlay0-alt15 has).
        assert!(
            !args.iter().any(|a| a == "--new=googlevideo_ws"),
            "an explicit --new would leave an empty profile in front"
        );

        // Nothing before the WS body may look like a profile header: the
        // only lines ahead of it are the capture filters, the two
        // globals, the blob definitions and the lua-init lines.
        let ws = args
            .iter()
            .position(|a| a == "--filter-tcp=443")
            .expect("ws filter present");
        assert!(
            !args[..ws]
                .iter()
                .any(|a| a.starts_with("--new") || a.starts_with("--filter-")),
            "no profile may be opened before the ws body"
        );

        // The three lua-init lines appear exactly once, and they come
        // BEFORE the first profile. The reference declares them ahead of
        // every section; relying on "lua-init runs at startup anyway"
        // would be a guess about parse order.
        assert_eq!(
            args.iter()
                .filter(|a| a.starts_with("--lua-init="))
                .count(),
            3
        );
        let last_init = args
            .iter()
            .rposition(|a| a.starts_with("--lua-init="))
            .expect("lua-init present");
        assert!(
            last_init < ws,
            "lua-init must precede the first profile, not follow it"
        );
        let expected = [
            "--filter-tcp=443",
            "--hostlist-domains=googlevideo.com",
            "--payload=all",
            "--in-range=-s1",
            "--lua-desync=wssize_first_retry",
            "--lua-desync=wssize_compensate",
            "--in-range=x",
            "--lua-desync=wssize:wsize=1:scale=1",
            "--payload=tls_client_hello",
            "--lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero",
            "--new",
        ];
        for (i, want) in expected.iter().enumerate() {
            assert_eq!(&args[ws + i], want, "ws line {} misplaced", i);
        }

        // The profile is labelled, and the label sits immediately before
        // the filter: --name sets the current profile's name without
        // opening a new one, which is exactly what an implicit first
        // profile needs.
        assert_eq!(args[ws - 1], "--name=googlevideo_ws");

        // The main section follows the separator: nothing was swallowed.
        let main = args
            .iter()
            .position(|a| a == "--filter-tcp=80,443,2053,2083,2087,2096,8443")
            .expect("main section present");
        assert!(ws < main, "ws section must precede the main TCP one");

        // The main section still carries its own gate: the insert must
        // not have swallowed the include lists or the auto file.
        assert!(args[main + 1..]
            .iter()
            .any(|a| a == "--hostlist=lists/list-general.txt"));
        assert!(args
            .iter()
            .any(|a| a == "--hostlist-auto=/user/lists/list-auto.txt"));
    }

    /// The same profile must be reachable in STRICT: google_tcp matches
    /// list-google, which contains googlevideo.com, so a WS section
    /// placed after it would never be reached. The globals are emitted
    /// in STRICT too, and globals without a profile would be pure cost.
    #[test]
    fn test_lua_wssize_section_reaches_strict_mode_too() {
        use crate::platform::settings::SplitTunnelMode;
        let args = Supervisor::build_lua_preset_args(
            SplitTunnelMode::Strict,
            "1024-65535",
            "1024-65535",
            Some("--lua-init=@zapret-lib.lua"),
            Some("--lua-init=@zapret-antidpi.lua"),
            Some("--lua-init=@zapret-wssize.lua"),
            "lists/list-google.txt",
            "lists/ipset-all.txt",
            None,
            &lua_test_lists(),
            false,
            true,
        );

        assert!(args.iter().any(|a| a == "--wf-tcp-empty=1"));
        assert!(args.iter().any(|a| a == "--ipcache-hostname=1"));

        let ws = args
            .iter()
            .position(|a| a == "--hostlist-domains=googlevideo.com")
            .expect("ws section present in STRICT");
        let discord = args
            .iter()
            .position(|a| a == "--new=discord_tcp")
            .expect("discord section present");
        assert!(ws < discord, "ws section must precede discord_tcp");

        // The lua-init lines have to come before the first profile, or
        // the profile's functions are not defined when it runs.
        let last_init = args
            .iter()
            .rposition(|a| a.starts_with("--lua-init="))
            .expect("lua-init present");
        assert!(last_init < ws, "lua-init must precede the ws section");
    }

    /// Every other preset must be byte-identical: no globals, no WS
    /// section. This is the guard that keeps the new preset from
    /// leaking into the eighteen that were shipped before it.
    #[test]
    fn test_lua_wssize_globals_do_not_leak_into_other_presets() {
        use crate::platform::settings::SplitTunnelMode;
        for mode in
            [SplitTunnelMode::Full, SplitTunnelMode::GameMode, SplitTunnelMode::Strict]
        {
            let plain = lua_test_args(mode);
            assert!(!plain.iter().any(|a| a == "--wf-tcp-empty=1"), "{:?}", mode);
            assert!(!plain.iter().any(|a| a == "--ipcache-hostname=1"), "{:?}", mode);
            // The WS profile is identified by its domain gate, not by a
            // --new marker: it is the implicit first profile.
            assert!(
                !plain
                    .iter()
                    .any(|a| a == "--hostlist-domains=googlevideo.com"),
                "{:?}",
                mode
            );
            assert!(
                !plain.iter().any(|a| a.contains("wssize")),
                "{:?}",
                mode
            );
        }
    }

    // ---- Auto-hostlist (design: AUTO-HOSTLIST-DESIGN-DRAFT) ----

    fn lua_test_auto() -> AutoLists {
        AutoLists {
            auto_path: "/user/lists/list-auto.txt".into(),
        }
    }

    fn lua_test_lists() -> PresetLists {
        PresetLists {
            general: "lists/list-general.txt".into(),
            general_user: "lists/list-general-user.txt".into(),
            host_exclude: "lists/list-exclude.txt".into(),
            host_exclude_user: "lists/list-exclude-user.txt".into(),
            ipset_exclude: "lists/ipset-exclude.txt".into(),
            ipset_exclude_user: "lists/ipset-exclude-user.txt".into(),
        }
    }

    fn lua_args_with_auto(
        mode: crate::platform::settings::SplitTunnelMode,
    ) -> Vec<String> {
        let auto = lua_test_auto();
        let lists = lua_test_lists();
        Supervisor::build_lua_preset_args(
            mode,
            "1024-65535",
            "1024-65535",
            Some("--lua-init=@zapret-lib.lua"),
            Some("--lua-init=@zapret-antidpi.lua"),
            Some("--lua-init=@zapret-yt4k.lua"),
            "lists/list-google.txt",
            "lists/ipset-all.txt",
            Some(&auto),
            &lists,
            false,
            false,
        )
    }

    #[test]
    fn test_lua_full_auto_gates_main_section_in_design_order() {
        use crate::platform::settings::SplitTunnelMode;
        let with_auto = lua_args_with_auto(SplitTunnelMode::Full);
        let without = lua_test_args(SplitTunnelMode::Full);

        // The gate sits right after the main TCP filter, before the
        // lua-init and payload lines: the three include hostlists,
        // then the four exclusion lists (which are always there, gate
        // or no gate), then the auto file that closes the gate.
        let filter_idx = with_auto
            .iter()
            .position(|a| a == "--filter-tcp=80,443,2053,2083,2087,2096,8443")
            .expect("main filter present");
        let gate: Vec<&str> = [
            "--hostlist=lists/list-general.txt",
            "--hostlist=lists/list-general-user.txt",
            "--hostlist=lists/list-google.txt",
            "--hostlist-exclude=lists/list-exclude.txt",
            "--hostlist-exclude=lists/list-exclude-user.txt",
            "--ipset-exclude=lists/ipset-exclude.txt",
            "--ipset-exclude=lists/ipset-exclude-user.txt",
            "--hostlist-auto=/user/lists/list-auto.txt",
        ]
        .to_vec();
        for (i, want) in gate.iter().enumerate() {
            assert_eq!(&with_auto[filter_idx + 1 + i], want, "gate line {} misplaced", i);
        }

        // Only the include hostlists and the auto line belong to the
        // gate, and only in the MAIN TCP section: the same three
        // includes are present in the quic section unconditionally,
        // so a global strip would remove those too and the result
        // would no longer match the gate-free list. Strip the span
        // from the main filter up to the next section.
        let gate_only: Vec<&str> = [
            "--hostlist=lists/list-general.txt",
            "--hostlist=lists/list-general-user.txt",
            "--hostlist=lists/list-google.txt",
            "--hostlist-auto=/user/lists/list-auto.txt",
        ]
        .to_vec();
        let main_end = with_auto[filter_idx..]
            .iter()
            .position(|a| a.starts_with("--new="))
            .map(|i| filter_idx + i)
            .expect("a section follows the main one");
        let stripped: Vec<String> = with_auto
            .iter()
            .enumerate()
            .filter(|(i, a)| !(*i > filter_idx && *i < main_end && gate_only.contains(&a.as_str())))
            .map(|(_, a)| a.clone())
            .collect();
        assert_eq!(stripped, without);
    }

    #[test]
    fn test_lua_game_auto_gates_only_the_main_section() {
        use crate::platform::settings::SplitTunnelMode;
        let args = lua_args_with_auto(SplitTunnelMode::GameMode);
        assert_eq!(
            args.iter().filter(|a| a.starts_with("--hostlist-auto=")).count(),
            1
        );
        // The game sections stay ipset-gated, no hostlists at all.
        let game_idx = args
            .iter()
            .position(|a| a == "--new=game_tcp")
            .expect("game_tcp present");
        assert!(!args[game_idx..].iter().any(|a| a.starts_with("--hostlist")));
    }

    #[test]
    fn test_lua_strict_ignores_auto() {
        use crate::platform::settings::SplitTunnelMode;
        // STRICT takes no gate by construction: Some and None are
        // byte-identical.
        assert_eq!(
            lua_args_with_auto(SplitTunnelMode::Strict),
            lua_test_args(SplitTunnelMode::Strict)
        );
    }

    /// Splits an argument list into sections on a separator token
    /// ("--new" for Flowseal, "--new=<name>" handling is the
    /// caller's — flagship sections are checked by span instead).
    fn split_on_new(args: &[String]) -> Vec<Vec<String>> {
        let mut blocks: Vec<Vec<String>> = vec![Vec::new()];
        for a in args {
            if a == "--new" {
                blocks.push(Vec::new());
            } else {
                blocks.last_mut().unwrap().push(a.clone());
            }
        }
        blocks
    }

    fn flowseal_inner(
        preset: &str,
        mode: crate::platform::settings::SplitTunnelMode,
        auto: Option<&str>,
    ) -> Vec<String> {
        Supervisor::build_flowseal_args_inner(
            preset,
            std::path::Path::new("bin-test"),
            std::path::Path::new("lists-test"),
            mode,
            "1024-65535",
            "1024-65535",
            auto,
        )
    }

    #[test]
    fn test_flowseal_simple_fake_without_auto_matches_historical_args() {
        use crate::platform::settings::SplitTunnelMode;
        // OFF pin: byte for byte the list this preset built before
        // the auto-hostlist feature (bin-test/lists-test stand in
        // for bin_dir/lists_dir; neither exists, so b()/l() take
        // their path forms deterministically).
        let b = |f: &str| format!("bin-test/{}", f);
        let l = |f: &str| format!("lists-test/{}", f);
        let expected: Vec<String> = vec![
            "--wf-tcp=80,443,2053,2083,2087,2096,8443".into(),
            "--wf-udp=443,19294-19344,50000-65535".into(),
            "--filter-udp=443".into(),
            format!("--hostlist={}", l("list-general.txt")),
            format!("--hostlist={}", l("list-general-user.txt")),
            format!("--hostlist-exclude={}", l("list-exclude.txt")),
            format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
            "--dpi-desync=fake".into(),
            "--dpi-desync-repeats=6".into(),
            format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
            "--new".into(),
            "--filter-udp=19294-19344,50000-65535".into(),
            "--dpi-desync=fake".into(),
            "--dpi-desync-any-protocol=1".into(),
            "--dpi-desync-cutoff=n4".into(),
            format!("--dpi-desync-fake-discord={}", b("ACTIVE_DISCORD_UDP.bin")),
            format!("--dpi-desync-fake-stun={}", b("ACTIVE_DISCORD_UDP.bin")),
            format!("--dpi-desync-fake-unknown-udp={}", b("ACTIVE_DISCORD_UDP.bin")),
            "--dpi-desync-repeats=6".into(),
            "--new".into(),
            "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
            format!("--hostlist-domains={}", Supervisor::DISCORD_MEDIA_DOMAINS),
            "--dpi-desync=fake".into(),
            "--dpi-desync-repeats=6".into(),
            "--dpi-desync-fooling=ts".into(),
            format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
            "--new".into(),
            "--filter-tcp=443".into(),
            format!("--hostlist={}", l("list-google.txt")),
            "--ip-id=zero".into(),
            "--dpi-desync=hostfakesplit".into(),
            "--dpi-desync-fooling=ts".into(),
            "--dpi-desync-hostfakesplit-mod=host=www.google.com".into(),
            "--new".into(),
            "--filter-tcp=80,443".into(),
            format!("--hostlist={}", l("list-general.txt")),
            format!("--hostlist={}", l("list-general-user.txt")),
            format!("--hostlist-exclude={}", l("list-exclude.txt")),
            format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
            "--dpi-desync=fake".into(),
            "--dpi-desync-repeats=6".into(),
            "--dpi-desync-fooling=ts".into(),
            format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
            format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
            "--new".into(),
            "--filter-udp=443".into(),
            format!("--ipset={}", l("ipset-all.txt")),
            format!("--hostlist-exclude={}", l("list-exclude.txt")),
            format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
            "--dpi-desync=fake".into(),
            "--dpi-desync-repeats=6".into(),
            format!("--dpi-desync-fake-quic={}", b("quic_initial_www_google_com.bin")),
            "--new".into(),
            "--filter-tcp=80,443,8443".into(),
            format!("--ipset={}", l("ipset-all.txt")),
            format!("--hostlist-exclude={}", l("list-exclude.txt")),
            format!("--hostlist-exclude={}", l("list-exclude-user.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude.txt")),
            format!("--ipset-exclude={}", l("ipset-exclude-user.txt")),
            "--dpi-desync=fake".into(),
            "--dpi-desync-repeats=6".into(),
            "--dpi-desync-fooling=ts".into(),
            format!("--dpi-desync-fake-tls={}", b("tls_clienthello_www_google_com.bin")),
            format!("--dpi-desync-fake-http={}", b("tls_clienthello_max_ru.bin")),
        ];
        let args = flowseal_inner("flowseal-simple-fake", SplitTunnelMode::Full, None);
        assert_eq!(args, expected);
    }

    #[test]
    fn test_flowseal_auto_lands_only_in_tcp_general_sections() {
        use crate::platform::settings::SplitTunnelMode;
        const AUTO: &str = "/user/lists/list-auto.txt";
        for preset in [
            "flowseal-alt",
            "flowseal-alt11",
            "flowseal-general",
            "flowseal-fake-tls-auto",
            "flowseal-simple-fake",
        ] {
            for mode in [SplitTunnelMode::Full, SplitTunnelMode::GameMode] {
                let args = flowseal_inner(preset, mode, Some(AUTO));
                let mut auto_total = 0;
                for block in split_on_new(&args) {
                    let is_tcp = block.iter().any(|a| a.starts_with("--filter-tcp"));
                    let has_general = block.iter().any(|a| {
                        a.strip_prefix("--hostlist=")
                            .map_or(false, |v| v.rsplit('/').next() == Some("list-general.txt"))
                    });
                    let auto_at: Vec<usize> = block
                        .iter()
                        .enumerate()
                        .filter(|(_, a)| a.starts_with("--hostlist-auto="))
                        .map(|(i, _)| i)
                        .collect();
                    if is_tcp && has_general {
                        assert_eq!(
                            auto_at.len(),
                            1,
                            "{} {:?}: TCP general section must carry exactly one auto line",
                            preset,
                            mode
                        );
                        // ... right after the section's last exclude line.
                        let at = auto_at[0];
                        assert!(
                            block[at - 1].starts_with("--hostlist-exclude="),
                            "{} {:?}: auto line must follow the exclude lines",
                            preset,
                            mode
                        );
                        assert_eq!(block[at], format!("--hostlist-auto={}", AUTO));
                        auto_total += 1;
                    } else {
                        assert!(
                            auto_at.is_empty(),
                            "{} {:?}: non-target section gained an auto line",
                            preset,
                            mode
                        );
                    }
                }
                assert!(auto_total >= 1, "{} {:?}: no section learned", preset, mode);
            }

            // STRICT drops the general blocks whole — auto with them.
            let strict_args = flowseal_inner(preset, SplitTunnelMode::Strict, Some(AUTO));
            assert!(
                !strict_args.iter().any(|a| a.starts_with("--hostlist-auto=")),
                "{}: STRICT must not carry auto",
                preset
            );
        }
    }

    #[test]
    fn test_ultimate_without_auto_matches_historical_args() {
        // OFF pin: byte for byte the flagship list before the
        // auto-hostlist feature. Stock layout: the bin dir carries
        // lists/, so the resolver keeps the relative form.
        let (bin_dir, lists_dir) = temp_stock_bin_dir("off-pin");
        let expected: Vec<String> = vec![
            "--wf-tcp-out=80,443,2053,2083,2087,2096,8443".into(),
            "--wf-udp-out=443,19294-19344,50000-65535".into(),
            "--lua-init=@zapret-lib.lua".into(),
            "--lua-init=@zapret-antidpi.lua".into(),
            "--blob=quic_google:@quic_initial_www_google_com.bin".into(),
            "--blob=discord_udp:@ACTIVE_DISCORD_UDP.bin".into(),
            "--blob=tls_google:@tls_clienthello_www_google_com.bin".into(),
            "--blob=tls_max_ru:@tls_clienthello_max_ru.bin".into(),
            "--blob=stun2:@stun2.bin".into(),
            "--new=quic_youtube".into(),
            "--filter-udp=443".into(),
            "--hostlist=lists/list-general.txt".into(),
            "--hostlist=lists/list-general-user.txt".into(),
            "--hostlist-exclude=lists/list-exclude.txt".into(),
            "--payload=quic_initial".into(),
            "--lua-desync=fake:blob=quic_google:repeats=11".into(),
            "--new=discord_voice".into(),
            "--filter-udp=19294-19344,50000-65535".into(),
            "--payload=all".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=discord_udp:repeats=6".into(),
            "--new=discord_media".into(),
            "--filter-tcp=443,2053,2083,2087,2096,8443".into(),
            format!("--hostlist-domains={}", Supervisor::DISCORD_MEDIA_DOMAINS),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_google:repeats=8:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=681:seqovl_pattern=tls_google:tcp_ts=1000".into(),
            "--new=youtube_4k".into(),
            "--filter-tcp=443".into(),
            "--hostlist=lists/list-google.txt".into(),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_google:repeats=8:tcp_ts=1000:ip_id=zero".into(),
            "--lua-desync=multisplit:pos=2:seqovl=681:seqovl_pattern=tls_google:tcp_ts=1000:ip_id=zero".into(),
            "--new=general_https".into(),
            "--filter-tcp=80,443".into(),
            "--hostlist=lists/list-general.txt".into(),
            "--hostlist=lists/list-general-user.txt".into(),
            "--hostlist-exclude=lists/list-exclude.txt".into(),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_max_ru:repeats=8:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=664:seqovl_pattern=tls_max_ru:tcp_ts=1000".into(),
            "--new=general_http".into(),
            "--filter-tcp=80".into(),
            "--hostlist=lists/list-general.txt".into(),
            "--payload=http_req".into(),
            "--lua-desync=fake:blob=tls_max_ru:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=664:seqovl_pattern=tls_max_ru:tcp_ts=1000".into(),
            "--new=ipset_fallback".into(),
            "--filter-tcp=80,443,8443".into(),
            "--ipset=lists/ipset-all.txt".into(),
            "--hostlist-exclude=lists/list-exclude.txt".into(),
            "--payload=tls_client_hello".into(),
            "--out-range=n1-n4".into(),
            "--lua-desync=fake:blob=tls_max_ru:repeats=8:tcp_ts=1000".into(),
            "--lua-desync=multisplit:pos=2:seqovl=664:seqovl_pattern=tls_max_ru:tcp_ts=1000".into(),
        ];
        assert_eq!(
            Supervisor::build_ultimate_args_with_auto(&bin_dir, &lists_dir, None),
            expected
        );
    }

    #[test]
    fn test_ultimate_with_auto_extends_only_general_sections() {
        const AUTO: &str = "/user/lists/list-auto.txt";
        let (bin_dir, lists_dir) = temp_stock_bin_dir("auto");
        let base = Supervisor::build_ultimate_args_with_auto(&bin_dir, &lists_dir, None);
        let with_auto =
            Supervisor::build_ultimate_args_with_auto(&bin_dir, &lists_dir, Some(AUTO));

        // Reconstruct the expected list from the pinned base: the
        // ONLY differences are the two insertion points.
        let mut expected = base.clone();
        let https_anchor = expected
            .iter()
            .position(|a| a == "--new=general_https")
            .unwrap()
            + 5; // marker, filter, hostlist, hostlist-user, exclude → insert after exclude
        expected.insert(https_anchor, format!("--hostlist-auto={}", AUTO));
        expected.insert(
            https_anchor,
            "--hostlist-exclude=lists/list-exclude-user.txt".into(),
        );
        let http_hostlist = expected
            .iter()
            .position(|a| a == "--new=general_http")
            .unwrap()
            + 2; // marker, filter → the --hostlist line; insert after it
        expected.insert(http_hostlist + 1, format!("--hostlist-auto={}", AUTO));
        expected.insert(
            http_hostlist + 1,
            "--hostlist-exclude=lists/list-exclude-user.txt".into(),
        );
        expected.insert(
            http_hostlist + 1,
            "--hostlist-exclude=lists/list-exclude.txt".into(),
        );
        assert_eq!(with_auto, expected);
        assert_eq!(
            with_auto.iter().filter(|a| a.starts_with("--hostlist-auto=")).count(),
            2
        );
        // general_http did NOT gain list-general-user (design §3:
        // its include side is unchanged).
        let http_idx = with_auto.iter().position(|a| a == "--new=general_http").unwrap();
        let ipset_idx = with_auto.iter().position(|a| a == "--new=ipset_fallback").unwrap();
        assert!(!with_auto[http_idx..ipset_idx]
            .iter()
            .any(|a| a.contains("list-general-user")));
    }

    fn temp_lists_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zapret2-auto-hostlist-test-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Temp bin dir with a populated `lists/` (stock layout) plus a
    /// separate user lists dir. All six files the ultimate builder
    /// resolves must exist, or l() falls back to the absolute form.
    fn temp_stock_bin_dir(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "zapret2-ultimate-test-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let bin_lists = root.join("bin").join("lists");
        std::fs::create_dir_all(&bin_lists).unwrap();
        for f in [
            "list-general.txt",
            "list-general-user.txt",
            "list-exclude.txt",
            "list-exclude-user.txt",
            "list-google.txt",
            "ipset-all.txt",
        ] {
            std::fs::write(bin_lists.join(f), "").unwrap();
        }
        let user_lists = root.join("user-lists");
        std::fs::create_dir_all(&user_lists).unwrap();
        (root.join("bin"), user_lists)
    }

    #[test]
    fn test_ultimate_without_bin_lists_resolves_absolute_and_keeps_auto() {
        // Monkey-mode shape: the engine spawns with cwd=bin/monkey/,
        // where lists/ is deliberately not mirrored. Every list path
        // must resolve to the absolute shared lists_dir — a bare
        // "lists/..." would make the engine silently run with empty
        // hostlists (a quiet no-op, not an error).
        const AUTO: &str = "/user/lists/list-auto.txt";
        let root = std::env::temp_dir().join(format!(
            "zapret2-ultimate-test-nobinlists-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let bin_dir = root.join("bin");
        let lists_dir = root.join("user-lists");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&lists_dir).unwrap();
        let args =
            Supervisor::build_ultimate_args_with_auto(&bin_dir, &lists_dir, Some(AUTO));
        assert!(
            !args.iter().any(|a| a.contains("=lists/")),
            "no bare lists/... path may survive: {:?}",
            args.iter().filter(|a| a.contains("=lists/")).collect::<Vec<_>>()
        );
        let lists_prefix = lists_dir.to_string_lossy().replace('\\', "/");
        for a in args.iter().filter(|a| {
            a.starts_with("--hostlist=")
                || a.starts_with("--hostlist-exclude=")
                || a.starts_with("--ipset=")
        }) {
            assert!(
                a.split('=').nth(1).unwrap().starts_with(&lists_prefix),
                "list path must be absolute from lists_dir: {}",
                a
            );
        }
        // The auto inserts landed too (their anchors are resolved,
        // not hardcoded relative paths).
        assert_eq!(
            args.iter().filter(|a| a.starts_with("--hostlist-auto=")).count(),
            2
        );
    }

    #[test]
    fn test_ensure_creates_auto_file_with_header_and_never_overwrites() {
        let dir = temp_lists_dir("ensure");
        Supervisor::ensure_user_lists_exist(&dir);
        let auto_path = dir.join(AUTO_HOSTLIST_FILE);
        assert!(auto_path.is_file(), "ensure must create list-auto.txt");
        let content = std::fs::read_to_string(&auto_path).unwrap();
        assert!(content.starts_with('#'), "fresh auto file carries the header");

        std::fs::write(&auto_path, "learned.example\n").unwrap();
        Supervisor::ensure_user_lists_exist(&dir);
        assert_eq!(
            std::fs::read_to_string(&auto_path).unwrap(),
            "learned.example\n",
            "ensure must not overwrite an existing auto file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cleanup_auto_hostlist_dedups_and_graduates() {
        let dir = temp_lists_dir("cleanup");
        let bundle = temp_lists_dir("cleanup-bundle");
        std::fs::write(dir.join("list-general.txt"), "example.com\n").unwrap();
        std::fs::write(dir.join("list-google.txt"), "googlevideo.com\n").unwrap();
        std::fs::write(dir.join("list-exclude-user.txt"), "banned.org\n").unwrap();
        let header = "# zapret2-gui: header line\n# second header line\n";
        let body = [
            "example.com",        // graduated: exact static include
            "cdn.example.com",    // graduated: parent in list-general
            "sub.googlevideo.com", // graduated: parent in list-google
            "banned.org",         // covered by exclude-user
            "sub.banned.org",     // covered by exclude parent
            "fresh-site.net",     // kept
            "FRESH-site.net",     // duplicate modulo case
            "fresh-site.net",     // exact duplicate
            "other.example.org",  // kept
        ];
        std::fs::write(
            dir.join(AUTO_HOSTLIST_FILE),
            format!("{}{}\n", header, body.join("\n")),
        )
        .unwrap();

        cleanup_auto_hostlist(&dir, &bundle).expect("cleanup must succeed");
        let result = std::fs::read_to_string(dir.join(AUTO_HOSTLIST_FILE)).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!(lines[0], "# zapret2-gui: header line");
        assert_eq!(lines[1], "# second header line");
        assert_eq!(lines[2..], ["fresh-site.net", "other.example.org"]);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&bundle);
    }

    #[test]
    fn test_cleanup_auto_hostlist_drops_ip_literals() {
        let dir = temp_lists_dir("ipfilter");
        let bundle = temp_lists_dir("ipfilter-bundle");
        std::fs::write(dir.join(AUTO_HOSTLIST_FILE), "# header\n203.107.1.1\n1.1.1.1\nfresh-site.net\n2001:67c:4e8::9\n^162.159.0.1\nalso-fresh.org\n").unwrap();

        cleanup_auto_hostlist(&dir, &bundle).expect("cleanup must succeed");
        let result = std::fs::read_to_string(dir.join(AUTO_HOSTLIST_FILE)).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!(lines[0], "# header");
        assert_eq!(
            lines[1..],
            ["fresh-site.net", "also-fresh.org"],
            "IPv4, IPv6 and ^-prefixed IP literals must all be dropped, domains kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&bundle);
    }

    #[test]
    fn test_entry_is_ip_parses_exact_literals_only() {
        assert!(entry_is_ip("203.107.1.1"));
        assert!(entry_is_ip("^162.159.0.1"));
        assert!(entry_is_ip("2001:67c:4e8::9"));
        assert!(entry_is_ip("::1"));
        // Look-alikes that must stay domains
        assert!(!entry_is_ip("1.2.3.4.example.com"));
        assert!(!entry_is_ip("fresh-site.net"));
        assert!(!entry_is_ip("162.159.0.256")); // invalid octet — not an IP
    }

    #[test]
    fn test_cleanup_auto_hostlist_fifo_ceiling() {
        let dir = temp_lists_dir("ceiling");
        let bundle = temp_lists_dir("ceiling-bundle");
        let total = AUTO_HOSTLIST_CEILING + 5;
        let mut content = String::new();
        for i in 0..total {
            content.push_str(&format!("e{}.example\n", i));
        }
        std::fs::write(dir.join(AUTO_HOSTLIST_FILE), &content).unwrap();

        cleanup_auto_hostlist(&dir, &bundle).expect("cleanup must succeed");
        let result = std::fs::read_to_string(dir.join(AUTO_HOSTLIST_FILE)).unwrap();
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!(lines.len(), AUTO_HOSTLIST_CEILING);
        assert_eq!(lines[0], "e5.example", "oldest five dropped from the head");
        assert_eq!(lines[lines.len() - 1], format!("e{}.example", total - 1));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&bundle);
    }

    #[test]
    fn test_cleanup_auto_hostlist_no_change_leaves_file_untouched() {
        let dir = temp_lists_dir("nochange");
        let bundle = temp_lists_dir("nochange-bundle");
        let original = "# header\nfresh-site.net\nother.example.org\n";
        std::fs::write(dir.join(AUTO_HOSTLIST_FILE), original).unwrap();
        cleanup_auto_hostlist(&dir, &bundle).expect("cleanup must succeed");
        assert_eq!(
            std::fs::read_to_string(dir.join(AUTO_HOSTLIST_FILE)).unwrap(),
            original,
            "a no-op cleanup must not rewrite the file"
        );
        // Missing file is a no-op, not an error.
        let empty = temp_lists_dir("missing");
        cleanup_auto_hostlist(&empty, &bundle).expect("missing auto file is fine");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&bundle);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn test_normalize_desync_blob_args_strips_bin_prefix() {
        let dir = std::env::temp_dir().join(format!("zapret2-norm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("quic_initial_www_google_com.bin"), "x").unwrap();
        std::fs::write(dir.join("tls_clienthello_www_google_com.bin"), "x").unwrap();
        std::fs::write(dir.join("ACTIVE_DISCORD_UDP.bin"), "x").unwrap();

        let args = vec![
            "--debug=0".to_string(),
            "--dpi-desync=fake-quic=bin/quic_initial_www_google_com.bin".to_string(),
            "--dpi-desync=fake-discord=bin/ACTIVE_DISCORD_UDP.bin".to_string(),
            "--dpi-desync=fake,multisplit".to_string(),
            "--dpi-desync=fake".to_string(),
            "--dpi-desync=any-protocol=1".to_string(),
        ];
        let mut out = args.clone();
        Supervisor::normalize_desync_blob_args(&mut out, &dir);
        assert_eq!(
            out[1],
            "--dpi-desync=fake-quic=quic_initial_www_google_com.bin",
            "bin/ prefix must be stripped from fake-quic blob refs"
        );
        assert_eq!(
            out[2],
            "--dpi-desync=fake-discord=ACTIVE_DISCORD_UDP.bin",
            "bin/ prefix must be stripped from fake-discord blob refs"
        );
        assert_eq!(out[3], "--dpi-desync=fake,multisplit");
        assert_eq!(out[4], "--dpi-desync=fake");
        assert_eq!(out[5], "--dpi-desync=any-protocol=1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_normalize_desync_blob_args_passthrough_without_bin_prefix() {
        let dir = std::env::temp_dir().join(format!("zapret2-norm2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tls_clienthello_www_google_com.bin"), "x").unwrap();

        let args = vec![
            "--debug=0".to_string(),
            "--dpi-desync=fake".to_string(),
            "--dpi-desync=fake,multisplit".to_string(),
            "--dpi-desync=fake-tls=tls_clienthello_www_google_com.bin".to_string(),
            "--dpi-desync-cutoff=n4".to_string(),
        ];
        let mut out = args.clone();
        Supervisor::normalize_desync_blob_args(&mut out, &dir);
        assert_eq!(out[1], "--dpi-desync=fake");
        assert_eq!(out[2], "--dpi-desync=fake,multisplit");
        assert_eq!(out[3], "--dpi-desync=fake-tls=tls_clienthello_www_google_com.bin");
        assert_eq!(out[4], "--dpi-desync-cutoff=n4");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_normalize_desync_blob_args_preserves_colons() {
        let dir = std::env::temp_dir().join(format!("zapret2-norm3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("quic_initial_www_google_com.bin"), "x").unwrap();

        // A colon-bearing sub-option must survive the comma round-trip even
        // when another sub-option in the same argument gets rewritten (the
        // old colon split rejoined with commas and silently corrupted it).
        let args = vec![
            "--debug=0".to_string(),
            "--dpi-desync=any-protocol=127.0.0.1:443,fake-quic=bin/quic_initial_www_google_com.bin"
                .to_string(),
        ];
        let mut out = args.clone();
        Supervisor::normalize_desync_blob_args(&mut out, &dir);
        assert_eq!(
            out[1],
            "--dpi-desync=any-protocol=127.0.0.1:443,fake-quic=quic_initial_www_google_com.bin",
            "colon-bearing sub-options must survive the comma round-trip"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Builds imported-strategy args the way branch 2b of
    /// resolve_strategy_args does, with bundled list resolution.
    fn imported_test_args(
        id: &str,
        auto: Option<&str>,
    ) -> Vec<String> {
        let imported = crate::engine::imported_strategies::find(id)
            .unwrap_or_else(|| panic!("unknown imported strategy {}", id));
        Supervisor::build_imported_args(imported, auto, &|f| format!("lists/{}", f))
    }

    /// The `--new=<slug>` section span of a built argument list.
    fn section_of<'a>(args: &'a [String], slug: &str) -> &'a [String] {
        let marker = format!("--new={}", slug);
        let name = format!("--name={slug}");
        let start = args
            .iter()
            .position(|a| a == &marker || a == &name)
            .unwrap_or_else(|| panic!("section {} missing", slug));
        let end = args
            .iter()
            .skip(start + 1)
            .position(|a| a.starts_with("--new="))
            .map(|p| start + 1 + p)
            .unwrap_or(args.len());
        &args[start..end]
    }

    #[test]
    fn test_imported_args_shape_for_all_strategies() {
        let all = crate::engine::imported_strategies::all();
        assert_eq!(
            all.len(),
            26,
            "kinlay0 groups 1+2+circular are exactly 26 strategies (7 + 17 + 2)"
        );
        for strat in all {
            let args = imported_test_args(strat.id, None);
            // Our root capture first, stock lua inits, no collection
            // wrapping anywhere in the output.
            assert_eq!(args[0], "--wf-tcp-out=80,443,2053,2083,2087,2096,8443", "{}", strat.id);
            assert_eq!(args[1], "--wf-udp-out=443,19294-19344,50000-50100", "{}", strat.id);
            for ports in args.iter().filter_map(|arg| arg.strip_prefix("--filter-udp=")) {
                assert!(matches!(ports, "443" | "19294-19344,50000-50100"), "{}: {ports}", strat.id);
            }
            assert_eq!(
                args.iter().filter(|a| a.starts_with("--lua-init=")).count(),
                3,
                "{}",
                strat.id
            );
            for arg in &args {
                for banned in [
                    "blobs.lua",
                    "gamefilter",
                    "GameFilter",
                    "%",
                    "--ctrack",
                    "--wf-tcp-in",
                    "--wf-udp-in",
                    "{L}",
                ] {
                    assert!(
                        !arg.contains(banned),
                        "{}: arg {:?} contains banned {:?}",
                        strat.id,
                        arg,
                        banned
                    );
                }
            }
            // The .bat game sections are dropped: 9 profiles become 7.
            let sections: Vec<&String> = args
                .iter()
                .filter(|a| a.starts_with("--new=") || a.starts_with("--name="))
                .collect();
            assert_eq!(sections.len(), 7, "{}", strat.id);
            assert!(sections[0].starts_with("--name="));
            assert!(sections[1..].iter().all(|a| a.starts_with("--new=")));
            // Blob completeness: every blob a desync chain references
            // is registered our way before the profiles start. Blob
            // references come as blob= (fake payload),
            // seqovl_pattern= (multisplit/multidisorder overlap
            // pattern) and fallback= (the clone's fallback payload):
            // all three resolve through blob() in the stock Lua.
            // Runtime blobs (ch_clone) are filled in by the desync
            // function itself and are exempt; 0x.. values are inline
            // hex patterns, not blob names.
            let first_section = args
                .iter()
                .position(|a| a.starts_with("--name="))
                .unwrap();
            for arg in &args {
                if let Some(pos) = arg.find("--lua-desync=") {
                    for part in arg[pos..].split(':') {
                        let name = ["blob=", "seqovl_pattern=", "fallback="]
                            .iter()
                            .find_map(|prefix| part.strip_prefix(prefix));
                        let Some(name) = name else { continue };
                        if name.starts_with("0x")
                            || crate::engine::imported_strategies::is_runtime_blob(name)
                        {
                            continue;
                        }
                        let reg = format!("--blob={}:@", name);
                        assert!(
                            args[..first_section]
                                .iter()
                                .any(|a| a.starts_with(&reg)),
                            "{}: blob {} used but not registered",
                            strat.id,
                            name
                        );
                    }
                }
            }
            // The auto-hostlist target section exists in every one.
            let _ = section_of(&args, "domain_tls");
        }
    }

    #[test]
    fn test_imported_double_fake_really_has_two_fakes() {
        // The family's defining trait, pinned so a translator or pin
        // change cannot silently flatten it: in domain_tls the DOUBLE
        // FAKE chains carry two fake instances on the TLS payload
        // (plus one on HTTP), SINGLE FAKE carries one (plus one).
        let count_fakes = |id: &str| {
            let args = imported_test_args(id, None);
            section_of(&args, "domain_tls")
                .iter()
                .filter(|a| a.starts_with("--lua-desync=fake:"))
                .count()
        };
        assert_eq!(count_fakes("kinlay0-double-fake"), 3);
        assert_eq!(count_fakes("kinlay0-double-fake-alt"), 3);
        assert_eq!(count_fakes("kinlay0-double-fake-alt2"), 3);
        assert_eq!(count_fakes("kinlay0-single-fake"), 2);
        // hostfakesplit's domain_tls leads with hostfakesplit, not fake.
        let args = imported_test_args("kinlay0-hostfakesplit-ts", None);
        let section = section_of(&args, "domain_tls");
        assert!(section
            .iter()
            .any(|a| a.starts_with("--lua-desync=hostfakesplit:")));
    }

    #[test]
    fn test_imported_exp5_clones_client_hello_without_file_blob() {
        // EXP5's defining trait: tls_client_hello_clone fills the
        // ch_clone slot at runtime (with the chain's fallback blob
        // if the clone fails), so ch_clone must be a runtime blob
        // with no --blob registration, while the fallback IS one.
        assert!(crate::engine::imported_strategies::is_runtime_blob(
            "ch_clone"
        ));
        let args = imported_test_args("kinlay0-exp5", None);
        let section = section_of(&args, "domain_tls");
        assert!(section.iter().any(|a| a.starts_with(
            "--lua-desync=tls_client_hello_clone:blob=ch_clone:fallback=tls_steamchat"
        )));
        assert!(section
            .iter()
            .any(|a| a.starts_with("--lua-desync=fake:blob=ch_clone:")));
        assert!(!args.iter().any(|a| a.starts_with("--blob=ch_clone:")));
        assert!(args
            .iter()
            .any(|a| a == "--blob=tls_steamchat:@tls_clienthello_steam_chat_com.bin"));
    }

    #[test]
    fn test_imported_blob_registry_is_complete() {
        // Every blob any strategy lists must have a payload file:
        // build_imported_args silently skips unmapped names, so a
        // translator slip here would ship a strategy whose desync
        // chain references a blob the engine never sees.
        for strat in crate::engine::imported_strategies::all() {
            for name in strat.blobs {
                assert!(
                    crate::engine::imported_strategies::blob_file(name).is_some(),
                    "{}: blob {} has no file mapping",
                    strat.id,
                    name
                );
            }
        }
    }

    #[test]
    fn test_imported_strategies_are_all_distinct() {
        // The pool's value is variety: no two strategies may carry
        // the same profile set, or auto-tune would probe the same
        // recipe twice under different names.
        let mut seen = std::collections::HashSet::new();
        for strat in crate::engine::imported_strategies::all() {
            assert!(
                seen.insert(strat.profiles),
                "{} duplicates another strategy's profiles",
                strat.id
            );
        }
    }

    #[test]
    fn test_imported_auto_hostlist_injected_only_into_domain_tls() {
        let with = imported_test_args(
            "kinlay0-double-fake",
            Some("/tmp/lists/list-auto.txt"),
        );
        let auto_args: Vec<&String> = with
            .iter()
            .filter(|a| a.starts_with("--hostlist-auto="))
            .collect();
        assert_eq!(auto_args.len(), 1);
        assert_eq!(auto_args[0], "--hostlist-auto=/tmp/lists/list-auto.txt");
        // It sits inside domain_tls, right after the user exclude.
        let section = section_of(&with, "domain_tls");
        let at = section
            .iter()
            .position(|a| a.starts_with("--hostlist-auto="))
            .unwrap();
        assert_eq!(
            section[at - 1],
            "--hostlist-exclude=lists/list-exclude-user.txt"
        );
        // Setting off: no auto line anywhere.
        let without = imported_test_args("kinlay0-double-fake", None);
        assert!(!without.iter().any(|a| a.starts_with("--hostlist-auto=")));
    }

    #[test]
    fn test_port_spec_covers() {
        assert!(Supervisor::port_spec_covers("443", 443));
        assert!(Supervisor::port_spec_covers("80,443,8080", 443));
        assert!(Supervisor::port_spec_covers("443,19294-19344,50000-65535", 443));
        assert!(Supervisor::port_spec_covers("400-500", 443));
        assert!(Supervisor::port_spec_covers("1-65535", 443));
        assert!(!Supervisor::port_spec_covers("80,8080", 443));
        assert!(!Supervisor::port_spec_covers("19294-19344,50000-65535", 443));
        // "443" as a substring of another port must not match.
        assert!(!Supervisor::port_spec_covers("4433,14430", 443));
        assert!(!Supervisor::port_spec_covers("", 443));
        assert!(!Supervisor::port_spec_covers("abc,443x", 443));
    }

    fn quic_lua_args() -> Vec<String> {
        vec![
            "--debug=0".to_string(),
            "--wf-tcp-out=80,443".to_string(),
            "--wf-udp-out=443,19294-19344,50000-65535".to_string(),
            "--lua-init=@lua/zapret-lib.lua".to_string(),
            "--lua-init=@lua/zapret-antidpi.lua".to_string(),
            "--filter-tcp=443".to_string(),
            "--filter-l7=tls".to_string(),
            "--lua-desync=fake".to_string(),
            "--new".to_string(),
            "--filter-udp=443".to_string(),
            "--lua-desync=fake".to_string(),
        ]
    }

    #[test]
    fn test_quic_kill_switch_injects_first() {
        let mut args = quic_lua_args();
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::Injected
        );
        // Drop is the first profile: before the first --filter- of the
        // strategy, ahead of the strategy's own UDP fake block.
        assert_eq!(args[5], "--filter-udp=443");
        assert_eq!(args[6], "--lua-desync=drop");
        assert_eq!(args[7], "--new");
        assert_eq!(args[8], "--filter-tcp=443");
        // The strategy's own UDP fake block survives, after the drop.
        let udp_fake = args
            .iter()
            .position(|a| a == "--filter-udp=443")
            .unwrap();
        assert_eq!(udp_fake, 5, "drop must be the first UDP/443 profile");
        // --wf-udp-out already covered 443: untouched.
        assert_eq!(args[2], "--wf-udp-out=443,19294-19344,50000-65535");
    }

    #[test]
    fn test_quic_kill_switch_appends_wf_udp_out_443() {
        // The flag every winws2 builder actually emits.
        let mut args = quic_lua_args();
        args[2] = "--wf-udp-out=19294-19344,50000-65535".to_string();
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::Injected
        );
        assert_eq!(args[2], "--wf-udp-out=19294-19344,50000-65535,443");
    }

    #[test]
    fn test_quic_kill_switch_appends_legacy_wf_udp_443() {
        // The Flowseal spelling, kept for custom profiles.
        let mut args = quic_lua_args();
        args[2] = "--wf-udp=19294-19344,50000-65535".to_string();
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::Injected
        );
        assert_eq!(args[2], "--wf-udp=19294-19344,50000-65535,443");
    }

    #[test]
    fn test_quic_kill_switch_patches_every_wf_flag() {
        // An exotic custom profile with both spellings: both get 443,
        // not just the first one found.
        let mut args = quic_lua_args();
        args[2] = "--wf-udp-out=19294-19344".to_string();
        args.insert(3, "--wf-udp=50000-65535".to_string());
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::Injected
        );
        assert_eq!(args[2], "--wf-udp-out=19294-19344,443");
        assert_eq!(args[3], "--wf-udp=50000-65535,443");
    }

    #[test]
    fn test_quic_kill_switch_skips_flowseal() {
        // winws (Flowseal) args: --dpi-desync-*, no --lua-init at all.
        let mut args = vec![
            "--wf-tcp=80,443".to_string(),
            "--wf-udp=443,50000-65535".to_string(),
            "--filter-udp=443".to_string(),
            "--dpi-desync=fake".to_string(),
        ];
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::NoAntidpi
        );
        assert_eq!(args.len(), 4, "Flowseal args must be untouched");
    }

    #[test]
    fn test_quic_kill_switch_skips_when_already_dropping() {
        let mut args = quic_lua_args();
        args.push("--lua-desync=drop".to_string());
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::AlreadyDropping
        );
        assert_eq!(
            args.iter().filter(|a| a.as_str() == "--lua-desync=drop").count(),
            1
        );
    }

    #[test]
    fn test_quic_kill_switch_rejects_antidpi_lookalike_init() {
        // A custom init whose NAME contains "antidpi" but is not the
        // vendored library: `drop` is undefined there, so the guard
        // must fail closed instead of killing the engine at start.
        let mut args = vec![
            "--lua-init=@lua/my-antidpi-tweaks.lua".to_string(),
            "--wf-udp-out=443".to_string(),
            "--filter-tcp=443".to_string(),
            "--lua-desync=fake".to_string(),
        ];
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::NoAntidpi
        );
    }

    #[test]
    fn test_quic_kill_switch_skips_without_filters() {
        let mut args = vec![
            "--lua-init=@lua/zapret-antidpi.lua".to_string(),
            "--wf-udp-out=443".to_string(),
        ];
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::NoFilters
        );
    }

    #[test]
    fn test_quic_kill_switch_skips_without_udp_capture() {
        // Antidpi loads and filters exist, but no --wf-udp flag
        // diverts UDP at all: the drop would be inert, so the
        // injection fails closed and the args are untouched.
        let mut args = vec![
            "--lua-init=@lua/zapret-lib.lua".to_string(),
            "--lua-init=@lua/zapret-antidpi.lua".to_string(),
            "--filter-tcp=443".to_string(),
            "--lua-desync=fake".to_string(),
        ];
        let before = args.clone();
        assert_eq!(
            Supervisor::inject_quic_kill_switch(&mut args),
            QuicKillSwitch::NoUdpCapture
        );
        assert_eq!(args, before);
    }

    #[test]
    fn prism_ws_loads_both_modules_before_the_video_profile() {
        use crate::platform::settings::SplitTunnelMode;
        for mode in [SplitTunnelMode::Full, SplitTunnelMode::Strict, SplitTunnelMode::GameMode] {
            let mut args = Supervisor::build_lua_preset_args(mode, "1024-65535", "1024-65535",
                Some("--lua-init=@zapret-lib.lua"), Some("--lua-init=@zapret-antidpi.lua"),
                Some("--lua-init=@zapret-prism.lua"), "lists/list-google.txt", "lists/ipset-all.txt",
                None, &lua_test_lists(), false, Supervisor::wssize_needs_globals("prism-ws"));
            Supervisor::add_ws_module(&mut args).unwrap();
            let position = |arg: &str| args.iter().position(|a| a == arg).unwrap();
            assert!(position("--lua-init=@zapret-wssize.lua") < position("--lua-init=@zapret-prism.lua"));
            assert!(position("--lua-init=@zapret-prism.lua") < position("--name=googlevideo_ws"));
            assert!(position("--hostlist-domains=googlevideo.com") < position("--lua-desync=wssize_first_retry"));
            #[cfg(windows)]
            if let Some(exe) = std::env::var_os("ZAPRET_TEST_ENGINE") {
                use std::os::windows::process::CommandExt;
                let out = std::process::Command::new(exe).env("__COMPAT_LAYER", "RunAsInvoker")
                    .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../bin"))
                    // Match no packets and avoid colliding with a running client's filter.
                    .creation_flags(0x08000000).args(["--dry-run", "--wf-raw-filter=false"]).args(&args).output().unwrap();
                assert!(out.status.success(), "Prism WS {mode:?} dry-run exited with {}\nstdout: {}\nstderr: {}",
                    out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            }
        }
    }

    /// Manual validation hook: dumps the built argument lists (one
    /// argument per line) to /tmp/imported-dryrun/ so they can be fed
    /// to the real nfqws2 v1.0.7 with --dry-run (strip --wf-* first,
    /// as the Linux nftables rewrite does). Not a CI test.
    #[test]
    #[ignore]
    fn dump_imported_args_for_dryrun() {
        let dir = std::path::Path::new("/tmp/imported-dryrun");
        std::fs::create_dir_all(dir).unwrap();
        for strat in crate::engine::imported_strategies::all() {
            let args = imported_test_args(strat.id, None);
            std::fs::write(dir.join(format!("{}.args", strat.id)), args.join("\n"))
                .unwrap();
        }
    }
}

