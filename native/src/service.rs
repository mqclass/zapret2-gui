//! Read-only projection of src-tauri/src/svc_ipc.rs. No lifecycle commands,
//! log subscription, settings access or local-engine fallback in this client.
// Only the service crate declares native-status when importing this file for tests.
#![cfg_attr(test, allow(unexpected_cfgs))]

use serde::Deserialize;
use std::{io, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

const VERSION: u32 = 2;
const MAX_FRAME: u64 = 64 * 1024;
const STATUS_PIPE: &str = r"\\.\pipe\zapret2-svc-status-v1";
const LEGACY_PIPE: &str = r"\\.\pipe\zapret2-svc";

#[derive(Debug, PartialEq)]
pub enum Failure {
    Absent,
    Denied,
    Busy,
    Timeout,
    Protocol,
    Io,
}

impl From<io::Error> for Failure {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::NotFound => Self::Absent,
            io::ErrorKind::PermissionDenied => Self::Denied,
            _ if err.raw_os_error() == Some(231) => Self::Busy, // ERROR_PIPE_BUSY
            _ => Self::Io,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Stopped,
    Starting,
    Running,
    Stopping,
    Error,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capture {
    Pending,
    Ready,
    Exited,
    Unknown,
}

#[derive(Debug, Deserialize)]
pub struct Status {
    pub state: State,
    pub active_strategy: Option<String>,
    #[serde(default)]
    pub active_custom_args: bool,
    pub capture_state: Option<Capture>,
    pub uptime_secs: u64,
}

#[derive(Debug, Deserialize)]
pub struct Welcome {
    #[serde(rename = "type")]
    kind: String,
    version: u32,
    #[serde(default)]
    pub app_version: String,
    pub status: Status,
}

enum Channel<S> {
    Status(S),
    Legacy(S),
}

async fn receive(
    channel: Channel<impl AsyncRead + AsyncWrite + Unpin>,
) -> Result<Welcome, Failure> {
    let stream = match channel {
        Channel::Status(stream) => stream,
        Channel::Legacy(mut stream) => {
            let request = format!("{{\"cmd\":\"hello\",\"version\":{VERSION}}}\n");
            stream.write_all(request.as_bytes()).await?;
            stream.flush().await?;
            stream
        }
    };
    let mut frame = Vec::new();
    BufReader::new(stream.take(MAX_FRAME))
        .read_until(b'\n', &mut frame)
        .await?;
    if !frame.ends_with(b"\n") {
        return Err(Failure::Protocol);
    }
    let reply: Welcome = serde_json::from_slice(&frame).map_err(|_| Failure::Protocol)?;
    reply.validate()
}

impl Welcome {
    pub fn validate(self) -> Result<Self, Failure> {
        if self.kind != "welcome" || self.version != VERSION {
            return Err(Failure::Protocol);
        }
        Ok(self)
    }
}

fn query<S: AsyncRead + AsyncWrite + Unpin>(
    open: impl FnOnce() -> io::Result<Channel<S>>,
) -> Result<Welcome, Failure> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(2), async { receive(open()?).await })
                .await
                .map_err(|_| Failure::Timeout)?
        })
}

pub fn read() -> Result<Welcome, Failure> {
    query(|| connect(STATUS_PIPE, LEGACY_PIPE))
}

fn connect(
    status: &str,
    legacy: &str,
) -> io::Result<Channel<tokio::net::windows::named_pipe::NamedPipeClient>> {
    use tokio::net::windows::named_pipe::ClientOptions;
    match ClientOptions::new().write(false).open(status) {
        Ok(stream) => Ok(Channel::Status(stream)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            ClientOptions::new().open(legacy).map(Channel::Legacy)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
#[cfg(feature = "native-status")]
pub(super) fn read_test_pipe(name: &str) -> Result<Welcome, Failure> {
    // Even while the listener is recreating its pipe, never fall back to a live service.
    query(|| connect(name, &format!("{name}-unused")))
}

#[cfg(test)]
#[cfg(not(feature = "native-status"))]
mod tests {
    use super::*;
    use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};

    const VALID: &str =
        r#"{"type":"welcome","version":2,"status":{"state":"running","uptime_secs":1}}"#;

    fn test_pipe(label: &str) -> String {
        let pid = std::process::id();
        format!(r"\\.\pipe\nezapretka-native-test-{pid}-{label}")
    }

    #[test]
    fn isolated_windows_pipe_sends_only_hello_and_disconnects() {
        let path = test_pipe("hello");
        let reply = query(|| {
            let mut server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&path)?;
            tokio::spawn(async move {
                server.connect().await.unwrap();
                let mut request = [0; 28];
                server.read_exact(&mut request).await.unwrap();
                assert_eq!(&request[..], b"{\"cmd\":\"hello\",\"version\":2}\n");
                server
                    .write_all(b"{\"type\":\"welcome\",\"version\":2,")
                    .await
                    .unwrap();
                server
                    .write_all(b"\"status\":{\"state\":\"stopped\",\"uptime_secs\":0}}\n")
                    .await
                    .unwrap();
                let _ = server.read_u8().await;
            });
            connect(&format!("{path}-absent"), &path)
        })
        .unwrap();
        assert!(matches!(reply.status.state, State::Stopped));
        assert!(reply.app_version.is_empty());
        assert!(reply.status.active_strategy.is_none());
        assert!(!reply.status.active_custom_args);
        assert!(reply.status.capture_state.is_none());
    }

    #[test]
    fn denied_or_busy_status_leaves_legacy_pipe_untouched() {
        for expected in [Failure::Denied, Failure::Busy] {
            let status = test_pipe(&format!("status-{expected:?}"));
            let legacy = format!("{status}-legacy");
            let busy = expected == Failure::Busy;
            let result = query(|| {
                // An inbound-only server denies reads without changing any ACLs.
                let _status = ServerOptions::new()
                    .access_inbound(!busy)
                    .access_outbound(busy)
                    .first_pipe_instance(true)
                    .max_instances(1)
                    .create(&status)
                    .unwrap();
                let _occupant =
                    busy.then(|| ClientOptions::new().write(false).open(&status).unwrap());
                let _legacy = ServerOptions::new()
                    .first_pipe_instance(true)
                    .max_instances(1)
                    .create(&legacy)
                    .unwrap();

                let result = connect(&status, &legacy);
                // Even a short-lived fallback would consume the only instance
                // until the server explicitly disconnects it.
                ClientOptions::new()
                    .open(&legacy)
                    .expect("legacy pipe was used");
                result
            });
            assert_eq!(result.unwrap_err(), expected);
        }
    }

    fn read_status_once(path: &str, frame: &'static str) -> Result<Welcome, Failure> {
        query(|| {
            let mut server = ServerOptions::new()
                .access_inbound(false)
                .first_pipe_instance(true)
                .create(path)?;
            assert!(ClientOptions::new().open(path).is_err());
            tokio::spawn(async move {
                server.connect().await.unwrap();
                server.write_all(frame.as_bytes()).await.unwrap();
            });
            connect(path, &format!("{path}-unused"))
        })
    }

    #[test]
    fn prefers_read_only_status_without_sending_any_command() {
        let path = test_pipe("status");
        let frame = concat!(
            r#"{"type":"welcome","version":2,"app_version":"1.8.0","status":{"#,
            r#""state":"running","uptime_secs":7389,"active_strategy":"example","#,
            r#""active_custom_args":false,"capture_state":"ready"}}"#,
            "\n"
        );
        let reply = read_status_once(&path, frame).unwrap();
        assert_eq!(reply.app_version, "1.8.0");
        assert!(matches!(reply.status.state, State::Running));
        assert_eq!(reply.status.uptime_secs, 7389);
        assert_eq!(reply.status.active_strategy.as_deref(), Some("example"));
        assert!(!reply.status.active_custom_args);
        assert!(matches!(reply.status.capture_state, Some(Capture::Ready)));
    }

    #[test]
    fn disconnected_status_frame_is_discarded_before_next_read() {
        let path = test_pipe("reconnect");
        // Even valid JSON is incomplete when the writer closes before the newline.
        assert_eq!(
            read_status_once(&path, VALID).unwrap_err(),
            Failure::Protocol
        );
        let frame = concat!(
            r#"{"type":"welcome","version":2,"status":{"state":"stopped","#,
            r#""uptime_secs":0,"active_custom_args":true}}"#,
            "\n"
        );
        let reply = read_status_once(&path, frame).unwrap();
        assert!(matches!(reply.status.state, State::Stopped));
        assert_eq!(reply.status.uptime_secs, 0);
        assert!(reply.status.active_custom_args);
    }

    #[test]
    fn frame_limit_includes_newline() {
        let limit = 64 * 1024;
        let read_padded = |len: usize, ending: &str| {
            let padding = " ".repeat(len - VALID.len() - ending.len());
            let frame = format!("{VALID}{padding}{ending}");
            query(|| {
                let (mut peer, client) = tokio::io::duplex(len);
                tokio::spawn(async move {
                    peer.write_all(frame.as_bytes()).await.unwrap();
                    // The client must decide at the limit, even without EOF.
                    let _ = peer.read_u8().await;
                });
                Ok(Channel::Status(client))
            })
        };
        assert_eq!(read_padded(limit, "\n").unwrap().status.uptime_secs, 1);
        assert_eq!(read_padded(limit, "").unwrap_err(), Failure::Protocol);
        assert_eq!(read_padded(limit + 1, "\n").unwrap_err(), Failure::Protocol);
    }

    #[test]
    fn rejects_bad_frames() {
        for frame in [
            VALID.to_string(),
            format!("{}\n", VALID.replace("welcome", "response")),
            format!("{}\n", VALID.replace(":2", ":3")),
            format!("{}\n", VALID.replace("running", "surprise")),
            format!("{}\n", VALID.replace(",\"uptime_secs\":1", "")),
            format!("{}\n", VALID.replace("\"state\":\"running\",", "")),
            "{\"type\":\"welcome\",\"version\":2}\n".into(),
            format!("{}{VALID}\n", " ".repeat(MAX_FRAME as usize)),
            "broken\n".into(),
            String::new(),
        ] {
            let result = query(|| Ok(Channel::Status(io::Cursor::new(frame.into_bytes()))));
            assert_eq!(result.unwrap_err(), Failure::Protocol);
        }
    }

    #[test]
    fn silent_peer_times_out() {
        let (_peer, client) = tokio::io::duplex(64);
        assert_eq!(
            query(|| Ok(Channel::Status(client))).unwrap_err(),
            Failure::Timeout
        );
    }

    #[test]
    #[ignore = "one status read on the actual Windows service pipe"]
    fn local_status() {
        match read() {
            Ok(_) => println!("Received protocol v2 snapshot"),
            Err(Failure::Absent) => println!("No service pipe"),
            Err(Failure::Denied) => println!("Service access denied"),
            Err(e) => panic!("{e:?}"),
        }
    }
}
