//! Tauri IPC Command Handlers
//!
//! Provides type-safe frontend-to-backend API endpoints for:
//! - Process life-cycle management (start, stop, status)
//! - Discovered Lua strategy listing
//! - Network diagnostics probes (YouTube, Discord)
//! - High-throughput micro-batched log retrieval and buffer reset
//! - Privilege verification and UAC self-elevation dispatch
//! - Third-party DPI software conflict detection and resolution

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{Manager, State};

use crate::engine::probes::{DiagnosticsReport, DiagnosticsService};
use crate::engine::supervisor::{CaptureState, LogEntry, SupervisorState, SupervisorStatus};
use crate::engine::tgproxy::TgProxyStatus;
use crate::platform::conflicts::{
    resolve_all_conflicts_excluding as platform_resolve_all_conflicts,
    scan_conflicts_excluding as platform_scan_conflicts, ConflictItem,
};
use crate::platform::privileges::{is_elevated, relaunch_elevated as platform_relaunch_elevated};
use crate::platform::process::{
    discover_strategies, kill_stray_winws2_processes, resolve_binaries, LuaStrategy, ZapretBinaries,
};

/// Combined system status response for frontend initial render and heartbeat.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SystemStatusResponse {
    pub is_elevated: bool,
    /// Whether the admin-gate flow applies on this platform: on Windows
    /// the GUI may need elevation to start the engine; on Linux the
    /// engine runs in zapret2-svc and the GUI is unprivileged by design,
    /// so the admin gate must never open there.
    pub admin_gate_applicable: bool,
    pub supervisor: SupervisorStatus,
    pub supervisor_fresh: bool,
    pub diagnostics: DiagnosticsReport,
    pub binaries: Option<ZapretBinaries>,
    pub conflicts: Vec<ConflictItem>,
}

/// Shared application state managed by Tauri runtime.
pub struct AppState {
    /// Makes explicit Quit single-flight and blocks delayed autostart work.
    pub exit_started: Arc<AtomicBool>,
    /// Serializes engine changes and service migration with Quit. Manual
    /// requests advance this revision even if they leave the PID unchanged.
    pub start_gate: Arc<tokio::sync::RwLock<u32>>,
    /// Where the engine runs: in-process or attached to zapret2-svc.exe.
    /// Swapped to Remote when the GUI attaches to a running service.
    pub backend: Arc<parking_lot::RwLock<crate::svc_client::SupervisorBackend>>,
    pub diagnostics: Arc<DiagnosticsService>,
    /// One strategy measurement owns the shared engine. Manual start/stop
    /// and Quit remain available while its HTTP checks are in flight.
    pub strategy_probe_lock: tokio::sync::Mutex<()>,
    pub cached_binaries: Arc<parking_lot::RwLock<CachedBinaries>>,
    /// Auxiliary long-lived processes (sidecars) managed by the app.
    /// `install_update` fails closed while any of them is active, so the
    /// installation directory is never renamed out from under a running child.
    pub sidecars: Vec<Arc<dyn crate::engine::managed::ManagedSidecar>>,
    /// Where the Telegram bridge runs: in-process or inside zapret2-svc.exe.
    /// Swapped to Remote when the GUI attaches to a running service.
    pub tgproxy: Arc<parking_lot::RwLock<crate::svc_client::TgproxyBackend>>,
    /// Block classifier (§4.2): process-local cycle lock (a second
    /// parallel classify_target is rejected), the cancel flag the
    /// probe orchestration polls between legs, and the one-shot
    /// dead-man restore record the frontend turns into a notice (§4.3).
    pub classifier_lock: Arc<tokio::sync::Mutex<()>>,
    pub classifier_cancel: Arc<std::sync::atomic::AtomicBool>,
    pub classifier_restored: parking_lot::Mutex<Option<tokio::sync::oneshot::Receiver<ClassifierSession>>>,
}

fn ensure_exit_flag_clear(exit_started: &AtomicBool) -> Result<(), String> {
    if exit_started.load(Ordering::SeqCst) {
        Err("APP_EXITING".into())
    } else {
        Ok(())
    }
}

pub fn ensure_not_exiting(state: &AppState) -> Result<(), String> {
    ensure_exit_flag_clear(&state.exit_started)
}

/// TTL for the resolved-binaries cache: binaries are re-discovered at most this often,
/// so a newly installed/updated winws2.exe is picked up without an app restart.
const BINARIES_CACHE_TTL: Duration = Duration::from_secs(300);

/// Cached binary discovery result with its resolution timestamp.
#[derive(Debug, Clone)]
pub struct CachedBinaries {
    pub resolved: Option<ZapretBinaries>,
    pub resolved_at: Option<Instant>,
}

fn cached_binaries(cache: &parking_lot::RwLock<CachedBinaries>) -> Option<ZapretBinaries> {
    {
        let guard = cache.read();
        if let (Some(binaries), Some(at)) = (&guard.resolved, guard.resolved_at) {
            if at.elapsed() < BINARIES_CACHE_TTL {
                return Some(binaries.clone());
            }
        }
    }
    let resolved = resolve_binaries().ok();
    *cache.write() = CachedBinaries {
        resolved: resolved.clone(),
        resolved_at: Some(Instant::now()),
    };
    resolved
}

/// Retrieves the complete status snapshot of the application.
#[tauri::command]
pub async fn get_system_status(state: State<'_, AppState>) -> Result<SystemStatusResponse, String> {
    let elevated = is_elevated().unwrap_or(false);
    let backend = state.backend.read().clone();
    let (supervisor, supervisor_fresh) = backend.status_with_freshness().await;
    let diag = state.diagnostics.get_report();

    // Filesystem and OS process/service enumeration are synchronous. Keep the
    // async workers available for IPC even on slow disks and busy machines.
    let cache = state.cached_binaries.clone();
    let pid = supervisor.pid;
    let (binaries, conflicts) = tokio::task::spawn_blocking(move || {
        (cached_binaries(&cache), platform_scan_conflicts(pid))
    })
    .await
    .map_err(|e| format!("system status task failed: {e}"))?;

    Ok(SystemStatusResponse {
        is_elevated: elevated,
        admin_gate_applicable: cfg!(windows),
        supervisor,
        supervisor_fresh,
        diagnostics: diag,
        binaries,
        conflicts,
    })
}

/// Account lookup and Task Scheduler COM calls can block. Don't hold up
/// initial engine status or repeat them when listing running apps.
#[tauri::command]
pub async fn get_autostart_status() -> Result<crate::platform::AutostartStatus, String> {
    tokio::task::spawn_blocking(crate::platform::autostart_status)
        .await
        .map_err(|_| "AUTOSTART_NOT_VERIFIED".to_string())?
}

/// Enables or disables autostart on Windows logon.
#[tauri::command]
pub async fn set_autostart_status(enable: bool) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || crate::platform::set_autostart(enable))
        .await
        .map_err(|_| "AUTOSTART_NOT_VERIFIED".to_string())?
}

/// Discovers and lists all Lua DPI bypass strategies available on the host.
#[tauri::command]
pub async fn list_strategies() -> Result<Vec<LuaStrategy>, String> {
    tokio::task::spawn_blocking(discover_strategies)
        .await
        .map_err(|e| format!("strategy discovery task failed: {e}"))?
        .map_err(|e| e.to_string())
}

/// Lightweight heartbeat response: supervisor state + elevation only.
///
/// Unlike `get_system_status`, this performs no process snapshot, service queries or
/// registry reads — safe to poll every few seconds from the UI heartbeat.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SupervisorStatusResponse {
    pub is_elevated: bool,
    /// Whether the admin-gate flow applies on this platform (see
    /// `SystemStatusResponse::admin_gate_applicable`).
    pub admin_gate_applicable: bool,
    pub supervisor: SupervisorStatus,
    pub supervisor_fresh: bool,
    pub engine_revision: u32,
}

/// The state visible when a multi-step operation decided to act. Check it
/// again inside the same gate as tray and window actions, before mutating.
#[derive(Debug, serde::Deserialize)]
pub struct EngineSnapshot {
    pub engine_revision: u32,
    pub state: SupervisorState,
    pub pid: Option<u32>,
    pub active_strategy: Option<String>,
    #[serde(default)]
    pub active_custom_args: bool,
}

impl EngineSnapshot {
    pub(crate) fn matches(&self, revision: u32, status: &SupervisorStatus) -> bool {
        self.engine_revision == revision && self.state == status.state && self.pid == status.pid
            && self.active_strategy == status.active_strategy && self.active_custom_args == status.active_custom_args
    }

    async fn verify(&self, revision: u32, backend: &crate::svc_client::SupervisorBackend) -> Result<SupervisorStatus, String> {
        let status = live_probe_status(backend).await?;
        if !self.matches(revision, &status) {
            return Err("ENGINE_CHANGED".into());
        }
        Ok(status)
    }
}

/// Heartbeats may reuse the last good status during a brief IPC outage.
/// Actions that might restart a process must explicitly require a live read.
#[tauri::command]
pub async fn get_supervisor_status(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    live: Option<bool>,
) -> Result<SupervisorStatusResponse, String> {
    let live = live.unwrap_or(false);
    // A heartbeat is display-only and should not queue behind a slow attach.
    let guard = if live { Some(state.start_gate.read().await) } else { None };
    let backend = state.backend.read().clone();
    // A broken request stream is discarded. A read-only handshake also
    // lets a hidden watchdog recover without waiting for a foreground poll.
    if let crate::svc_client::SupervisorBackend::Remote(client) = &backend {
        client.reconnect_for_read(&app).await;
    }
    let (supervisor, supervisor_fresh) = if live {
        (live_probe_status(&backend).await?, true)
    } else {
        backend.status_with_freshness().await
    };
    Ok(SupervisorStatusResponse {
        engine_revision: guard.as_deref().copied().unwrap_or_default(),
        is_elevated: is_elevated().unwrap_or(false),
        admin_gate_applicable: cfg!(windows),
        supervisor,
        supervisor_fresh,
    })
}

/// Starts `winws2.exe` using the specified strategy and options.
///
/// Prefers the detached `zapret2-svc.exe` service when its binary is present:
/// the engine then outlives this GUI process. Falls back to in-process when
/// the svc binary is missing or fails to attach.
#[tauri::command]
pub async fn start_supervisor(
    strategy_id: Option<String>,
    custom_args: Option<Vec<String>>,
    expected: Option<EngineSnapshot>,
    state: State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let mut revision = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    if let Some(expected) = expected {
        // A restore or watchdog switch must act on the backend it measured.
        let backend = state.backend.read().clone();
        expected.verify(*revision, &backend).await?;
        return backend.start(strategy_id, custom_args).await;
    }
    *revision = revision.wrapping_add(1);
    start_with_attach(&state, &app, strategy_id, custom_args).await
}

pub async fn autostart_if_idle(app: &tauri::AppHandle) -> Result<(), String> {
    start_if_idle(app, None).await
}

pub async fn start_if_idle(app: &tauri::AppHandle, update_profile: Option<String>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut revision = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    if *revision != 0 || state.classifier_lock.try_lock().is_err() { return Ok(()); }
    let backend = state.backend.read().clone();
    let status = live_probe_status(&backend).await?;
    if let Some(profile) = update_profile {
        if !can_resume_update(*revision, &status) || state.strategy_probe_lock.try_lock().is_err() {
            return Ok(());
        }
        // A service may have appeared between the initial local read and
        // attachment. Never replace a process found on the attached backend.
        let attached = attach_for_start(&state, app, true).await?;
        if can_resume_update(*revision, &live_probe_status(&attached).await?) {
            *revision = revision.wrapping_add(1);
            attached.start(Some(profile), None).await?;
        }
    } else if matches!(status.state, SupervisorState::Stopped | SupervisorState::Error) {
        *revision = revision.wrapping_add(1);
        start_with_attach(&state, app, None, None).await?;
    }
    Ok(())
}

fn can_resume_update(revision: u32, status: &SupervisorStatus) -> bool {
    revision == 0 && status.state == SupervisorState::Stopped && status.pid.is_none()
        && !status.active_custom_args
}

/// Act only on the operation shown in the menu. If the window or a probe
/// changed the state while the menu was open, refresh instead of toggling it.
pub async fn set_running_from_tray(app: &tauri::AppHandle, expected: &EngineSnapshot) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut revision = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    let backend = state.backend.read().clone();
    if *revision != expected.engine_revision {
        return Ok(());
    }
    let current = live_probe_status(&backend).await?;
    let Some(enable) = crate::tray_control::verified_action(expected, *revision, &current) else {
        return Ok(());
    };
    *revision = revision.wrapping_add(1);
    if enable {
        start_with_attach(&state, app, None, None).await
    } else {
        backend.stop().await
    }
}

async fn start_with_attach(
    state: &AppState,
    app: &tauri::AppHandle,
    strategy_id: Option<String>,
    custom_args: Option<Vec<String>>,
) -> Result<(), String> {
    attach_for_start(state, app, false).await?.start(strategy_id, custom_args).await
}

async fn attach_for_start(
    state: &AppState,
    app: &tauri::AppHandle,
    require_attachment: bool,
) -> Result<crate::svc_client::SupervisorBackend, String> {
    // NOTE (M-1): the fail-closed admin gate lives inside Supervisor::start()
    // itself (and inside the svc), so tray/autostart callers get the same
    // protection. This command only translates the error for the UI
    // (ADMIN_REQUIRED -> admin modal).
    let backend = state.backend.read().clone();
    if crate::svc_client::backend_needs_attach(&backend).await
    {
        // If the Telegram bridge runs in-process, stop it BEFORE the svc is
        // spawned: the svc autostarts its own bridge from the persisted flag
        // and must find the listen port free, and the local copy must not be
        // left running unmanaged after the pointer moves to Remote.
        let tgproxy = state.tgproxy.read().clone();
        let bridge_was_running = tgproxy.stop_local_for_migration().await;
        match crate::svc_client::ensure_svc_attached(std::time::Duration::from_secs(10)).await
        {
            Ok(client) => {
                *state.backend.write() =
                    crate::svc_client::SupervisorBackend::Remote(client.clone());
                // The Telegram bridge follows the engine into the svc.
                *state.tgproxy.write() =
                    crate::svc_client::TgproxyBackend::Remote(client);
                // Re-check the local copy: it may have been (re)started
                // while the attach was in flight.
                tgproxy.stop_local_for_migration().await;
                crate::svc_client::SvcClient::ensure_event_forwarder(app);
            }
            Err(e) => {
                if bridge_was_running {
                    tgproxy.restart_local().await;
                }
                if require_attachment { return Err(format!("SVC_UNREACHABLE: {e}")); }
                eprintln!("svc attach failed, falling back to in-process engine: {e}");
            }
        }
    }
    Ok(state.backend.read().clone())
}

/// Stops the active `winws2.exe` instance and releases WinDivert.
#[tauri::command]
pub async fn stop_supervisor(state: State<'_, AppState>, expected: Option<EngineSnapshot>) -> Result<(), String> {
    let mut revision = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    let backend = state.backend.read().clone();
    if let Some(expected) = expected {
        expected.verify(*revision, &backend).await?;
    } else {
        *revision = revision.wrapping_add(1);
    }
    backend.stop().await
}

/// Retrieves the latest network probe diagnostics (YouTube TLS 1.3 & Discord).
#[tauri::command]
pub async fn get_probe_metrics(
    state: State<'_, AppState>,
    targets: Option<Vec<crate::engine::probes::ProbeTarget>>,
) -> Result<DiagnosticsReport, String> {
    state.diagnostics.visible_report(targets).await
}

/// Forces an immediate network probe diagnostics run, with the deep
/// YouTube body probe: the watchdog and manual refreshes must see the
/// ~16 KB TCP freeze the light probe cannot. Visible screens reuse the result.
#[tauri::command]
pub async fn refresh_probes(state: State<'_, AppState>) -> Result<DiagnosticsReport, String> {
    state.diagnostics.run_probes_now_deep().await
}

/// A live forwarder confirms activation via `logs-source-changed` after the
/// service has subscribed. Local views can read their snapshot immediately.
#[tauri::command]
pub fn set_log_stream_active(active: bool) -> bool {
    let stream = &crate::engine::events::LOG_STREAM;
    let changed = stream.send_if_modified(|current| {
        if *current == active { return false; }
        *current = active;
        true
    });
    active && changed && stream.receiver_count() != 0
}

/// Retrieves all buffered logs currently in the Ring Buffer.
#[tauri::command]
pub async fn get_logs(state: State<'_, AppState>) -> Result<Vec<LogEntry>, String> {
    let backend = state.backend.read().clone();
    backend.recent_logs(crate::engine::supervisor::MAX_LOG_CAPACITY).await
}

/// Clears the log ring buffer.
#[tauri::command]
pub async fn clear_logs(state: State<'_, AppState>) -> Result<Option<u64>, String> {
    let backend = state.backend.read().clone();
    backend.clear_logs().await
}

/// Relaunches the application with UAC Administrator privileges.
#[tauri::command]
pub async fn relaunch_elevated() -> Result<(), String> {
    platform_relaunch_elevated().map_err(|e| e.to_string())
}

/// Finds and forcefully terminates any orphaned `winws2.exe` instances left running,
/// protecting the actively running process from accidental termination.
#[tauri::command]
pub async fn kill_stray_processes(state: State<'_, AppState>) -> Result<usize, String> {
    let _guard = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    let backend = state.backend.read().clone();
    let active_pid = live_probe_status(&backend).await?.pid;
    let count = kill_stray_winws2_processes(active_pid);
    Ok(count)
}

/// Scans for conflicting DPI bypass processes and Windows services.
#[tauri::command]
pub async fn scan_conflicts(state: State<'_, AppState>) -> Result<Vec<ConflictItem>, String> {
    let backend = state.backend.read().clone();
    let pid = backend.get_status().await.pid;
    tokio::task::spawn_blocking(move || platform_scan_conflicts(pid))
        .await
        .map_err(|e| format!("conflict scan task failed: {e}"))
}

/// Terminates conflicting DPI bypass processes and stops conflicting Windows services.
#[tauri::command]
pub async fn resolve_conflicts(state: State<'_, AppState>) -> Result<usize, String> {
    let _guard = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    let backend = state.backend.read().clone();
    let pid = live_probe_status(&backend).await?.pid;
    platform_resolve_all_conflicts(pid)
}

/// Diagnoses the WinDivert driver service registration (GUI-local: the GUI
/// runs elevated, so the SCM queries need no svc round-trip).
#[tauri::command]
pub async fn check_windivert_driver(
) -> Result<crate::platform::windivert_common::WindivertDriverStatus, String> {
    Ok(crate::platform::windivert::check_windivert_driver())
}

/// Repairs a broken WinDivert driver registration (GUI-local).
/// Refuses unless the engine is fully stopped or in error — deleting the
/// driver service from under a live winws would blackhole traffic, and
/// deleting it while the engine is starting or stopping would kill the
/// start in progress.
#[tauri::command]
pub async fn repair_windivert_driver(
    state: State<'_, AppState>,
) -> Result<crate::platform::windivert_common::WindivertRepairResult, String> {
    let _guard = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    let backend = state.backend.read().clone();
    let status = live_probe_status(&backend).await?;
    if status.pid.is_some() || !matches!(
        status.state,
        SupervisorState::Stopped | SupervisorState::Error
    ) {
        return Err("Остановите обход перед починкой драйвера.".to_string());
    }
    Ok(crate::platform::windivert::repair_windivert_driver())
}

/// Saves or updates a custom user profile and returns the refreshed strategy list.
#[tauri::command]
pub async fn save_custom_profile(strategy: LuaStrategy) -> Result<Vec<LuaStrategy>, String> {
    crate::platform::custom_profiles::save_custom_profile(strategy)?;
    discover_strategies().map_err(|e| e.to_string())
}

/// Deletes a custom user profile by ID and returns the refreshed strategy list.
#[tauri::command]
pub async fn delete_custom_profile(id: String) -> Result<Vec<LuaStrategy>, String> {
    crate::platform::custom_profiles::delete_custom_profile(&id)?;
    discover_strategies().map_err(|e| e.to_string())
}

/// Parses a command line string into separate arguments with variable expansion.
#[tauri::command]
pub async fn parse_args_string(raw: String) -> Result<Vec<String>, String> {
    let resolved = resolve_binaries().map_err(|e| e.to_string())?;
    let lists_dir = resolved.lists_dir.unwrap_or_else(|| resolved.bin_dir.join("../lists"));
    Ok(crate::platform::custom_profiles::parse_command_line_args(&raw, &resolved.bin_dir, &lists_dir))
}

/// Full graceful shutdown for the explicit exit paths — the tray "Выход"
/// item and `exit_app`. The X button and OS close request hide to tray by
/// design; only explicit Quit tears everything down. Processes from this
/// install are terminated and awaited before WinDivert is stopped and its
/// final SCM state is verified. Failure leaves the GUI open for a retry.
pub async fn graceful_exit(app: &tauri::AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let exit_guard = match tokio::time::timeout(Duration::from_secs(10), state.start_gate.write()).await {
        Ok(guard) => guard,
        Err(_) => {
            let logger = crate::engine::logger::FileLogger::new();
            logger.write_entry(
                "ERROR",
                "Quit teardown failed: a Start operation is still in progress",
            );
            logger.flush();
            return Err("a Start operation is still in progress".into());
        }
    };
    if state.exit_started.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    drop(exit_guard);

    let logger = crate::engine::logger::FileLogger::new();
    logger.write_entry("INFO", "Quit teardown started");
    let result = graceful_exit_inner(app, &logger).await;
    if let Err(e) = &result {
        state.exit_started.store(false, Ordering::SeqCst);
        logger.write_entry("ERROR", &format!("Quit teardown failed: {e}"));
        logger.flush();
    }
    result
}

async fn graceful_exit_inner(
    app: &tauri::AppHandle,
    logger: &crate::engine::logger::FileLogger,
) -> Result<(), String> {
    let (tgproxy, backend) = {
        let state = app.state::<AppState>();
        let tgproxy = state.tgproxy.read().clone();
        let backend = state.backend.read().clone();
        (tgproxy, backend)
    };
    let deadline = Instant::now() + Duration::from_secs(30);

    let mut target_paths = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            #[cfg(windows)]
            target_paths.push(parent.join("zapret2-svc.exe"));
            #[cfg(not(windows))]
            target_paths.push(parent.join("zapret2-svc"));
        }
    }
    let status_before = tokio::time::timeout(Duration::from_secs(2), backend.get_status())
        .await
        .ok();
    if let Some(path) = status_before.as_ref().and_then(|s| s.binary_path.as_ref()) {
        target_paths.push(std::path::PathBuf::from(path));
    }
    if let Ok(binaries) = resolve_binaries() {
        target_paths.push(binaries.winws2_exe);
        if let Some(path) = binaries.winws_exe {
            target_paths.push(path);
        }
        if let Some(path) = binaries.winws2_split_exe {
            target_paths.push(path);
        }
    }
    target_paths.sort();
    target_paths.dedup();

    if !tgproxy.is_remote() {
        let _ = tokio::time::timeout(Duration::from_secs(5), tgproxy.stop()).await;
    }

    if !backend.is_remote() {
        logger.write_entry("INFO", "Quit: stopping Local backend");
        let remaining = deadline.saturating_duration_since(Instant::now());
        let stop_timeout = remaining.min(Duration::from_secs(8));
        match tokio::time::timeout(stop_timeout, backend.stop()).await {
            Ok(Ok(())) => logger.write_entry("INFO", "Quit: Local backend stopped"),
            Ok(Err(e)) => logger.write_entry(
                "WARN",
                &format!("Quit: Local backend stop failed, using path fallback: {e}"),
            ),
            Err(_) => logger.write_entry(
                "WARN",
                "Quit: Local backend stop timed out, using path fallback",
            ),
        }
    }

    // Best-effort graceful svc shutdown, bounded so a wedged pipe cannot hang
    // Quit. A Local GUI also connects here to stop a stale detached svc.
    let graceful = async {
        let client = match &backend {
            crate::svc_client::SupervisorBackend::Remote(c) => Some(c.clone()),
            _ => crate::svc_client::SvcClient::connect()
                .await
                .ok()
                .map(std::sync::Arc::new),
        };
        if let Some(client) = client {
            let _ = client.shutdown().await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(4), graceful).await;

    // The svc acknowledges before it has finished stopping. Give the graceful
    // path time to release the engine and bridge before targeted force-kill.
    let svc_deadline = (Instant::now() + Duration::from_secs(6)).min(deadline);
    while crate::svc_client::svc_is_alive().await {
        if Instant::now() >= svc_deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    logger.write_entry("INFO", "Quit: svc graceful wait finished");

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("teardown deadline expired before process cleanup".into());
    }
    let wait = remaining.min(Duration::from_secs(5));
    let terminated = tokio::task::spawn_blocking(move || {
        crate::platform::process::terminate_processes_at_paths(&target_paths, wait)
    })
    .await
    .map_err(|e| format!("process cleanup task failed: {e}"))??;
    logger.write_entry(
        "INFO",
        &format!("Quit: targeted process sweep finished, terminated={terminated}"),
    );

    // Only touch the driver after every owned engine/svc process has exited.
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("teardown deadline expired before WinDivert cleanup".into());
    }
    let driver_cleanup = crate::platform::process::cleanup_windivert_driver();
    tokio::time::timeout(remaining.min(Duration::from_secs(12)), driver_cleanup)
        .await
        .map_err(|_| "WinDivert cleanup timed out".to_string())??;
    logger.write_entry("INFO", "Quit: WinDivert cleanup verified");
    logger.write_entry("INFO", "Quit teardown completed");
    logger.flush();
    app.exit(0);
    Ok(())
}

/// Exits the application cleanly, stopping the Telegram bridge, the background
/// supervisor and WinDivert first.
#[tauri::command]
pub async fn exit_app(app: tauri::AppHandle) -> Result<(), String> {
    graceful_exit(&app).await
}

/// Returns all available domain/hostlist files in the lists directory.
#[tauri::command]
pub async fn list_domain_files() -> Result<Vec<String>, String> {
    crate::platform::lists::list_domain_files()
}

/// Reads domain entries from a specific file in the lists directory.
#[tauri::command]
pub async fn read_domain_list(filename: String) -> Result<Vec<String>, String> {
    crate::platform::lists::read_domains(&filename)
}

/// Adds a domain to a specific list file and returns the updated domain list.
#[tauri::command]
pub async fn add_domain_to_list(filename: String, domain: String) -> Result<Vec<String>, String> {
    crate::platform::lists::add_domain_to_list(&filename, &domain)
}

/// Removes a domain from a specific list file and returns the updated domain list.
#[tauri::command]
pub async fn remove_domain_from_list(filename: String, domain: String) -> Result<Vec<String>, String> {
    crate::platform::lists::remove_domain_from_list(&filename, &domain)
}

/// Removes a domain from the auto-hostlist (list-auto.txt) and pins
/// it into list-exclude-user.txt, so the engine never learns it
/// again (design §4). Returns the remaining auto-list entries.
#[tauri::command]
pub async fn remove_auto_domain(domain: String) -> Result<Vec<String>, String> {
    crate::platform::lists::remove_auto_domain(&domain)
}

/// Flushes Windows DNS client cache via ipconfig /flushdns.
#[tauri::command]
pub async fn flush_dns_cache() -> Result<String, String> {
    crate::platform::lists::flush_dns_cache()
}

/// Opens the lists directory in Windows Explorer.
#[tauri::command]
pub async fn open_lists_folder() -> Result<(), String> {
    crate::platform::lists::open_lists_folder()
}

/// Opens the lists directory in Windows Explorer (alias).
#[tauri::command]
pub async fn reveal_lists_folder() -> Result<(), String> {
    crate::platform::lists::open_lists_folder()
}

/// Opens the persistent logs folder in Windows Explorer. Returns the opened
/// path so the UI can report failures visibly instead of swallowing them.
#[tauri::command]
pub async fn open_logs_folder(state: State<'_, AppState>) -> Result<String, String> {
    let path = state.backend.read().clone().open_logs_folder()?;
    Ok(path.to_string_lossy().to_string())
}

/// Retrieves the absolute file path to the active log file.
#[tauri::command]
pub async fn get_log_file_path(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.backend.read().clone().get_log_file_path())
}

/// Probes a user-specified custom target domain or URL.
#[tauri::command]
pub async fn ping_custom_target(
    target: String,
    state: State<'_, AppState>,
) -> Result<crate::engine::probes::ProbeMetric, String> {
    Ok(state.diagnostics.probe_custom(&target).await)
}

/// Probes one strategy for real: starts the engine on it, waits until it
/// reports Running, then probes YouTube, Discord and Discord CDN through
/// it. The engine is left running on this strategy: the caller (the
/// auto-tune loop) moves to the next candidate or restores the original
/// state afterwards.
///
/// A strategy that is not installed returns an error result WITHOUT
/// starting the engine: starting an unknown id would silently fall back
/// to flowseal-alt and probe the wrong strategy under this id's name.
/// A start failure likewise returns an error result instead of failing
/// the whole loop, so one broken strategy cannot hide the others.
#[tauri::command]
pub async fn probe_strategy(
    strategy_id: String,
    expected: EngineSnapshot,
    reuse_running: Option<bool>,
    check_video: Option<bool>,
    comparison: Option<bool>,
    network_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<crate::engine::probes::StrategyProbeResult, String> {
    let _probe = state.strategy_probe_lock.try_lock().map_err(|_| "PROBE_BUSY".to_string())?;
    let network = match crate::network::begin(network_id).await {
        Ok(network) => network,
        Err(e) => return Ok(probe_error_result(&strategy_id, &strategy_id, &e)),
    };
    let strategy_name = match resolve_strategy_name(&strategy_id) {
        Some(name) => name,
        None => {
            return Ok(probe_error_result(
                &strategy_id,
                &strategy_id,
                &format!("Стратегия {} не найдена", strategy_id),
            ));
        }
    };

    let diag = state.diagnostics.for_strategy().map_err(|e| e.to_string())?;
    let (backend, running) = match start_engine_for_probe(
        &state, &expected, &strategy_id, reuse_running.unwrap_or(false),
    ).await {
        Ok(running) => running,
        Err(e) => return Ok(e.full(&strategy_id, &strategy_name)),
    };

    // Finals only (a handful of strategies): YouTube runs the deep
    // body probe so a strategy that passes the handshake but freezes
    // at ~16 KB scores Degraded instead of winning the auto-pick.
    // The screen phase keeps the light probe.
    let (yt, disc, cdn) = tokio::join!(
        crate::engine::probes::repeat_probe("youtube_web_body", || diag.probe_youtube_deep()),
        crate::engine::probes::repeat_probe("discord_gateway", || diag.probe_discord()),
        crate::engine::probes::repeat_probe("discord_cdn_image", || diag.probe_discord_cdn())
    );

    // Only manual YouTube/all finals incur video traffic. The sample must finish
    // before the ownership/network checks and cannot mutate Smart Hosts.
    let mut limited = [&yt, &disc, &cdn].iter().any(|probe| probe.metric.http_status == Some(429));
    let youtube_video = if !limited && check_video == Some(true) && score_of(yt.metric.status) > 0 {
        // Manual intervention during the HTTP checks should not start a
        // separate media request against a different process.
        if *state.start_gate.read().await != expected.engine_revision || state.exit_started.load(Ordering::SeqCst) {
            return Ok(probe_error_result(&strategy_id, &strategy_name, "ENGINE_CHANGED"));
        }
        if let Err(e) = probe_engine_state(&backend, &strategy_id, running).await {
            return Ok(ProbeFailure::observed(e, running).full(&strategy_id, &strategy_name));
        }
        Some(crate::engine::speedtest::sample_video(true).await)
    } else {
        None
    };
    limited |= youtube_video.as_ref().is_some_and(|video| video.http_status == Some(429));
    let score = score_of(yt.metric.status) + score_of(disc.metric.status) + score_of(cdn.metric.status);
    let latencies: Vec<u64> = [yt.metric.latency_ms, disc.metric.latency_ms, cdn.metric.latency_ms]
        .into_iter()
        .flatten()
        .collect();
    let average_ping_ms = if latencies.is_empty() {
        None
    } else {
        Some(latencies.iter().sum::<u64>() / (latencies.len() as u64))
    };

    if let Err(e) = probe_engine_state(&backend, &strategy_id, running).await {
        return Ok(ProbeFailure::observed(e, running).full(&strategy_id, &strategy_name));
    }

    {
        let revision = state.start_gate.read().await;
        if *revision != expected.engine_revision || state.exit_started.load(Ordering::SeqCst) {
            return Ok(probe_error_result(&strategy_id, &strategy_name, "ENGINE_CHANGED"));
        }
        let success = crate::network::StrategySuccess {
            strategy: strategy_id.clone(),
            youtube: yt.metric.status == crate::engine::probes::ProbeStatus::Operational
                && youtube_video.as_ref().is_some_and(|v| v.status == crate::engine::speedtest::VideoStatus::Received),
            discord: disc.metric.status == crate::engine::probes::ProbeStatus::Operational
                && cdn.metric.status == crate::engine::probes::ProbeStatus::Operational,
        };
        // Comparisons must still validate network identity, but the last
        // measured profile must not become the next auto-tune preference.
        let remember = (!limited && comparison != Some(true)).then_some(success);
        if let Err(e) = crate::network::finish(network, remember).await {
            let mut result = probe_error_result(&strategy_id, &strategy_name, &e);
            // The check failed after we launched this process. Preserve its
            // ownership so cancellation can restore or stop our own engine.
            result.engine_pid = Some(running);
            return Ok(result);
        }
    }

    Ok(crate::engine::probes::StrategyProbeResult {
        strategy_id,
        engine_pid: Some(running),
        strategy_name,
        youtube_status: yt.metric.status,
        youtube_ms: yt.metric.latency_ms,
        youtube_evidence: yt.evidence,
        youtube_video,
        discord_status: disc.metric.status,
        discord_ms: disc.metric.latency_ms,
        discord_evidence: disc.evidence,
        discord_cdn_status: cdn.metric.status,
        discord_cdn_ms: cdn.metric.latency_ms,
        discord_cdn_evidence: cdn.evidence,
        score: if limited { 0 } else { score },
        average_ping_ms,
        engine_running: true,
        error: limited.then(|| "PROBE_RATE_LIMITED".into()),
    })
}

/// Screens one strategy for real, YouTube Web, Discord Gateway and Discord CDN:
/// phase 1 of the two-phase auto-tune. Same engine discipline as probe_strategy
/// (start, wait for Running, 1s settle, Running-at-both-ends check) —
/// only the probe set is smaller, so a screen pass is cheaper than a
/// full probe. Deep YouTube body transfer is deferred. Finalists get the
/// full probe_strategy in phase 2. Same unknown-id and start-failure
/// rules as probe_strategy.
#[tauri::command]
pub async fn probe_strategy_screen(
    strategy_id: String,
    expected: EngineSnapshot,
    network_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<crate::engine::probes::StrategyScreenResult, String> {
    let _probe = state.strategy_probe_lock.try_lock().map_err(|_| "PROBE_BUSY".to_string())?;
    let network = match crate::network::begin(network_id).await {
        Ok(network) => network,
        Err(e) => return Ok(screen_error_result(&strategy_id, &strategy_id, &e)),
    };
    let strategy_name = match resolve_strategy_name(&strategy_id) {
        Some(name) => name,
        None => {
            return Ok(screen_error_result(
                &strategy_id,
                &strategy_id,
                &format!("Стратегия {} не найдена", strategy_id),
            ));
        }
    };

    let diag = state.diagnostics.for_strategy().map_err(|e| e.to_string())?;
    let (backend, running) = match start_engine_for_probe(&state, &expected, &strategy_id, false).await {
        Ok(running) => running,
        Err(e) => return Ok(e.screen(&strategy_id, &strategy_name)),
    };

    let (yt, discord, cdn) = tokio::join!(
        crate::engine::probes::repeat_probe("youtube_web", || diag.probe_youtube_web_content()),
        crate::engine::probes::repeat_probe("discord_gateway", || diag.probe_discord()),
        crate::engine::probes::repeat_probe("discord_cdn_image", || diag.probe_discord_cdn()),
    );

    if let Err(e) = probe_engine_state(&backend, &strategy_id, running).await {
        return Ok(ProbeFailure::observed(e, running).screen(&strategy_id, &strategy_name));
    }
    if let Err(e) = crate::network::finish(network, None).await {
        let mut result = screen_error_result(&strategy_id, &strategy_name, &e);
        result.engine_pid = Some(running);
        return Ok(result);
    }

    let limited = [&yt, &discord, &cdn].iter().any(|probe| probe.metric.http_status == Some(429));
    Ok(crate::engine::probes::StrategyScreenResult {
        strategy_id,
        engine_pid: Some(running),
        strategy_name,
        youtube_status: yt.metric.status,
        youtube_ms: yt.metric.latency_ms,
        youtube_evidence: yt.evidence,
        discord_status: discord.metric.status,
        discord_ms: discord.metric.latency_ms,
        discord_evidence: discord.evidence,
        discord_cdn_status: cdn.metric.status,
        discord_cdn_ms: cdn.metric.latency_ms,
        discord_cdn_evidence: cdn.evidence,
        engine_running: true,
        error: limited.then(|| "PROBE_RATE_LIMITED".into()),
    })
}

/// Resolves a strategy id to its display name, or None when the id is
/// not installed. Shared by the full probe and the screen: probing an
/// unknown id would silently fall back to flowseal-alt and measure the
/// wrong strategy under this id's name.
fn resolve_strategy_name(strategy_id: &str) -> Option<String> {
    discover_strategies()
        .unwrap_or_default()
        .iter()
        .find(|s| s.id == strategy_id)
        .map(|s| s.name.clone())
}

// A broken pipe invalidates the measurement, but the candidate may still be
// running. Keep only a previously verified PID for the guarded restore. The
// UI must re-read the process, profile and manual revision before acting.
struct ProbeFailure {
    message: String,
    restore_pid: Option<u32>,
}

impl From<String> for ProbeFailure {
    fn from(message: String) -> Self {
        Self { message, restore_pid: None }
    }
}

impl ProbeFailure {
    fn observed(message: String, pid: u32) -> Self {
        let restore_pid = (pid > 0 && message.starts_with("SVC_UNREACHABLE")).then_some(pid);
        Self { message, restore_pid }
    }

    fn full(self, id: &str, name: &str) -> crate::engine::probes::StrategyProbeResult {
        let mut result = probe_error_result(id, name, &self.message);
        result.engine_pid = self.restore_pid;
        result
    }

    fn screen(self, id: &str, name: &str) -> crate::engine::probes::StrategyScreenResult {
        let mut result = screen_error_result(id, name, &self.message);
        result.engine_pid = self.restore_pid;
        result
    }
}

/// Wait for Running (up to ~6s), then for this child's capture signal.
/// Never hold the start gate while waiting for the driver or the network.
async fn start_engine_for_probe(
    state: &AppState,
    expected: &EngineSnapshot,
    strategy_id: &str,
    reuse_running: bool,
) -> Result<(crate::svc_client::SupervisorBackend, u32), ProbeFailure> {
    // Quit must wait for an in-flight launch, but never for network probes.
    let (backend, mut reused) = {
        let revision = state.start_gate.write().await;
        ensure_not_exiting(state)?;
        let backend = state.backend.read().clone();
        let status = expected.verify(*revision, &backend).await?;
        // A full check can reuse the screened process or a running baseline.
        if reuse_running {
            confirmation_pid(expected, strategy_id)?;
            if status.capture_state != Some(CaptureState::Pending) || status.uptime_secs > 0 {
                let pid = matching_pid(&status, strategy_id)?;
                return Ok((backend, pid));
            }
            (backend, Some(status))
        } else {
            backend.start_probe(strategy_id.to_string()).await?;
            (backend, None)
        }
    };
    for _ in 0..12 {
        let status = match reused.take() {
            Some(status) => status,
            None => live_probe_status(&backend).await?,
        };
        if status.state == SupervisorState::Running {
            let observed = matching_pid(&status, strategy_id)?;
            let pid = wait_for_capture(status, strategy_id, || live_probe_status(&backend)).await
                .map_err(|e| ProbeFailure::observed(e, observed))?;
            let revision = state.start_gate.read().await;
            ensure_not_exiting(state)?;
            if *revision != expected.engine_revision {
                return Err("ENGINE_CHANGED".to_string().into());
            }
            return Ok((backend, pid));
        }
        if status.state == SupervisorState::Stopped { return Err("PROBE_ENGINE_EXITED".to_string().into()); }
        if status.state != SupervisorState::Starting { break; }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    Err("Движок не перешёл в состояние Running".to_string().into())
}

async fn wait_for_capture<F, Fut>(
    mut status: SupervisorStatus,
    id: &str,
    mut read_status: F,
) -> Result<u32, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<SupervisorStatus, String>>,
{
    let pid = matching_pid(&status, id)?;
    let start = tokio::time::Instant::now();
    // Absolute offsets cap the wait even on a busy pipe. Most launches need
    // one or two reads. Legacy services retain the original single wait.
    for ms in [50, 100, 150, 250, 500, 1000] {
        if status.capture_state == Some(CaptureState::Ready) { break; }
        if status.capture_state.is_none() && ms < 1000 { continue; }
        tokio::time::sleep_until(start + Duration::from_millis(ms)).await;
        status = read_status().await?;
        if matching_pid(&status, id)? != pid {
            return Err("Движок перезапустился во время проверки".into());
        }
    }
    Ok(pid)
}

fn confirmation_pid(expected: &EngineSnapshot, strategy_id: &str) -> Result<u32, String> {
    if expected.state == SupervisorState::Running && !expected.active_custom_args
        && expected.active_strategy.as_deref() == Some(strategy_id)
    {
        if let Some(pid) = expected.pid.filter(|pid| *pid > 0) {
            return Ok(pid);
        }
    }
    Err("ENGINE_CHANGED".into())
}

async fn live_probe_status(backend: &crate::svc_client::SupervisorBackend) -> Result<SupervisorStatus, String> {
    use crate::svc_client::SupervisorBackend;
    // A cached status is useful for the UI but cannot validate a probe.
    match backend {
        SupervisorBackend::Local(s) => Ok(s.get_status()),
        SupervisorBackend::Remote(c) => c.get_status().await.map_err(|e| format!("SVC_UNREACHABLE: {e}")),
    }
}

fn matching_pid(status: &SupervisorStatus, id: &str) -> Result<u32, String> {
    if status.state == SupervisorState::Stopped || status.capture_state == Some(CaptureState::Exited) {
        return Err("PROBE_ENGINE_EXITED".into());
    }
    if status.capture_state == Some(CaptureState::Unknown) {
        return Err("Не удалось проверить состояние процесса движка".into());
    }
    if status.state == SupervisorState::Running && !status.active_custom_args
        && status.active_strategy.as_deref() == Some(id) {
        if let Some(pid) = status.pid.filter(|pid| *pid > 0) { return Ok(pid); }
    }
    Err("Движок остановлен или выбрана другая стратегия".into())
}

/// The engine counts as measured only if it was up when probing started
/// AND still up when probing ended: a recovery revival between the two
/// (or a death mid-probe) leaves a mixed result, which must carry an
/// error instead of posing as a clean measurement.
async fn probe_engine_state(
    backend: &crate::svc_client::SupervisorBackend,
    id: &str,
    pid: u32,
) -> Result<(), String> {
    if matching_pid(&live_probe_status(backend).await?, id)? != pid {
        return Err("Движок перезапустился во время проверки".into());
    }
    Ok(())
}

fn score_of(status: crate::engine::probes::ProbeStatus) -> u32 {
    match status {
        crate::engine::probes::ProbeStatus::Operational => 2,
        crate::engine::probes::ProbeStatus::Degraded => 1,
        _ => 0,
    }
}

fn probe_error_result(
    strategy_id: &str,
    strategy_name: &str,
    error: &str,
) -> crate::engine::probes::StrategyProbeResult {
    use crate::engine::probes::ProbeStatus;
    crate::engine::probes::StrategyProbeResult {
        strategy_id: strategy_id.to_string(),
        engine_pid: None,
        strategy_name: strategy_name.to_string(),
        youtube_status: ProbeStatus::Blocked,
        youtube_ms: None,
        youtube_evidence: crate::engine::probes::ProbeEvidence::unavailable("youtube_web_body"),
        youtube_video: None,
        discord_status: ProbeStatus::Blocked,
        discord_ms: None,
        discord_evidence: crate::engine::probes::ProbeEvidence::unavailable("discord_gateway"),
        discord_cdn_status: ProbeStatus::Blocked,
        discord_cdn_ms: None,
        discord_cdn_evidence: crate::engine::probes::ProbeEvidence::unavailable("discord_cdn_image"),
        score: 0,
        average_ping_ms: None,
        engine_running: false,
        error: Some(error.to_string()),
    }
}

fn screen_error_result(
    strategy_id: &str,
    strategy_name: &str,
    error: &str,
) -> crate::engine::probes::StrategyScreenResult {
    use crate::engine::probes::ProbeStatus;
    crate::engine::probes::StrategyScreenResult {
        strategy_id: strategy_id.to_string(),
        engine_pid: None,
        strategy_name: strategy_name.to_string(),
        youtube_status: ProbeStatus::Blocked,
        youtube_ms: None,
        youtube_evidence: crate::engine::probes::ProbeEvidence::unavailable("youtube_web"),
        discord_status: ProbeStatus::Blocked,
        discord_ms: None,
        discord_evidence: crate::engine::probes::ProbeEvidence::unavailable("discord_gateway"),
        discord_cdn_status: ProbeStatus::Blocked,
        discord_cdn_ms: None,
        discord_cdn_evidence: crate::engine::probes::ProbeEvidence::unavailable("discord_cdn_image"),
        engine_running: false,
        error: Some(error.to_string()),
    }
}

/// Retrieves current application settings (Split-Tunneling, Game Filter, DNS).
#[tauri::command]
pub async fn get_app_settings() -> Result<crate::platform::settings::AppSettings, String> {
    Ok(crate::platform::settings::load_settings())
}

/// Saves application settings.
#[tauri::command]
pub async fn save_app_settings(
    settings: crate::platform::settings::AppSettings,
) -> Result<(), String> {
    // Serialized vs. concurrent backend mutations (L-4).
    crate::platform::settings::update_settings(|s| *s = settings)
}

/// WebView2 arguments are fixed for the life of the browser process. Never
/// restart the supervisor or touch the running service to apply this setting.
#[tauri::command]
pub async fn set_software_rendering(enable: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        crate::platform::settings::update_settings(|s| s.software_rendering = enable)?;
        Ok(enable)
    }
    #[cfg(not(windows))]
    {
        let _ = enable;
        Err("WEBVIEW2_UNAVAILABLE".into())
    }
}

/// Toggles Windows toast notifications for engine events.
#[tauri::command]
pub async fn set_notifications_enabled(enable: bool) -> Result<bool, String> {
    crate::platform::settings::update_settings(|s| s.notifications_enabled = enable)
        .map_err(|e| e.to_string())?;
    Ok(enable)
}

/// Toggles the watchdog: background re-checks of the current strategy with
/// automatic escalation on confirmed degradation.
#[tauri::command]
pub async fn set_watchdog_enabled(enable: bool) -> Result<bool, String> {
    crate::platform::settings::update_settings(|s| s.watchdog_enabled = enable)
        .map_err(|e| e.to_string())?;
    Ok(enable)
}

/// Toggles the auto-hostlist: the engine learns newly blocked
/// domains into list-auto.txt by itself. The setting is consumed
/// at engine start (it shapes the argument list), so the frontend
/// restarts a running engine after flipping it.
#[tauri::command]
pub async fn set_auto_hostlist_enabled(enable: bool) -> Result<bool, String> {
    crate::platform::settings::update_settings(|s| s.auto_hostlist_enabled = enable)
        .map_err(|e| e.to_string())?;
    Ok(enable)
}

/// Toggles engine debug logging (`--debug=1` vs `--debug=0`). The setting
/// is consumed at engine start (it shapes the argument list), so the
/// frontend restarts a running engine after flipping it. Diagnostics only.
#[tauri::command]
pub async fn set_engine_debug(enable: bool) -> Result<bool, String> {
    crate::platform::settings::update_settings(|s| s.engine_debug = enable)
        .map_err(|e| e.to_string())?;
    Ok(enable)
}

/// Toggles the hidden driver (Monkey): the engine runs from
/// bin/monkey/ with the renamed WinDivert pair (service "Monkey",
/// Monkey64.sys) so game anti-cheats that flag "WinDivert" by name
/// stop complaining. The setting is consumed at engine start (it
/// shapes binary resolution), so the frontend restarts a running
/// engine after flipping it.
#[tauri::command]
pub async fn set_monkey_driver_enabled(enable: bool) -> Result<bool, String> {
    crate::platform::settings::update_settings(|s| s.monkey_driver = enable)
        .map_err(|e| e.to_string())?;
    Ok(enable)
}

/// Toggles QUIC→TCP mode: the engine drops UDP/443 (QUIC) so browsers
/// fall back to TCP/TLS immediately instead of hanging on
/// provider-mangled QUIC. The setting is consumed at engine start (it
/// shapes the argument list), so the frontend restarts a running
/// engine after flipping it. winws2-only: Flowseal (winws.exe) has no
/// Lua desyncs and ignores the setting.
#[tauri::command]
pub async fn set_quic_to_tcp_enabled(enable: bool) -> Result<bool, String> {
    crate::platform::settings::update_settings(|s| s.quic_to_tcp = enable)
        .map_err(|e| e.to_string())?;
    Ok(enable)
}

/// Sets the watchdog check interval in minutes. The caller validates the
/// range; the backend clamps to 5..=120 so a bad value cannot spin the
/// probe loop or stall escalation for hours.
#[tauri::command]
pub async fn set_watchdog_interval(minutes: u64) -> Result<u64, String> {
    let clamped = minutes.clamp(5, 120);
    crate::platform::settings::update_settings(|s| s.watchdog_interval_minutes = clamped)
        .map_err(|e| e.to_string())?;
    Ok(clamped)
}

/// Sets the UI accent color override ("#RRGGBB"). None restores the
/// built-in violet accent. Only the accent family is affected; the dark
/// glass base theme is untouched.
#[tauri::command]
pub async fn set_accent_color(color: Option<String>) -> Result<Option<String>, String> {
    // Accept only a well-formed hex color (or None for the default), so a
    // malformed IPC value cannot poison the settings file.
    let checked = match color {
        Some(ref c) => {
            let hex = c.strip_prefix('#').unwrap_or(c);
            let ok = hex.len() == 6 && hex.chars().all(|ch| ch.is_ascii_hexdigit());
            if !ok {
                return Err("accent color must be a #RRGGBB hex string".to_string());
            }
            Some(format!("#{}", hex.to_uppercase()))
        }
        None => None,
    };
    crate::platform::settings::update_settings(|s| s.accent_color = checked.clone())
        .map_err(|e| e.to_string())?;
    Ok(checked)
}

/// Returns the Telegram bridge status snapshot (local or via svc pipe).
#[tauri::command]
pub async fn get_tgproxy_status(state: State<'_, AppState>, app: tauri::AppHandle) -> Result<TgProxyStatus, String> {
    let tgproxy = state.tgproxy.read().clone();
    if let crate::svc_client::TgproxyBackend::Remote(client) = &tgproxy {
        client.reconnect_for_read(&app).await;
    }
    tgproxy.get_status().await
}

/// Starts the Telegram MTProto→WebSocket bridge (local or via svc pipe).
#[tauri::command]
pub async fn start_tgproxy(state: State<'_, AppState>, app: tauri::AppHandle) -> Result<(), String> {
    let _start_guard = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    // Same svc-migration policy as the Start button: prefer the svc when
    // its binary is available so the bridge outlives the GUI.
    ensure_tgproxy_backend(&state, &app).await;
    let tgproxy = state.tgproxy.read().clone();
    tgproxy.start().await
}

/// Stops the Telegram bridge.
#[tauri::command]
pub async fn stop_tgproxy(state: State<'_, AppState>) -> Result<(), String> {
    let _guard = state.start_gate.read().await;
    ensure_not_exiting(&state)?;
    let tgproxy = state.tgproxy.read().clone();
    tgproxy.stop().await
}

/// Updates the Telegram proxy listen port and MTProto secret.
/// Refused while the bridge is running (it reads config only at startup).
#[tauri::command]
pub async fn set_tgproxy_config(
    state: State<'_, AppState>,
    port: u16,
    secret: String,
) -> Result<(), String> {
    let tgproxy = state.tgproxy.read().clone();
    tgproxy.set_config(port, secret).await
}

/// Generates a fresh CSPRNG secret for the Telegram proxy.
/// Refused while the bridge is running.
#[tauri::command]
pub async fn regenerate_tgproxy_secret(state: State<'_, AppState>) -> Result<String, String> {
    let tgproxy = state.tgproxy.read().clone();
    tgproxy.regenerate_secret().await
}

/// Sets the Telegram bridge connection mode: "auto", "cfproxy" or "direct".
/// Refused while the bridge is running (it reads the mode only at startup).
#[tauri::command]
pub async fn set_tgproxy_mode(state: State<'_, AppState>, mode: String) -> Result<(), String> {
    let tgproxy = state.tgproxy.read().clone();
    tgproxy.set_mode(mode).await
}

#[tauri::command]
pub async fn set_tgproxy_routes(
    state: State<'_, AppState>,
    routes: crate::engine::tgproxy::TelegramRoutes,
) -> Result<(), String> {
    let tgproxy = state.tgproxy.read().clone();
    tgproxy.set_routes(routes).await
}

/// Honest end-to-end test of the Telegram bridge: handshake through the
/// listener to the Telegram DC. Returns the DC round-trip time in
/// milliseconds. Fails with the broken step named when the chain is down.
#[tauri::command]
pub async fn test_tgproxy_connection(state: State<'_, AppState>) -> Result<u64, String> {
    let tgproxy = state.tgproxy.read().clone();
    Ok(tgproxy.test_connection().await.map(|d| d.as_millis() as u64)?)
}

/// Toggles LAN access for the Telegram bridge (bind 0.0.0.0 so phones on
/// the local network can use it). Refused while the bridge is running.
#[tauri::command]
pub async fn set_tgproxy_lan(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    let tgproxy = state.tgproxy.read().clone();
    tgproxy.set_lan(enabled).await
}

/// Migrates the Telegram-bridge backend to follow the supervisor backend:
/// when the engine runs inside the svc, the bridge must run there too
/// (a GUI crash must not kill either). Idempotent.
async fn ensure_tgproxy_backend(state: &State<'_, AppState>, app: &tauri::AppHandle) {
    use crate::svc_client::{backend_needs_attach, ensure_svc_attached, TgproxyBackend};
    // Gate on migration actually being possible: with a Local engine and no
    // svc to move to, the bridge must be left exactly as it is (this runs on
    // every bridge start press; flapping a healthy local bridge would drop
    // live Telegram connections for nothing).
    let backend = state.backend.read().clone();
    let needs_attach = backend_needs_attach(&backend).await;
    if !backend.is_remote() && !needs_attach {
        return;
    }
    // If the bridge runs in-process, stop it before any attach attempt: the
    // svc autostarts its own bridge from the persisted flag on spawn and
    // must find the listen port free. Restarted below if no migration
    // happens after all.
    let tgproxy = state.tgproxy.read().clone();
    let bridge_was_running = tgproxy.stop_local_for_migration().await;
    // First, apply the standard svc-migration policy to the engine itself:
    // a local backend with a svc binary on disk moves into the svc.
    if needs_attach {
        if let Ok(client) = ensure_svc_attached(std::time::Duration::from_secs(10)).await {
            *state.backend.write() = crate::svc_client::SupervisorBackend::Remote(client);
        }
    }
    // Then the bridge follows the engine. The parking_lot guard must drop
    // before any .await (it is not Send), so extract the client first.
    let remote_client = match &*state.backend.read() {
        crate::svc_client::SupervisorBackend::Remote(c) => Some(c.clone()),
        crate::svc_client::SupervisorBackend::Local(_) => None,
    };
    let client = match remote_client {
        Some(c) => c,
        None => {
            if bridge_was_running {
                tgproxy.restart_local().await;
            }
            return;
        }
    };
    // Reattachment can replace a dead remote client with a new remote one.
    if !matches!(&tgproxy, TgproxyBackend::Remote(old) if Arc::ptr_eq(old, &client)) {
        *state.tgproxy.write() = TgproxyBackend::Remote(client);
        // The bridge can be the first feature to attach to the service.
        crate::svc_client::SvcClient::ensure_event_forwarder(app);
        // A local copy may have been (re)started while the attach ran.
        tgproxy.stop_local_for_migration().await;
    }
}

/// Lists all registered camouflage transports with live availability for the UI.
///
/// The registry is the single source of truth: the frontend never hardcodes
/// transport ids, names or readiness — it renders exactly this snapshot.
#[tauri::command]
pub async fn list_transports() -> Result<Vec<crate::engine::transport::TransportView>, String> {
    // System WARP has its own client controls, not the placeholder transport.
    Ok(crate::engine::transport::global_registry().list().into_iter().filter(|v| v.id != "warp").collect())
}

/// Returns the currently selected transport id, if any (`None` = direct launch).
#[tauri::command]
pub async fn get_active_transport() -> Result<Option<String>, String> {
    Ok(crate::platform::settings::settings_snapshot().active_transport_id.clone())
}

/// Selects the active camouflage transport.
///
/// Fail-closed and explicit: unknown ids and unavailable transports
/// (e.g. experimental ones without server-side infrastructure) are refused
/// with a reason — the selection is never stored silently.
#[tauri::command]
pub async fn set_active_transport(transport_id: String) -> Result<(), String> {
    let registry = crate::engine::transport::global_registry();
    let transport = registry.get(&transport_id).ok_or_else(|| {
        format!(
            "Неизвестный транспорт «{}». Доступные: {}",
            transport_id,
            registry.ids().join(", ")
        )
    })?;

    if let crate::engine::transport::TransportAvailability::Unavailable { reason } =
        transport.is_available()
    {
        return Err(format!(
            "Транспорт «{}» недоступен: {}",
            transport.name(),
            reason
        ));
    }

    crate::platform::settings::update_settings(|settings| {
        settings.active_transport_id = (transport_id != "direct").then(|| transport_id.clone());
        settings.transport_configs.entry(transport_id.clone())
            .or_insert_with(|| crate::engine::transport::TransportConfig::for_transport(&transport_id));
    })
}

/// Saves a transport's config options (as a JSON string) after validating
/// them against the transport's own schema — without starting the engine.
///
/// The existing `enabled` flag of the stored config is preserved; a missing
/// config entry is created with `enabled: true`.
///
/// Known limitation (honest scope): there is no UI editor for transport
/// options yet — `TransportsSection` only selects transports, and
/// `validate_transport_config` exists for a future field-level editor. Until
/// then this command is the only way to persist options (e.g. for
/// researchers); see docs/TRANSPORTS.md.
#[tauri::command]
pub async fn set_transport_config(
    transport_id: String,
    config_json: String,
) -> Result<(), String> {
    use crate::engine::transport::TransportError;

    let registry = crate::engine::transport::global_registry();
    let transport = registry
        .get(&transport_id)
        .ok_or_else(|| {
            TransportError::UnknownTransport {
                id: transport_id.clone(),
                known: registry.ids().join(", "),
            }
            .to_string()
        })?;

    let options: serde_json::Value = serde_json::from_str(&config_json).map_err(|e| {
        TransportError::InvalidConfig {
            id: transport_id.clone(),
            message: format!("Некорректный JSON: {}", e),
        }
        .to_string()
    })?;

    let mut config = crate::engine::transport::TransportConfig {
        transport_id: transport_id.clone(),
        enabled: true,
        options,
    };
    transport.validate_config(&config).map_err(|e| e.to_string())?;
    crate::platform::settings::update_settings(|settings| {
        if let Some(stored) = settings.transport_configs.get(&transport_id) {
            config.enabled = stored.enabled;
        }
        settings.transport_configs.insert(transport_id, config);
    })
}

/// Validates a transport config JSON without starting the engine, so the UI
/// can surface field-level errors early.
#[tauri::command]
pub async fn validate_transport_config(
    transport_id: String,
    config_json: String,
) -> Result<(), String> {
    crate::engine::transport::validate_transport_config_json(&transport_id, &config_json)
        .map_err(|e| e.to_string())}

// Keep this list explicit. AppSettings also contains decrypted credentials,
// arbitrary transport JSON, personal file paths and custom network addresses.
fn diagnostic_settings(s: &crate::platform::settings::AppSettings) -> serde_json::Value {
    let dns_provider = match s.dns_provider.as_str() {
        id @ ("system" | "cloudflare" | "comss" | "google" | "quad9") => id,
        id if id.starts_with("custom:") => "custom",
        _ => "unknown",
    };
    let transport = s.active_transport_id.as_deref().map(|id| {
        crate::engine::global_registry().get(id).map_or("unknown", |t| t.id())
    });
    serde_json::json!({
        "split_tunnel_mode": s.split_tunnel_mode,
        "app_split_mode": s.app_split_mode,
        "app_split_count": s.app_split_list.len(),
        "dns_scope": s.dns_scope,
        "dns_provider": dns_provider,
        "dns_split_custom_count": s.dns_split_custom_domains.len(),
        "auto_start_bypass": s.auto_start_bypass,
        "notifications_enabled": s.notifications_enabled,
        "auto_update_enabled": s.auto_update_enabled,
        "tgproxy_enabled": s.tgproxy_enabled,
        "tgproxy_mode": crate::engine::tgproxy::normalize_mode(&s.tgproxy_mode),
        "tgproxy_lan": s.tgproxy_lan,
        "tgproxy_media": s.tgproxy_routes.media,
        "tgproxy_worker_count": s.tgproxy_routes.workers.len(),
        "active_transport_id": transport,
        "smart_hosts_enabled": s.smart_hosts_enabled,
        "smart_hosts_entry_count": s.smart_hosts_entry_count,
        "smart_hosts_last_update": s.smart_hosts_last_update,
        "smart_hosts_partial_or_failed": s.smart_hosts_last_error.is_some(),
        "youtube_throttle_enabled": s.youtube_throttle_enabled,
        "youtube_asset_healing_enabled": s.youtube_asset_healing_enabled,
        "watchdog_enabled": s.watchdog_enabled,
        "watchdog_interval_minutes": s.watchdog_interval_minutes,
        "auto_hostlist_enabled": s.auto_hostlist_enabled,
        "engine_debug": s.engine_debug,
        "monkey_driver": s.monkey_driver,
        "quic_to_tcp": s.quic_to_tcp,
    })
}

fn diagnostic_log_message(message: &str) -> String {
    // A cut-off key may no longer be recognizable as 32 hex digits.
    if message.ends_with(crate::engine::logger::TRUNCATED) {
        return "[redacted]".into();
    }
    // Include neither the expanded launch line nor old Telegram links or
    // raw key material that can remain in logs across a key rotation.
    let lower = message.to_ascii_lowercase();
    if lower.contains("bypass parameters:") || lower.contains("tg://") || lower.contains("secret=")
        || lower.contains("token=") || lower.contains("api_key=") || lower.contains("api-key=")
        || lower.contains("password=") || lower.contains("authorization:") || lower.contains("bearer ")
        || lower.split(|c: char| !c.is_ascii_hexdigit()).any(|s| s.len() >= 32)
    {
        return "[redacted]".into();
    }
    redact_local_paths(&message.replace(['\r', '\n'], " "))
}

fn redact_local_paths(message: &str) -> String {
    // Unquoted paths may include spaces, punctuation and non-ASCII names.
    // Preserve the diagnostic prefix only. A URL scheme isn't a drive letter.
    for (index, ch) in message.char_indices() {
        let rest = &message[index..];
        let drive = ch.is_ascii_alphabetic()
            && (rest[1..].starts_with(":\\") || rest[1..].starts_with(":/"))
            && !rest[1..].starts_with("://");
        if drive || rest.starts_with(r"\\") || rest.starts_with("/home/") || rest.starts_with("/Users/") {
            return format!("{}[path]", &message[..index]);
        }
    }
    message.to_owned()
}

/// Exports a diagnostic bundle for bug reports: app/system info, settings,
/// active strategy, recent engine logs and the latest probe report.
/// Writes a single UTF-8 text file to `path` and returns the path on success.
#[tauri::command]
pub async fn export_diagnostics_bundle(
    state: State<'_, AppState>,
    path: String,
) -> Result<String, String> {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "================================================");
    let _ = writeln!(out, "zapret2-gui diagnostic bundle");
    let _ = writeln!(out, "================================================");
    let _ = writeln!(out, "app_version: {}", env!("CARGO_PKG_VERSION"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(out, "generated_unix: {}", now);
    let _ = writeln!(
        out,
        "os: {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(
        out,
        "elevated: {}",
        crate::platform::privileges::is_elevated().unwrap_or(false)
    );
    let _ = writeln!(out);

    // 1. One shared settings snapshot for the entire report.
    let _ = writeln!(out, "----- settings -----");
    let settings = crate::platform::settings::settings_snapshot();
    match serde_json::to_string_pretty(&diagnostic_settings(&settings)) {
        Ok(json) => {
            let _ = writeln!(out, "{}", json);
        }
        Err(e) => {
            let _ = writeln!(out, "<failed to serialize settings: {}>", e);
        }
    }
    let _ = writeln!(out);

    // 2. A saved preference may differ from the running process during tuning.
    let _ = writeln!(out, "----- supervisor -----");
    let backend = state.backend.read().clone();
    let _ = writeln!(out, "last_strategy_id: {}", settings.last_strategy_id.as_deref().unwrap_or("<none>"));
    match live_probe_status(&backend).await {
        Ok(status) => {
            let _ = writeln!(out, "state: {:?}", status.state);
            let _ = writeln!(out, "pid: {:?}", status.pid);
            let active = if status.active_custom_args { "<custom arguments>" }
                else { status.active_strategy.as_deref().unwrap_or("<none>") };
            let _ = writeln!(out, "active_strategy: {active}");
            let _ = writeln!(out, "last_engine_error: {:?}", status.last_engine_error);
            let _ = writeln!(out, "app_split_enforced: {}", status.app_split_enforced);
            let _ = writeln!(out, "split_tunnel_applied_mode: {:?}", status.split_tunnel_applied_mode);
        }
        Err(_) => { let _ = writeln!(out, "<live status unavailable>"); }
    }
    let _ = writeln!(out);

    // 3. Latest probe report (cached; does not trigger a new probe run).
    let _ = writeln!(out, "----- probes (cached) -----");
    match serde_json::to_string_pretty(&state.diagnostics.get_report()) {
        Ok(json) => {
            let _ = writeln!(out, "{}", json);
        }
        Err(e) => {
            let _ = writeln!(out, "<failed to serialize probe report: {}>", e);
        }
    }
    let _ = writeln!(out);

    // 4. Request only the tail, including over the service pipe.
    let _ = writeln!(out, "----- engine logs (last 200) -----");
    match backend.recent_logs(200).await {
        Err(_) => { let _ = writeln!(out, "<log service unavailable>"); }
        Ok(logs) if logs.is_empty() => { let _ = writeln!(out, "<no logs buffered>"); }
        Ok(logs) => for entry in logs {
            let single_line = diagnostic_log_message(&entry.message);
            let _ = writeln!(out, "[{}] [{}] {}", entry.timestamp, entry.level, single_line);
        },
    }

    std::fs::write(&path, out).map_err(|e| format!("Failed to write bundle: {}", e))?;
    Ok(path)
}

/// Changes the active Split-Tunneling mode.
#[tauri::command]
pub async fn set_split_tunnel_mode(
    mode: crate::platform::settings::SplitTunnelMode,
) -> Result<crate::platform::settings::AppSettings, String> {
    crate::platform::settings::update_settings(|s| {
        s.split_tunnel_mode = mode;
        s.clone()
    })
}

/// Executes the 1-click Auto-Doctor to repair driver, DNS, ARP, and network stack.
#[tauri::command]
pub async fn run_auto_doctor(
    state: State<'_, AppState>,
) -> Result<crate::platform::doctor::DoctorReport, String> {
    let _guard = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    let backend = state.backend.read().clone();
    let status = live_probe_status(&backend).await?;
    // Never let the doctor tear the WinDivert driver down from under a running engine.
    let engine_running = status.pid.is_some() || !matches!(status.state, SupervisorState::Stopped | SupervisorState::Error);
    Ok(crate::platform::doctor::run_auto_doctor(status.pid, engine_running).await)
}

/// Retrieves DNS status and available providers.
#[tauri::command]
pub async fn get_dns_status() -> Result<crate::platform::dns::DnsStatus, String> {
    dns_operation(crate::platform::dns::get_dns_status).await
}

async fn dns_operation<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static)
    -> Result<T, String> {
    static DNS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = DNS_LOCK.lock().await;
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// Configures system DNS on the active network adapter or selective Split-DNS via NRPT.
#[tauri::command]
pub async fn set_system_dns(
    provider_id: String,
    scope: Option<String>,
) -> Result<crate::platform::dns::DnsStatus, String> {
    dns_operation(move || crate::platform::dns::set_system_dns(&provider_id, scope.as_deref())).await
}

/// Adds a user-defined DNS resolver (name + IPv4 addresses).
#[tauri::command]
pub async fn add_custom_dns(
    name: String,
    primary: String,
    secondary: String,
) -> Result<crate::platform::dns::DnsStatus, String> {
    dns_operation(move || crate::platform::dns::add_custom_dns(&name, &primary, &secondary)).await
}

/// Removes a user-defined DNS resolver by its id.
#[tauri::command]
pub async fn remove_custom_dns(id: String) -> Result<crate::platform::dns::DnsStatus, String> {
    dns_operation(move || crate::platform::dns::remove_custom_dns(&id)).await
}

/// Lists running applications for per-app split tunneling selection.
#[tauri::command]
pub async fn list_running_apps() -> Result<Vec<crate::platform::app_split::AppInfo>, String> {
    // Process enumeration does OpenProcess per PID; don't block the async runtime.
    tauri::async_runtime::spawn_blocking(|| crate::platform::app_split::list_running_apps())
        .await
        .map_err(|e| e.to_string())
}

/// Gets the current per-app split tunneling configuration.
#[tauri::command]
pub async fn get_app_split_config() -> Result<AppSplitConfig, String> {
    let s = crate::platform::settings::load_settings();
    Ok(AppSplitConfig {
        mode: format!("{:?}", s.app_split_mode).to_lowercase(),
        apps: s.app_split_list,
    })
}

/// Sets the per-app split tunneling mode and application list atomically.
#[tauri::command]
pub async fn set_app_split_config(
    mode: String,
    apps: Vec<String>,
) -> Result<AppSplitConfig, String> {
    let parsed = match mode.to_lowercase().as_str() {
        "disabled" => crate::platform::settings::AppSplitMode::Disabled,
        "allowlist" => crate::platform::settings::AppSplitMode::Allowlist,
        "blocklist" => crate::platform::settings::AppSplitMode::Blocklist,
        _ => return Err(format!("Unknown app split mode: {}", mode)),
    };
    // Deduplicate: direct IPC callers may send duplicates.
    let mut seen = std::collections::HashSet::new();
    let normalized: Vec<String> = apps
        .into_iter()
        .map(|p| crate::platform::app_split::normalize_app_path(&p))
        .filter(|p| !p.is_empty() && seen.insert(p.clone()))
        .take(100)
        .collect();
    crate::platform::settings::update_settings(|s| {
        s.app_split_mode = parsed;
        s.app_split_list = normalized;
    })
    .map_err(|e| e.to_string())?;
    get_app_split_config().await
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AppSplitConfig {
    pub mode: String,
    pub apps: Vec<String>,
}

/// Gets the Split-DNS domain lists (built-in + custom).
#[tauri::command]
pub async fn get_split_dns_domains() -> Result<SplitDnsDomains, String> {
    Ok(SplitDnsDomains {
        builtin: crate::platform::dns::SPLIT_DNS_NAMESPACES
            .iter()
            .map(|s| s.to_string())
            .collect(),
        custom: crate::platform::settings::settings_snapshot().dns_split_custom_domains.clone(),
    })
}

/// Adds a custom domain to the Split-DNS list.
#[tauri::command]
pub async fn add_split_dns_domain(domain: String) -> Result<SplitDnsDomains, String> {
    dns_operation(move || crate::platform::dns::add_split_dns_domain(&domain)).await?;
    get_split_dns_domains().await
}

/// Removes a custom domain from the Split-DNS list.
#[tauri::command]
pub async fn remove_split_dns_domain(domain: String) -> Result<SplitDnsDomains, String> {
    dns_operation(move || crate::platform::dns::remove_split_dns_domain(&domain)).await?;
    get_split_dns_domains().await
}

// ---------------------------------------------------------------------------
// Smart hosts
// ---------------------------------------------------------------------------

/// Returns the smart-hosts status snapshot.
#[tauri::command]
pub async fn get_smart_hosts_status() -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    Ok(crate::platform::smart_hosts::status())
}

/// Enables smart hosts (downloads and applies fresh lists immediately).
#[tauri::command]
pub async fn enable_smart_hosts() -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    crate::platform::smart_hosts::enable_smart_hosts().await
}

/// Disables smart hosts (removes our section from the hosts file).
#[tauri::command]
pub async fn disable_smart_hosts() -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    crate::platform::smart_hosts::disable_smart_hosts()
}

/// Re-downloads and re-applies smart hosts now.
#[tauri::command]
pub async fn refresh_smart_hosts() -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    crate::platform::smart_hosts::refresh_smart_hosts().await
}

/// Sets which sources are merged (ids from smart_hosts::HOST_SOURCES).
#[tauri::command]
pub async fn set_smart_hosts_sources(
    sources: Vec<String>,
) -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    let known: std::collections::HashSet<&str> = crate::platform::smart_hosts::HOST_SOURCES
        .iter()
        .map(|s| s.id)
        .collect();
    let filtered: Vec<String> = sources
        .into_iter()
        .filter(|id| known.contains(id.as_str()))
        .collect();
    if filtered.is_empty() {
        return Err("Выберите хотя бы один источник".to_string());
    }
    crate::platform::settings::update_settings(|s| {
        s.smart_hosts_sources = filtered;
    })?;
    // Re-apply with the new source set if currently enabled.
    if crate::platform::settings::settings_snapshot().smart_hosts_enabled {
        crate::platform::smart_hosts::refresh_smart_hosts().await
    } else {
        Ok(crate::platform::smart_hosts::status())
    }
}

/// Toggles inclusion of `0.0.0.0` adblock entries.
#[tauri::command]
pub async fn set_smart_hosts_adblock(
    include: bool,
) -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    crate::platform::settings::update_settings(|s| {
        s.smart_hosts_include_adblock = include;
    })?;
    if crate::platform::settings::settings_snapshot().smart_hosts_enabled {
        crate::platform::smart_hosts::refresh_smart_hosts().await
    } else {
        Ok(crate::platform::smart_hosts::status())
    }
}

/// Best-effort daily refresh hook for the frontend scheduler.
#[tauri::command]
pub async fn maybe_refresh_smart_hosts() {
    crate::platform::smart_hosts::maybe_refresh_smart_hosts().await
}

/// Toggles the YouTube-throttle lane inside smart hosts (deliberate
/// 127.0.0.2 blocks of throttled googlevideo nodes).
#[tauri::command]
pub async fn set_youtube_throttle_enabled(
    enabled: bool,
) -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    crate::platform::settings::update_settings(|s| {
        s.youtube_throttle_enabled = enabled;
    })?;
    if crate::platform::settings::settings_snapshot().smart_hosts_enabled {
        crate::platform::smart_hosts::refresh_smart_hosts().await
    } else {
        Ok(crate::platform::smart_hosts::status())
    }
}

/// Runs the YouTube throttling check: measures real videoplayback
/// throughput per googlevideo node from this machine, records the
/// verdicts and (lane + smart hosts on) applies the updated lane only
/// when the engine and network still match the initial measurement.
#[tauri::command]
pub async fn run_youtube_throttle_check(
    state: State<'_, AppState>,
) -> Result<crate::engine::youtube_probe::YoutubeCheckResult, String> {
    let _probe = state.strategy_probe_lock.try_lock().map_err(|_| "VIDEO_BUSY")?;
    let context = VideoContext::capture(&state).await?;
    let mut result = crate::engine::youtube_probe::measure_nodes().await?;
    context.verify(&state).await?;
    result.read_only = !context.route.can_record();
    crate::engine::youtube_probe::apply_measurements(&mut result).await;
    Ok(result)
}

// The standalone checks have no comparison session to invalidate their
// results. Never hold the start gate while waiting for HTTP or a hosts refresh.
struct VideoContext {
    route: crate::network::VideoRoute,
    engine: EngineSnapshot,
}

/// Read-only Roblox check, sharing the manual-probe gates but never starting,
/// stopping or saving anything. A changed engine/network invalidates the sample.
#[tauri::command]
pub async fn check_roblox(state: State<'_, AppState>) -> Result<crate::engine::roblox::RobloxReport, String> {
    let _classifier = state.classifier_lock.try_lock().map_err(|_| "PROBE_BUSY")?;
    let _probe = state.strategy_probe_lock.try_lock().map_err(|_| "PROBE_BUSY")?;
    let context = VideoContext::capture(&state).await.map_err(|_| "ROBLOX_CONTEXT_CHANGED")?;
    let report = crate::engine::roblox::check().await?;
    context.verify(&state).await.map_err(|_| "ROBLOX_CONTEXT_CHANGED")?;
    Ok(report)
}

impl VideoContext {
    async fn capture(state: &AppState) -> Result<Self, String> {
        let route = crate::network::video_route().await?;
        let revision = state.start_gate.read().await;
        ensure_not_exiting(state)?;
        let backend = state.backend.read().clone();
        let status = live_probe_status(&backend).await?;
        if matches!(status.state, SupervisorState::Starting | SupervisorState::Stopping)
            || matches!(status.capture_state, Some(CaptureState::Exited | CaptureState::Unknown)) {
            return Err("VIDEO_CONTEXT_CHANGED".into());
        }
        Ok(Self { route, engine: EngineSnapshot {
            engine_revision: *revision, state: status.state, pid: status.pid,
            active_strategy: status.active_strategy, active_custom_args: status.active_custom_args,
        } })
    }

    async fn verify(&self, state: &AppState) -> Result<(), String> {
        if self.route != crate::network::video_route().await? {
            return Err("VIDEO_CONTEXT_CHANGED".into());
        }
        let revision = state.start_gate.read().await;
        ensure_not_exiting(state)?;
        let backend = state.backend.read().clone();
        let status = live_probe_status(&backend).await?;
        if !self.engine.matches(*revision, &status)
            || matches!(status.capture_state, Some(CaptureState::Exited | CaptureState::Unknown)) {
            return Err("VIDEO_CONTEXT_CHANGED".into());
        }
        Ok(())
    }
}

/// Toggles the YouTube asset-host repair («починка превьюшек»): pins
/// dead ytimg/ggpht hosts to a measured working Google frontend via
/// hosts. Applied only while smart hosts itself is enabled.
#[tauri::command]
pub async fn set_youtube_asset_healing_enabled(
    enabled: bool,
) -> Result<crate::platform::smart_hosts::SmartHostsStatus, String> {
    crate::platform::settings::update_settings(|s| {
        s.youtube_asset_healing_enabled = enabled;
    })?;
    if crate::platform::settings::settings_snapshot().smart_hosts_enabled {
        crate::platform::smart_hosts::refresh_smart_hosts().await
    } else {
        Ok(crate::platform::smart_hosts::status())
    }
}

/// Runs the asset-host check: probes every known ytimg/ggpht host,
/// heals the dead ones from a measured pool of working frontend
/// addresses, records the pins and (lane + smart hosts on) applies the
/// updated hosts section. With the lane off the check is diagnostic only.
#[tauri::command]
pub async fn run_youtube_asset_check(
) -> Result<crate::engine::youtube_assets::AssetCheckResult, String> {
    Ok(crate::engine::youtube_assets::run_youtube_asset_check().await)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitDnsDomains {
    pub builtin: Vec<String>,
    pub custom: Vec<String>,
}

/// Samples a video CDN response without touching system settings.
#[tauri::command]
pub async fn benchmark_youtube_speed(state: State<'_, AppState>) -> Result<crate::engine::speedtest::SpeedtestResult, String> {
    let _probe = state.strategy_probe_lock.try_lock().map_err(|_| "VIDEO_BUSY")?;
    let context = VideoContext::capture(&state).await?;
    let sample = crate::engine::speedtest::run_youtube_speedtest().await?;
    context.verify(&state).await?;
    Ok(sample)
}

/// Updates domain lists and ipsets from remote repository.
#[tauri::command]
pub async fn sync_remote_lists() -> Result<crate::platform::lists::ListSyncReport, String> {
    let report = crate::platform::lists::update_remote_lists().await?;
    // Auto-hostlist hygiene (design §4): freshly updated static
    // lists graduate learned domains out of list-auto.txt. The
    // engine-start cleanup point is race-free (the engine is not
    // running yet); this sync point is only best-effort — with the
    // engine running, an append landing between the cleanup's read
    // and rename is lost. Design §4 accepts that price: one lost
    // append costs one re-learn of a single domain. Best effort
    // also in that a cleanup failure must not fail the sync the
    // user asked for.
    if let Ok(lists_dir) = crate::platform::lists::get_lists_dir() {
        let bundle_lists = crate::platform::process::resolve_binaries()
            .map(|b| b.bin_dir.join("lists"))
            .unwrap_or_default();
        if let Err(e) =
            crate::engine::supervisor::cleanup_auto_hostlist(&lists_dir, &bundle_lists)
        {
            eprintln!("sync_remote_lists: auto-hostlist cleanup failed: {}", e);
        }
    }
    Ok(report)
}

/// Checks GitHub for a newer release and compares it with the running version.
///
/// A transport failure (blocked GitHub, no network) returns an error — the
/// frontend scheduler swallows those silently and retries on schedule, while
/// the manual "check" button surfaces them.
#[tauri::command]
pub async fn check_for_updates() -> Result<crate::platform::updater::UpdateInfo, String> {
    crate::platform::updater::check_for_updates().await
}

/// Downloads the latest release asset with streaming SHA256 verification.
///
/// Emits `update-download-progress` events for the UI progress bar and returns
/// the staging directory. Refuses to proceed when the asset metadata carries
/// no sha256 digest; deletes the temp file on hash mismatch.
#[tauri::command]
pub async fn download_update(app: tauri::AppHandle, confirmed: crate::platform::updater::UpdateInfo) -> Result<String, String> {
    crate::platform::updater::download_update(app, confirmed)
        .await
        .map(|p| p.to_string_lossy().to_string())
}

/// Atomically installs a previously staged update and restarts the app.
///
/// Fail-closed: refuses while the bypass engine — or any registered sidecar —
/// is running (the frontend stops them first, with the user's explicit consent
/// from the update dialog). Backs the current installation up, swaps in the
/// re-verified new tree, restores user settings, then launches the new version
/// and exits. Rolls back to the backup on any failure.
///
/// Runs on a blocking thread: hashing, extraction and the cross-volume
/// copy fallback are disk-heavy and must not stall the async runtime.
#[tauri::command]
pub async fn install_update(
    state: State<'_, AppState>, expected: EngineSnapshot, resume_strategy: Option<String>,
) -> Result<(), String> {
    // Keep tray starts and delayed restores out until the installer has
    // handed off or failed, including if the caller drops the IPC future.
    let guard = state.start_gate.clone().write_owned().await;
    ensure_not_exiting(&state)?;
    if state.classifier_lock.try_lock().is_err() || state.strategy_probe_lock.try_lock().is_err() {
        return Err("PROBE_BUSY".into());
    }
    let backend = state.backend.read().clone();
    let status = expected.verify(*guard, &backend).await?;
    if status.state != SupervisorState::Stopped || status.pid.is_some() || status.active_custom_args {
        return Err("ENGINE_RUNNING".into());
    }
    let sidecars = state.sidecars.clone();
    tokio::task::spawn_blocking(move || {
        crate::platform::updater::install_update(status.state, &sidecars, resume_strategy, || {
            // Re-read the actual backend after the disk work. Never connect
            // to an arbitrary replacement service just to shut it down.
            tokio::runtime::Handle::current().block_on(async {
                expected.verify(*guard, &backend).await?;
                crate::svc_client::shutdown_idle_for_update(&backend).await
            })
        })
    })
    .await
    .map_err(|e| format!("Install task failed: {e}"))?
}

/// Requests cancellation of an in-flight `download_update`. Cooperative: the
/// download loop checks the flag between chunks and aborts cleanly.
#[tauri::command]
pub async fn cancel_update_download() -> Result<(), String> {
    crate::platform::updater::cancel_download_update();
    Ok(())
}

/// Reports the registered sidecar processes and whether each is active.
/// The frontend update flow consults this before `install_update` so an active
/// sidecar (e.g. tgproxy) is surfaced with a clear message instead of a raw
/// backend refusal.
#[tauri::command]
pub async fn get_sidecar_statuses(
    state: State<'_, AppState>,
) -> Result<Vec<crate::platform::updater::SidecarStatusView>, String> {
    Ok(state
        .sidecars
        .iter()
        .map(|s| crate::platform::updater::SidecarStatusView {
            name: s.name().to_string(),
            active: s.is_active(),
        })
        .collect())
}

/// Returns the auto-update toggle and the last successful check timestamp.
#[tauri::command]
pub async fn get_update_prefs() -> Result<crate::platform::updater::UpdatePrefs, String> {
    Ok(crate::platform::updater::get_update_prefs())
}

/// Enables or disables the scheduled update check.
#[tauri::command]
pub async fn set_auto_update_enabled(enable: bool) -> Result<bool, String> {
    crate::platform::updater::set_auto_update_enabled(enable)
}

/// Minimizes the application window.
#[tauri::command]
pub fn window_minimize(window: tauri::Window) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

/// Toggles between maximized and restored window states.
#[tauri::command]
pub fn window_toggle_maximize(window: tauri::Window) -> Result<(), String> {
    if window.is_maximized().unwrap_or(false) {
        window.unmaximize().map_err(|e| e.to_string())
    } else {
        window.maximize().map_err(|e| e.to_string())
    }
}


/// Starts dragging the window on mousedown.
#[tauri::command]
pub fn window_start_dragging(window: tauri::Window) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

/// Hides the window to system tray.
#[tauri::command]
pub fn window_close(window: tauri::WebviewWindow) -> Result<(), String> {
    crate::gui_instance::hide(&window).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Block classifier (design: BLOCK-CLASSIFIER-DESIGN-DRAFT.md, edition 2)
// ---------------------------------------------------------------------------

use crate::engine::block_classifier::orchestrate::{
    self, ClassifierTarget, SysProbe,
};
use crate::engine::block_classifier::{
    ClassifierSession, ClassifierStage, ClassifierTimeouts, Diagnosis,
};
use tauri::Emitter;

/// Frontend sentinel: another classification is already running.
pub const CLASSIFIER_BUSY: &str = "CLASSIFIER_BUSY";
/// Frontend sentinel: the user cancelled; not an error, no card (§3.4).
pub const CLASSIFIER_CANCELLED: &str = "CLASSIFIER_CANCELLED";

fn epoch_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Resolves the IPC `target` argument into a validated classifier
/// target. Known ids map to the report's endpoints; anything else is a
/// user-supplied domain/IP and inherits the full M-6 validation set of
/// `probe_custom` (design §3.3 item 6) BEFORE any classifier check.
async fn resolve_classifier_target(
    target: &str,
    target_name: Option<String>,
) -> Result<ClassifierTarget, String> {
    let known = |host: &str, name: &str, probe: SysProbe| ClassifierTarget {
        host: host.to_string(),
        name: target_name.clone().unwrap_or_else(|| name.to_string()),
        port: 443,
        literal_ip: None,
        sys_probe: Some(probe),
    };
    match target {
        "youtube" => return Ok(known("www.youtube.com", "YouTube", SysProbe::Youtube)),
        "discord" => return Ok(known("discord.com", "Discord", SysProbe::Discord)),
        "discord_voice" => {
            return Ok(known("cdn.discordapp.com", "Discord CDN", SysProbe::DiscordCdn))
        }
        "telegram" => return Ok(known("web.telegram.org", "Telegram", SysProbe::Telegram)),
        "twitter" => return Ok(known("x.com", "X (Twitter)", SysProbe::Twitter)),
        "cloudflare" => {
            return Err(
                "Cloudflare — контрольная цель, её блокировку проверять не нужно".to_string(),
            )
        }
        _ => {}
    }

    // Custom target (M-6 mirror of probe_custom).
    let clean = target.trim();
    if clean.is_empty() {
        return Err("Пустая цель для проверки".to_string());
    }
    if clean.starts_with("http://") {
        return Err("HTTP запрещён для произвольных проверок — используйте HTTPS".to_string());
    }
    let url_str = if clean.starts_with("https://") {
        clean.to_string()
    } else {
        let hostport = clean.split('/').next().unwrap_or(clean);
        format!("https://{}", hostport)
    };
    let parsed = match reqwest::Url::parse(&url_str) {
        Ok(u) if u.scheme() == "https" => u,
        _ => return Err("Некорректный адрес — разрешён только HTTPS".to_string()),
    };
    let host = parsed.host_str().unwrap_or_default().to_string();
    if host.is_empty() {
        return Err("Не указан хост цели".to_string());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);

    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if !crate::engine::probes::is_public_ip(&ip) {
            return Err("Приватные и локальные IP запрещены для проверок".to_string());
        }
        return Ok(ClassifierTarget {
            host: host.clone(),
            name: target_name.unwrap_or(host),
            port,
            literal_ip: Some(ip),
            sys_probe: None,
        });
    }

    let h = host.to_lowercase();
    if h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".invalid")
    {
        return Err("Локальные хосты запрещены для проверок".to_string());
    }
    // DNS name shape limits (RFC 1035): a label over 63 bytes or a
    // name over 253 bytes can never resolve — reject up front instead
    // of letting every downstream resolver fail in obscure ways.
    if host.len() > 253 || host.split('.').any(|label| label.len() > 63) {
        return Err("Некорректное имя хоста цели".to_string());
    }
    // DNS-rebinding guard, identical to probe_custom: every address the
    // system resolver returns for the name must be publicly routable.
    match tokio::time::timeout(
        Duration::from_millis(2000),
        tokio::net::lookup_host(format!("{}:{}", host, port)),
    )
    .await
    {
        Ok(Ok(addrs)) => {
            let mut any = false;
            for a in addrs {
                any = true;
                if !crate::engine::probes::is_public_ip(&a.ip()) {
                    return Err(
                        "Хост резолвится в приватный IP — проверка запрещена".to_string(),
                    );
                }
            }
            if !any {
                return Err("Хост не резолвится в IP-адреса".to_string());
            }
        }
        _ => return Err("Ошибка DNS при проверке цели".to_string()),
    }

    let sys_url = if port == 443 {
        format!("https://{}/", host)
    } else {
        format!("https://{}:{}/", host, port)
    };
    Ok(ClassifierTarget {
        host: host.clone(),
        name: target_name.unwrap_or(host),
        port,
        literal_ip: None,
        sys_probe: Some(SysProbe::Custom { url: sys_url }),
    })
}

/// Classifies why a target does not open, on the raw provider path:
/// the engine is stopped for the whole cycle and restored afterwards
/// (§4.1). One Rust command owns the whole cycle (§4.2) — persisted
/// dead-man record first, engine stop, probe battery, verdict, engine
/// restore, record removal.
#[tauri::command]
pub async fn classify_target(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    target: String,
    target_name: Option<String>,
    expected: EngineSnapshot,
) -> Result<Diagnosis, String> {
    let _guard = state
        .classifier_lock
        .try_lock()
        .map_err(|_| CLASSIFIER_BUSY.to_string())?;
    state.classifier_cancel.store(false, Ordering::SeqCst);
    let ct = resolve_classifier_target(&target, target_name).await?;

    let revision = state.start_gate.write().await;
    ensure_not_exiting(&state)?;
    if state.classifier_cancel.load(Ordering::SeqCst) {
        return Err(CLASSIFIER_CANCELLED.into());
    }
    let backend = state.backend.read().clone();
    let status = live_probe_status(&backend).await?;
    if !expected.matches(*revision, &status) {
        return Err("ENGINE_CHANGED".into());
    }
    let (was_running, strategy_id) = match status.state {
        SupervisorState::Running => (
            true,
            if status.active_custom_args {
                // A one-off custom-args run has no strategy id to return
                // to; start(None) below restores the persisted last
                // strategy — recorded honestly in the session as None.
                None
            } else {
                status.active_strategy.clone()
            },
        ),
        SupervisorState::Stopped | SupervisorState::Error => (false, None),
        _ => {
            return Err(
                "Движок сейчас включается или выключается — подождите несколько секунд и попробуйте снова"
                    .to_string(),
            )
        }
    };

    // Dead-man FIRST (§4.3): if the record cannot be persisted, the
    // cycle never starts and the engine is never stopped.
    let session = ClassifierSession {
        started_epoch: epoch_now(),
        was_engine_running: was_running,
        strategy_id: strategy_id.clone(),
        target: ct.host.clone(),
    };
    crate::platform::settings::update_settings(|s| {
        s.classifier_session = Some(session);
    })?;

    if was_running {
        if let Err(e) = backend.stop().await {
            let _ = crate::platform::settings::update_settings(|s| {
                s.classifier_session = None;
            });
            return Err(format!(
                "Не удалось остановить обход для проверки: {}",
                e
            ));
        }
    }
    drop(revision);
    if was_running {
        // Let the filter actually drop before measuring the raw path.
        tokio::time::sleep(Duration::from_millis(700)).await;
    }

    let progress_app = app.clone();
    let progress = move |stage: ClassifierStage| {
        let _ = progress_app.emit("classifier-progress", stage);
    };
    let outcome = orchestrate::run_classification(
        state.diagnostics.as_ref(),
        &ct,
        &ClassifierTimeouts::default(),
        &progress,
        &state.classifier_cancel,
    )
    .await;

    // A tray action during the network checks supersedes this session,
    // including an explicit stop while the engine was already paused.
    let revision = state.start_gate.write().await;
    if *revision != expected.engine_revision || state.exit_started.load(Ordering::SeqCst) {
        clear_classifier_session()?;
        return Err(CLASSIFIER_CANCELLED.into());
    }
    let backend = state.backend.read().clone();
    let current = live_probe_status(&backend).await?;
    if matches!(current.state, SupervisorState::Starting | SupervisorState::Stopping | SupervisorState::Running) {
        clear_classifier_session()?;
        return Err("ENGINE_CHANGED".into());
    }
    if was_running && !restore_classifier_engine(&backend, strategy_id).await {
        return Err(
            "Проверка завершена, но обход не удалось включить обратно. Включите его вручную на главном экране — а при следующем запуске приложение попробует вернуть его само"
                .to_string(),
        );
    }
    clear_classifier_session()?;
    drop(revision);

    match outcome {
        Ok(d) => {
            // §3.3 item 7: target, class, key outcomes, certificate
            // validity fact and SAN line — never bodies or certificates.
            eprintln!(
                "[classifier] target={} class={:?} partial={} cert_valid={:?} cert_subject={:?} outcomes={:?}",
                d.target,
                d.class,
                d.partial_mode,
                d.details.cert_valid,
                d.details.cert_subject,
                d.details.addr_outcomes
            );
            Ok(d)
        }
        Err(orchestrate::Cancelled) => Err(CLASSIFIER_CANCELLED.to_string()),
    }
}

fn clear_classifier_session() -> Result<(), String> {
    crate::platform::settings::update_settings(|s| s.classifier_session = None)
}

async fn restore_classifier_engine(
    backend: &crate::svc_client::SupervisorBackend,
    strategy_id: Option<String>,
) -> bool {
    if let Err(error) = backend.start(strategy_id.clone(), None).await {
        eprintln!("[classifier] restore start failed: {error}");
    }
    // An accepted start may be a no-op. Never consume a recovery record
    // on the basis of a cached running status or a successful IPC write.
    matches!(live_probe_status(backend).await, Ok(st) if st.state == SupervisorState::Running
        && st.pid.is_some_and(|pid| pid > 0) && !st.active_custom_args
        && (strategy_id.is_none() || st.active_strategy == strategy_id))
}

/// Requests cancellation of the running classification cycle. The
/// cycle stops between legs, restores the engine, and resolves with
/// the CLASSIFIER_CANCELLED sentinel — the UI just drops the progress.
#[tauri::command]
pub async fn cancel_classify_target(state: State<'_, AppState>) -> Result<(), String> {
    state.classifier_cancel.store(true, Ordering::SeqCst);
    Ok(())
}

/// One-shot: returns the dead-man record recovered at app start (and
/// clears it), so Diagnostics can show the restore notice once (§6).
#[tauri::command]
pub async fn take_classifier_restored(
    state: State<'_, AppState>,
) -> Result<Option<ClassifierSession>, String> {
    // The first read can precede service attachment. Wait without holding a
    // lock. Dropping the sender on any early return means there is no notice.
    let recovery = state.classifier_restored.lock().take();
    Ok(match recovery {
        Some(receiver) => receiver.await.ok(),
        None => None,
    })
}

/// Dead-man recovery at app start (§4.3), spawned from main's setup
/// before the frontend starts any watchdog cycles: if a previous
/// classification cycle was interrupted mid-way, the engine may have
/// been left stopped — restart it on the recorded strategy, unless the
/// user already started it themselves. The record is consumed and
/// handed to the frontend for the one-time notice ONLY when the
/// engine is verifiably back (or was never running): a failed start
/// leaves the record in place for the next launch to retry, and the
/// frontend must not announce a restore that did not happen.
pub async fn restore_classifier_session_at_startup(
    backend: Arc<parking_lot::RwLock<crate::svc_client::SupervisorBackend>>,
    restored: tokio::sync::oneshot::Sender<ClassifierSession>,
) {
    let session = match crate::platform::settings::settings_snapshot().classifier_session.clone() {
        Some(s) => s,
        None => return,
    };
    let backend = backend.read().clone();
    if session.was_engine_running {
        let Ok(status) = live_probe_status(&backend).await else { return };
        match status.state {
            SupervisorState::Running => {
                // Someone already took over. Don't claim we restored a preset.
                let _ = clear_classifier_session();
                return;
            }
            SupervisorState::Stopped | SupervisorState::Error => {
                if !restore_classifier_engine(&backend, session.strategy_id.clone()).await { return; }
            }
            _ => return,
        }
    }
    if clear_classifier_session().is_ok() && session.was_engine_running {
        let _ = restored.send(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_resume_requires_untouched_idle_engine() {
        let mut status = probe_status(None);
        assert!(!can_resume_update(0, &status));
        status.state = SupervisorState::Stopped;
        assert!(!can_resume_update(0, &status));
        status.pid = None;
        status.active_strategy = None;
        assert!(can_resume_update(0, &status));
        assert!(!can_resume_update(1, &status)); // explicit stop before recovery
        status.state = SupervisorState::Error;
        assert!(!can_resume_update(0, &status));
    }

    fn probe_status(capture: Option<CaptureState>) -> SupervisorStatus {
        let mut status: SupervisorStatus = serde_json::from_str(r#"{
            "state":"running", "active_strategy":"preset", "pid":52,
            "uptime_secs":0, "total_logs_buffered":0
        }"#).unwrap();
        assert_eq!(status.capture_state, None); // legacy v2 service
        status.capture_state = capture;
        serde_json::from_slice(&serde_json::to_vec(&status).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn capture_wait_stops_at_first_ready_read() {
        for pending in 0..=2 {
            let mut reads = 0;
            let sample = |n| probe_status(Some(if n < pending { CaptureState::Pending } else { CaptureState::Ready }));
            let pid = wait_for_capture(sample(0), "preset", || {
                reads += 1;
                std::future::ready(Ok(sample(reads)))
            }).await.unwrap();
            assert_eq!((pid, reads), (52, pending));
        }
    }

    #[test]
    fn interrupted_probe_only_retains_verified_pid_for_guarded_restore() {
        for (message, pid, expected) in [
            ("SVC_UNREACHABLE: broken pipe", 52, Some(52)),
            ("SVC_UNREACHABLE", 0, None),
            ("PROBE_ENGINE_EXITED", 52, None),
            ("ENGINE_CHANGED", 52, None),
        ] {
            let failure = || ProbeFailure::observed(message.to_string(), pid);
            let full = failure().full("preset", "Preset");
            let screen = failure().screen("preset", "Preset");
            assert_eq!((full.engine_pid, screen.engine_pid), (expected, expected));
            assert!(!full.engine_running && !screen.engine_running);
            assert_eq!(full.score, 0);
            assert_eq!(full.error.as_deref(), Some(message));
            assert_eq!(screen.error.as_deref(), Some(message));
        }
        let unknown = ProbeFailure::from("SVC_UNREACHABLE".to_string());
        assert_eq!(unknown.restore_pid, None);
    }

    #[tokio::test]
    async fn capture_wait_keeps_full_fallback_and_checks_final_status() {
        for capture in [None, Some(CaptureState::Pending)] {
            let start = Instant::now();
            let mut reads = 0;
            let pid = wait_for_capture(probe_status(capture), "preset", || {
                reads += 1;
                std::future::ready(Ok(probe_status(capture)))
            }).await.unwrap();
            assert_eq!(pid, 52);
            assert_eq!(reads, if capture.is_some() { 6 } else { 1 });
            assert!(start.elapsed() >= Duration::from_secs(1));
        }
    }

    #[tokio::test]
    async fn capture_wait_rejects_lost_service_exit_and_replacement() {
        let pending = || probe_status(Some(CaptureState::Pending));
        let ready = || probe_status(Some(CaptureState::Ready));
        for invalid in [
            SupervisorStatus { pid: Some(53), ..ready() },
            SupervisorStatus { pid: Some(0), ..ready() },
            SupervisorStatus { active_strategy: Some("other".into()), ..ready() },
            SupervisorStatus { active_custom_args: true, ..ready() },
            SupervisorStatus { state: SupervisorState::Stopping, ..ready() },
            probe_status(Some(CaptureState::Unknown)),
        ] {
            assert!(wait_for_capture(pending(), "preset", || std::future::ready(Ok(invalid.clone()))).await.is_err());
        }
        for invalid in [probe_status(Some(CaptureState::Exited)),
                        SupervisorStatus { state: SupervisorState::Stopped, ..ready() }] {
            let error = wait_for_capture(pending(), "preset", || std::future::ready(Ok(invalid.clone()))).await.unwrap_err();
            assert_eq!(error, "PROBE_ENGINE_EXITED");
        }
        let error = wait_for_capture(pending(), "preset", || std::future::ready(Err("SVC_UNREACHABLE".into()))).await.unwrap_err();
        assert_eq!(error, "SVC_UNREACHABLE");
    }

    #[tokio::test]
    #[ignore = "wall-clock comparison of the old and new startup wait, without network traffic"]
    async fn replay_capture_timing() {
        // Recorded deltas between process creation and WinDivert's ready
        // line, in milliseconds. Repeat to simulate 43 screens + 8 finals.
        let delays = [203, 107, 66, 91, 72, 66, 42, 46, 45, 45, 44, 42, 45, 43, 44, 42, 46, 44];
        for legacy in [true, false] {
            let start = Instant::now();
            for delay in delays.into_iter().cycle().take(51) {
                let launched = Instant::now();
                let sample = || probe_status(if legacy { None } else if launched.elapsed() >= Duration::from_millis(delay) {
                    Some(CaptureState::Ready)
                } else { Some(CaptureState::Pending) });
                assert_eq!(wait_for_capture(sample(), "preset", || std::future::ready(Ok(sample()))).await.unwrap(), 52);
                assert!(launched.elapsed() >= Duration::from_millis(delay));
            }
            println!("51 launches, legacy={legacy}: {:?}", start.elapsed());
        }
    }

    #[test]
    fn confirmation_requires_the_screened_preset_and_a_live_process() {
        let original = || EngineSnapshot {
            engine_revision: 7, state: SupervisorState::Running, pid: Some(52),
            active_strategy: Some("preset".into()), active_custom_args: false,
        };
        assert_eq!(confirmation_pid(&original(), "preset").unwrap(), 52);
        assert_eq!(confirmation_pid(&original(), "other").unwrap_err(), "ENGINE_CHANGED");
        for state in [SupervisorState::Stopped, SupervisorState::Starting,
                      SupervisorState::Stopping, SupervisorState::Error] {
            let mut changed = original();
            changed.state = state;
            assert!(confirmation_pid(&changed, "preset").is_err());
        }
        for pid in [None, Some(0)] {
            let mut changed = original();
            changed.pid = pid;
            assert!(confirmation_pid(&changed, "preset").is_err());
        }
        let mut changed = original();
        changed.active_custom_args = true;
        assert!(confirmation_pid(&changed, "preset").is_err());
    }

    #[test]
    fn diagnostic_bundle_omits_private_settings_and_old_bridge_keys() {
        let mut settings = crate::platform::settings::AppSettings::default();
        settings.tgproxy_secret = "private-current-key".into();
        settings.tgproxy_routes.workers.push("private-worker.test".into());
        settings.app_split_list.push("private-program.exe".into());
        settings.dns_provider = "custom:private-server".into();
        settings.active_transport_id = Some("private-transport".into());
        settings.dns_split_custom_domains.push("private-host.test".into());
        settings.transport_configs.insert("demo".into(), serde_json::from_value(
            serde_json::json!({"options": {"key": "private-config"}})
        ).unwrap());
        let exported = diagnostic_settings(&settings);
        assert!(!exported.to_string().contains("private-"));
        assert_eq!(exported["tgproxy_worker_count"], 1);
        assert_eq!(exported["app_split_count"], 1);
        assert_eq!(exported["dns_provider"], "custom");
        for message in ["Bypass parameters: --path=private", "TG://proxy?server=private",
                        "old key dd0123456789ABCDEF0123456789ABCDEF", "header Authorization: Bearer private"] {
            assert_eq!(diagnostic_log_message(message), "[redacted]");
        }
        let partial = format!("old key dd0123456789{}", crate::engine::logger::TRUNCATED);
        assert_eq!(diagnostic_log_message(&partial), "[redacted]");
        assert_eq!(diagnostic_log_message("Error 177\nStopped"), "Error 177 Stopped");
        assert_eq!(redact_local_paths(r"failed at C:\Users\Alice\zapret2\config.json"), "failed at [path]");
        assert_eq!(redact_local_paths("failed at /home/alice/zapret2/config.json"), "failed at [path]");
        assert_eq!(redact_local_paths(r"Ошибка 5 в C:\Users\Иван Петров\data"), "Ошибка 5 в [path]");
        assert_eq!(redact_local_paths(r"Failed at \\nas\Alice Smith\data"), "Failed at [path]");
        assert_eq!(redact_local_paths("HTTP 503 https://example.org/"), "HTTP 503 https://example.org/");
    }

    #[test]
    fn engine_snapshot_rejects_manual_changes_even_with_the_same_pid() {
        let mut status: SupervisorStatus = serde_json::from_str(r#"{
            "state":"running", "active_strategy":"preset", "pid":52,
            "uptime_secs":1, "total_logs_buffered":0
        }"#).unwrap();
        let expected = EngineSnapshot {
            engine_revision: 7, state: SupervisorState::Running, pid: Some(52),
            active_strategy: Some("preset".into()), active_custom_args: false,
        };
        status.uptime_secs += 3;
        assert!(expected.matches(7, &status));
        assert!(!expected.matches(8, &status));
        status.active_custom_args = true;
        assert!(!expected.matches(7, &status));
        status.active_custom_args = false;
        status.pid = Some(53);
        assert!(!expected.matches(7, &status));
        status.pid = Some(52);
        status.active_strategy = Some("other".into());
        assert!(!expected.matches(7, &status));
    }

    #[test]
    fn exit_flag_fails_closed_for_start() {
        let exiting = AtomicBool::new(false);
        assert!(ensure_exit_flag_clear(&exiting).is_ok());
        exiting.store(true, Ordering::SeqCst);
        assert_eq!(ensure_exit_flag_clear(&exiting).unwrap_err(), "APP_EXITING");
    }

    #[tokio::test]
    async fn quit_waits_for_inflight_start_then_fails_closed() {
        let gate = Arc::new(tokio::sync::RwLock::new(0u32));
        let exiting = Arc::new(AtomicBool::new(false));
        let start_guard = gate.write().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let quit_gate = gate.clone();
        let quit_exit = exiting.clone();
        tokio::spawn(async move {
            let _quit_guard = quit_gate.write().await;
            quit_exit.store(true, Ordering::SeqCst);
            let _ = tx.send(());
        });
        tokio::task::yield_now().await;
        assert!(!exiting.load(Ordering::SeqCst));
        drop(start_guard);
        rx.await.unwrap();
        assert_eq!(ensure_exit_flag_clear(&exiting).unwrap_err(), "APP_EXITING");
    }

    #[test]
    fn test_window_unmaximize_method_exists() {
        // Compile-time check: verifies that tauri::Window has unmaximize()
        let _ = |w: &tauri::Window| {
            let _ = w.unmaximize();
        };
    }
}



