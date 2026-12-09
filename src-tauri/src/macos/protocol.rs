use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const MAX_FRAME: u64 = 384 * 1024;
pub(crate) const PROTOCOL_VERSION: u8 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) version: u8,
    pub(crate) command: Command,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Command {
    Status,
    Start { strategy: String, contents: String },
    Stop,
    Logs,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    Status {
        status: EngineStatus,
        version: String,
    },
    Logs {
        lines: Vec<String>,
    },
    Done,
    Error {
        error: String,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EngineStatus {
    pub(crate) running: bool,
    pub(crate) strategy: Option<String>,
    pub(crate) error: Option<String>,
}

pub(crate) async fn read<T: serde::de::DeserializeOwned>(stream: &mut UnixStream) -> io::Result<T> {
    let mut frame = Vec::new();
    let size = BufReader::new(stream)
        .take(MAX_FRAME + 1)
        .read_until(b'\n', &mut frame)
        .await?;
    if size as u64 > MAX_FRAME || frame.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid IPC message length",
        ));
    }
    serde_json::from_slice(&frame).map_err(io::Error::other)
}

pub(crate) async fn write<T: Serialize>(stream: &mut UnixStream, value: &T) -> io::Result<()> {
    let mut frame = serde_json::to_vec(value).map_err(io::Error::other)?;
    frame.push(b'\n');
    if frame.len() as u64 > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC message exceeds size limit",
        ));
    }
    stream.write_all(&frame).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn exchanges_typed_messages() {
        let (mut left, mut right) = UnixStream::pair().unwrap();
        let request = Request {
            version: PROTOCOL_VERSION,
            command: Command::Status,
        };
        write(&mut left, &request).await.unwrap();
        let request: Request = read(&mut right).await.unwrap();
        assert_eq!(request.version, PROTOCOL_VERSION);
        assert!(matches!(request.command, Command::Status));
    }

    #[tokio::test]
    async fn rejects_fields_that_could_supply_paths_and_truncated_requests() {
        let (mut left, mut right) = UnixStream::pair().unwrap();
        left.write_all(b"{\"version\":1,\"command\":{\"kind\":\"start\",\"strategy\":\"split\",\"contents\":\"example.com\",\"path\":\"/bin/sh\"}}\n").await.unwrap();
        assert!(read::<Request>(&mut right).await.is_err());
        let (mut left, mut right) = UnixStream::pair().unwrap();
        left.write_all(b"{\"version\":1,\"command\":{\"kind\":\"stop\"}}")
            .await
            .unwrap();
        left.shutdown().await.unwrap();
        assert!(read::<Request>(&mut right).await.is_err());
    }
}
