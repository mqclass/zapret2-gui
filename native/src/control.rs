//! Shared by the Slint client and the optional stop-only listener. No legacy commands.
use serde::{Deserialize, Serialize};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use tokio::net::windows::named_pipe::NamedPipeClient;
use windows_sys::Win32::System::{Pipes::*, RemoteDesktop::ProcessIdToSessionId, Threading::*};

pub const NAME: &str = r"\\.\pipe\zapret2-svc-native-stop-v1";
pub type Ticket = [u8; 16];

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "cmd", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    Inspect {},
    Stop { ticket: Ticket },
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Snapshot,
    Stopped,
    Changed,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response<T> {
    pub outcome: Outcome,
    pub ticket: Option<Ticket>,
    pub snapshot: T,
}

#[allow(dead_code)] // Each binary verifies the opposite end of the same pipe.
pub enum Peer {
    Client,
    Service,
}

fn image_path(process: windows_sys::Win32::Foundation::HANDLE) -> io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut image = vec![0u16; 32768];
    let mut size = image.len() as u32;
    // SAFETY: the caller retains the process and the buffer holds `size` WCHARs.
    if unsafe { QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&image[..size as usize]).into())
}

// Use the same API on both sides. current_exe() can preserve a junction
// spelling even though the kernel reports the resolved path for the peer.
pub fn own_image() -> io::Result<std::path::PathBuf> {
    image_path(unsafe { GetCurrentProcess() })
}

/// Match the connected end, not a process found by name. The pipe ACL is the
/// account boundary. A sibling path is an installation check, not a signature.
pub fn verify(pipe: &impl AsRawHandle, peer: Peer, expected: &std::path::Path) -> io::Result<()> {
    let mut pid = 0;
    let mut session = 0;
    let mut own_session = 0;
    let handle = pipe.as_raw_handle();
    // SAFETY: the caller keeps the pipe open. Each output is sized for its
    // Win32 call. OwnedHandle closes the process handle even on early return.
    unsafe {
        let ok = match peer {
            Peer::Client => {
                GetNamedPipeClientProcessId(handle, &mut pid) != 0
                    && GetNamedPipeClientSessionId(handle, &mut session) != 0
            }
            Peer::Service => {
                GetNamedPipeServerProcessId(handle, &mut pid) != 0
                    && GetNamedPipeServerSessionId(handle, &mut session) != 0
            }
        };
        if !ok
            || pid == 0
            || ProcessIdToSessionId(std::process::id(), &mut own_session) == 0
            || session != own_session
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle::from_raw_handle(process);
        if image_path(process.as_raw_handle())?.as_os_str() != expected.as_os_str() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

pub fn connect(name: &str, expected: &std::path::Path) -> io::Result<NamedPipeClient> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OVERLAPPED, FILE_WRITE_DATA, SECURITY_IDENTIFICATION,
    };
    // GENERIC_WRITE also grants FILE_CREATE_PIPE_INSTANCE. Request only data writes.
    let file = std::fs::OpenOptions::new()
        .access_mode(windows_sys::Win32::Foundation::GENERIC_READ | FILE_WRITE_DATA)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)?;
    verify(&file, Peer::Service, expected)?;
    // SAFETY: transfer the sole owner of an overlapped pipe to Tokio.
    unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_other_commands_and_extra_fields() {
        for input in [
            r#"{"cmd":"start"}"#,
            r#"{"cmd":"shutdown"}"#,
            r#"{"cmd":"stop"}"#,
            r#"{"cmd":"inspect","args":[]}"#,
            r#"{"cmd":"stop","ticket":[0]}"#,
        ] {
            assert!(serde_json::from_str::<Request>(input).is_err(), "{input}");
        }
        let request = Request::Stop { ticket: [7; 16] };
        let mut value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            serde_json::from_value::<Request>(value.clone()).unwrap(),
            request
        );
        value["pid"] = 1.into();
        assert!(serde_json::from_value::<Request>(value).is_err());
    }
}
