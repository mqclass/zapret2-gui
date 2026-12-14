//! UI event sink abstraction.
//!
//! The supervisor engine produces UI-facing events (log batches and state
//! changes). Historically these were emitted straight into Tauri via
//! `AppHandle`. That hard-codes the engine to the Tauri process, which is
//! exactly what the svc split removes: `zapret2-svc.exe` runs the same engine
//! headless and broadcasts events to GUI clients over a named pipe instead.
//!
//! [`EventSink`] is the single seam: the engine talks to `Arc<dyn EventSink>`,
//! and each host process installs its own implementation.

use std::sync::Arc;

use parking_lot::RwLock;
use tauri::{AppHandle, Emitter};

use super::supervisor::{LogEntry, SupervisorState};

// The single desktop window starts without a log consumer. Retain its
// preference even when a service is attached after the view has opened.
pub(crate) static LOG_STREAM: std::sync::LazyLock<tokio::sync::watch::Sender<bool>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(false).0);

/// Destination for engine UI events. All methods are fire-and-forget and must
/// never block the engine or panic.
pub trait EventSink: Send + Sync {
    /// Whether the writer needs a copy of the batch outside the ring.
    fn wants_logs(&self) -> bool;
    /// A micro-batch of freshly captured engine log lines.
    fn emit_log_batch(&self, batch: &[LogEntry]);
    /// The supervisor lifecycle state changed.
    fn emit_state_changed(&self, state: SupervisorState);
    /// The in-memory log buffer was cleared.
    fn emit_logs_cleared(&self, through: u64);
    /// The Telegram bridge state changed.
    fn emit_tgproxy_state(&self, state: SupervisorState);
}

/// Drops every event. Used before a real sink is installed and in contexts
/// where nobody listens.
pub struct NullSink;

impl EventSink for NullSink {
    fn wants_logs(&self) -> bool { false }
    fn emit_log_batch(&self, _batch: &[LogEntry]) {}
    fn emit_state_changed(&self, _state: SupervisorState) {}
    fn emit_logs_cleared(&self, _through: u64) {}
    fn emit_tgproxy_state(&self, _state: SupervisorState) {}
}

/// Forwards events into a Tauri frontend via `AppHandle::emit`.
/// Preserves the exact channel names the UI already listens to.
pub struct TauriSink {
    handle: AppHandle,
}

impl TauriSink {
    pub fn new(handle: AppHandle) -> Self {
        Self { handle }
    }
}

impl EventSink for TauriSink {
    fn wants_logs(&self) -> bool { *LOG_STREAM.borrow() }
    fn emit_log_batch(&self, batch: &[LogEntry]) {
        let _ = self.handle.emit("log-batch", batch);
    }
    fn emit_state_changed(&self, state: SupervisorState) {
        let _ = self.handle.emit("state-changed", state);
    }
    fn emit_logs_cleared(&self, through: u64) {
        let _ = self.handle.emit("logs-cleared", through);
    }
    fn emit_tgproxy_state(&self, state: SupervisorState) {
        let _ = self.handle.emit("tgproxy-state", state);
    }
}

/// Swappable holder: the engine reads the current sink on every emit, so a
/// host can replace the destination at runtime (e.g. GUI attaching to an
/// already-running service).
#[derive(Clone)]
pub struct SinkSlot {
    inner: Arc<RwLock<Arc<dyn EventSink>>>,
}

impl SinkSlot {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(Arc::new(NullSink))),
        }
    }

    pub fn set(&self, sink: Arc<dyn EventSink>) {
        *self.inner.write() = sink;
    }

    pub fn log_listener(&self) -> Option<Arc<dyn EventSink>> {
        let sink = self.inner.read();
        sink.wants_logs().then(|| Arc::clone(&sink))
    }
    pub fn emit_state_changed(&self, state: SupervisorState) {
        self.inner.read().emit_state_changed(state);
    }
    pub fn emit_logs_cleared(&self, through: u64) {
        self.inner.read().emit_logs_cleared(through);
    }
    pub fn emit_tgproxy_state(&self, state: SupervisorState) {
        self.inner.read().emit_tgproxy_state(state);
    }
}

impl Default for SinkSlot {
    fn default() -> Self {
        Self::new()
    }
}
