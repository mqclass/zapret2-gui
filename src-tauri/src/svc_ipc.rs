//! IPC protocol between `zapret2-svc.exe` (headless supervisor) and GUI clients.
//!
//! Transport: Windows named pipe `\\.\pipe\zapret2-svc`; on Linux, a Unix
//! socket (see [`svc_socket_path`]). Either way the wire format is the
//! same: newline-delimited JSON.
//! Every line is one [`ClientMessage`] (GUI -> svc) or one [`ServerMessage`]
//! (svc -> GUI). The event variants mirror [`EventSink`](crate::engine::events::EventSink)
//! one-to-one, so the svc can reuse the engine without translation layers.
//!
//! Security note: the pipe is local-machine only. Any local process can
//! connect and *observe* state; *mutating* commands are still gated by the
//! supervisor's own admin check (`Supervisor::start` refuses without
//! elevation). This matches the threat model of a single-user workstation.

use serde::{Deserialize, Serialize};

use crate::engine::{DiagnosticsReport, LogEntry, SupervisorState, SupervisorStatus, TgProxyStatus};

/// Well-known pipe name for the supervisor service.
pub const SVC_PIPE_NAME: &str = r"\\.\pipe\zapret2-svc";
/// Default path of the supervisor Unix socket on Linux. `/run/zapret2` is
/// the systemd `RuntimeDirectory` of zapret2-svc.service: systemd creates
/// it (owned by the service user, root) when the unit starts and removes
/// it when the unit stops.
#[cfg(target_os = "linux")]
pub const SVC_SOCKET_DEFAULT_PATH: &str = "/run/zapret2/svc.sock";
/// Environment variable overriding the svc socket path on Linux
/// (tests and unprivileged dev runs).
#[cfg(target_os = "linux")]
pub const SVC_SOCKET_ENV_VAR: &str = "ZAPRET2_SVC_SOCKET";

/// The one source of truth for the svc socket location on Linux: the
/// server binds and every client connects through this resolution, so
/// the two sides can never drift apart.
///
/// `ZAPRET2_SVC_SOCKET` wins when set and non-empty; otherwise the
/// systemd runtime path above. Access model: after binding, the svc
/// chmods the socket file to 0660 — the filesystem-permissions analogue
/// of the Windows pipe DACL. Who may drive the supervisor is decided by
/// who can open this file.
#[cfg(target_os = "linux")]
pub fn svc_socket_path() -> std::path::PathBuf {
    match std::env::var_os(SVC_SOCKET_ENV_VAR) {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => std::path::PathBuf::from(SVC_SOCKET_DEFAULT_PATH),
    }
}
/// Named mutex used for single-instance enforcement of the svc process.
pub const SVC_SINGLE_INSTANCE_MUTEX: &str = "Global\\zapret2-svc-single-instance";
/// IPC protocol version. Bumped on any breaking change; the Hello handshake
/// rejects mismatched peers instead of miscommunicating silently.
///
/// v2: Telegram-bridge commands (`tgproxy-*`) — the bridge moved from the
/// GUI process into the svc, so it survives GUI crashes like the bypass
/// engine does.
pub const PROTOCOL_VERSION: u32 = 2;

/// This application's own version (the crate version; the GUI and the
/// svc are binaries of one crate, so it is the single source of truth).
/// The svc reports it in [`ServerMessage::Welcome`]; the GUI compares it
/// against its own copy to detect a stale svc left over from a manual
/// zip upgrade (see `svc_is_stale` in `svc_client`).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A command sent by a GUI client to the service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum ClientMessage {
    /// Version handshake. The server rejects unknown versions instead of
    /// miscommunicating; the reply carries an atomic status snapshot.
    Hello { version: u32 },
    /// Full supervisor snapshot.
    GetStatus,
    /// Start the bypass engine.
    Start {
        strategy_id: Option<String>,
        custom_args: Option<Vec<String>>,
        /// Old clients only issue ordinary, persistent starts.
        #[serde(default)]
        temporary: bool,
    },
    /// Stop the bypass engine.
    Stop,
    /// Last N log entries from the ring buffer.
    GetLogs { limit: usize },
    /// Clear the in-memory log buffer.
    ClearLogs,
    /// Start or update a subscription. Protocol v2 peers without this flag
    /// receive the full stream, including the log ring's clear markers.
    Subscribe { #[serde(default)] state_only: bool },
    /// Graceful shutdown: stop the engine and terminate the svc process.
    /// Used by the updater/installer so the exe can be replaced.
    Shutdown,
    /// Update handoff only. Older v2 peers reject this command; never retry
    /// it as unconditional Shutdown, which could stop a replacement engine.
    ShutdownIfIdle,
    /// Start the embedded Telegram MTProto→WebSocket bridge.
    TgproxyStart,
    /// Stop the Telegram bridge.
    TgproxyStop,
    /// Full Telegram-bridge snapshot (state, port, secret, tg:// link).
    TgproxyGetStatus,
    /// Update bridge port/secret. Refused while the bridge is running.
    TgproxySetConfig { port: u16, secret: String },
    /// Generate a fresh MTProto secret, persist it, return it.
    /// Refused while the bridge is running.
    TgproxyRegenerateSecret,
    /// Set the bridge connection mode ("auto", "cfproxy", "direct").
    /// Refused while the bridge is running.
    TgproxySetMode { mode: String },
    TgproxySetRoutes { routes: crate::engine::tgproxy::TelegramRoutes },
    /// End-to-end test: handshake through the listener to the DC.
    /// Returns the DC round-trip time in `rtt_ms`.
    TgproxyTestConnection,
    /// Toggle LAN access (bind 0.0.0.0 for phones). Refused while running.
    TgproxySetLan { enabled: bool },
}

/// A reply or pushed event from the service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ServerMessage {
    /// Answer to the Hello handshake: protocol version + atomic snapshot.
    /// `app_version` is the svc binary's own application version. It
    /// defaults to "" for pre-1.5.0 peers that do not send it, and the
    /// GUI treats such a peer as stale (see `svc_is_stale` in
    /// `svc_client`) — that is exactly the 1.4.0 -> 1.5.0 upgrade path,
    /// where the old svc must be restarted, not rejected: the protocol
    /// version stays 2 on purpose, so Hello to an old svc still
    /// succeeds and the GUI can shut it down gracefully instead of
    /// timing out against a process that holds the pipe and the mutex.
    Welcome {
        version: u32,
        #[serde(default)]
        app_version: String,
        status: SupervisorStatus,
    },
    /// Response to a command. `ok: false` carries a human-readable error.
    Response {
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<SupervisorStatus>,
        #[serde(skip_serializing_if = "Option::is_none")]
        logs: Option<Vec<LogEntry>>,
        /// Same sequence as the event on the independent subscription stream.
        #[serde(skip_serializing_if = "Option::is_none")]
        cleared_through: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tgproxy_status: Option<TgProxyStatus>,
        #[serde(skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rtt_ms: Option<u64>,
    },
    /// Pushed to subscribed connections; mirrors `EventSink`.
    Event(SvcEvent),
}

/// Supervisor events and subscription recovery notifications.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum SvcEvent {
    LogBatch { batch: Vec<LogEntry> },
    LogSnapshotRequired,
    StateChanged { state: SupervisorState },
    ProbeUpdate { report: DiagnosticsReport },
    LogsCleared { #[serde(default)] through: Option<u64> },
    TgproxyState { state: SupervisorState },
}

impl SvcEvent {
    pub fn is_log_event(&self) -> bool {
        matches!(self, Self::LogBatch { .. } | Self::LogsCleared { .. } | Self::LogSnapshotRequired)
    }
}

impl ServerMessage {
    pub fn ok() -> Self {
        Self::acknowledge(None)
    }

    pub fn acknowledge(cleared_through: Option<u64>) -> Self {
        Self::Response {
            ok: true,
            error: None,
            status: None,
            logs: None,
            cleared_through,
            tgproxy_status: None,
            secret: None,
            rtt_ms: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self::Response {
            ok: false,
            error: Some(msg.into()),
            status: None,
            logs: None,
            cleared_through: None,
            tgproxy_status: None,
            secret: None,
            rtt_ms: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_keeps_both_directions_of_v2_compatibility() {
        let old = r#"{"cmd":"subscribe"}"#;
        assert!(matches!(serde_json::from_str(old), Ok(ClientMessage::Subscribe { state_only: false })));
        #[derive(Deserialize)]
        #[serde(tag = "cmd", rename_all = "kebab-case")]
        enum OldClientMessage { Subscribe }
        let new = serde_json::to_string(&ClientMessage::Subscribe { state_only: true }).unwrap();
        assert!(matches!(serde_json::from_str(&new), Ok(OldClientMessage::Subscribe)));
    }

    #[test]
    fn log_clear_can_arrive_on_either_stream_including_legacy_peers() {
        let old = r#"{"type":"event","event":"logs-cleared"}"#;
        assert!(matches!(serde_json::from_str(old), Ok(ServerMessage::Event(SvcEvent::LogsCleared { through: None }))));
        let old = r#"{"type":"response","ok":true}"#;
        assert!(matches!(serde_json::from_str(old), Ok(ServerMessage::Response { cleared_through: None, .. })));
        let through = Some(1_800_000_000_000_001);
        let event = ServerMessage::Event(SvcEvent::LogsCleared { through });
        let reply = ServerMessage::acknowledge(through);
        assert_eq!(serde_json::to_value(event).unwrap()["through"], serde_json::to_value(reply).unwrap()["cleared_through"]);
    }

    #[test]
    fn only_explicit_probe_starts_are_temporary() {
        let old = r#"{"cmd":"start","strategy_id":"saved","custom_args":null}"#;
        assert!(matches!(serde_json::from_str::<ClientMessage>(old).unwrap(),
            ClientMessage::Start { temporary: false, .. }));
        let line = serde_json::to_string(&ClientMessage::Start {
            strategy_id: Some("candidate".into()), custom_args: None, temporary: true,
        }).unwrap();
        assert!(matches!(serde_json::from_str::<ClientMessage>(&line).unwrap(),
            ClientMessage::Start { temporary: true, strategy_id: Some(id), .. } if id == "candidate"));
    }

    /// Minimal status object: only the fields without `#[serde(default)]`.
    fn status_json() -> &'static str {
        r#"{"state":"stopped","pid":null,"active_strategy":null,"active_transport":null,"binary_path":null,"uptime_secs":0,"total_logs_buffered":0}"#
    }

    #[test]
    fn welcome_without_app_version_deserializes_with_default() {
        // A 1.4.0 svc sends no app_version: the field must default to ""
        // instead of failing the whole Hello handshake — the GUI needs
        // the handshake to SUCCEED against an old svc so it can shut it
        // down gracefully (a rejected Hello would strand the upgrade).
        let line = format!(
            r#"{{"type":"welcome","version":2,"status":{}}}"#,
            status_json()
        );
        let msg: ServerMessage = serde_json::from_str(&line).expect("old Welcome must parse");
        match msg {
            ServerMessage::Welcome {
                version,
                app_version,
                status,
            } => {
                assert_eq!(version, PROTOCOL_VERSION);
                assert_eq!(app_version, "");
                assert_eq!(status.state, SupervisorState::Stopped);
            }
            _ => panic!("expected Welcome"),
        }
    }

    #[test]
    fn welcome_with_app_version_round_trips() {
        let line = format!(
            r#"{{"type":"welcome","version":2,"app_version":"1.5.0","status":{}}}"#,
            status_json()
        );
        let msg: ServerMessage = serde_json::from_str(&line).expect("new Welcome must parse");
        // And the server side serializes the field back out.
        let encoded = serde_json::to_string(&msg).expect("Welcome must serialize");
        assert!(encoded.contains(r#""app_version":"1.5.0""#), "{encoded}");
        match msg {
            ServerMessage::Welcome { app_version, .. } => assert_eq!(app_version, "1.5.0"),
            _ => panic!("expected Welcome"),
        }
    }
}
