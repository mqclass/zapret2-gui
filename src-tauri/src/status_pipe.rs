//! Opt-in Windows status projection. No command reader, subscription or log access.
use crate::engine::{Supervisor, SupervisorStatus};
use crate::platform::webview_data_dir::status_reader_sid;
use crate::svc_ipc::{APP_VERSION, PROTOCOL_VERSION};
use std::{io, sync::Arc, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

const NAME: &str = r"\\.\pipe\zapret2-svc-status-v1";

fn create(name: &str) -> io::Result<NamedPipeServer> {
    secure_pipe(name, ServerOptions::new().access_inbound(false), |sid| {
        format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;{sid})")
    })
}

pub(crate) fn secure_pipe(
    name: &str,
    options: &mut ServerOptions,
    acl: impl FnOnce(&str) -> String,
) -> io::Result<NamedPipeServer> {
    let sid = status_reader_sid().ok_or(io::ErrorKind::PermissionDenied)?;
    let acl = HSTRING::from(acl(&sid));
    // The descriptor and attributes stay valid through CreateNamedPipeW.
    // The kernel copies them, so free the descriptor on both result paths.
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(acl.as_ptr()),
            1,
            &mut descriptor,
            None,
        )
        .map_err(io::Error::other)?;
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let result = options
            .reject_remote_clients(true)
            .first_pipe_instance(true)
            .create_with_security_attributes_raw(name, std::ptr::from_mut(&mut attributes).cast());
        let _ = LocalFree(HLOCAL(descriptor.0));
        result
    }
}

pub(crate) fn projection(status: &SupervisorStatus) -> serde_json::Value {
    // Explicit allowlist: adding fields to SupervisorStatus cannot expose
    // paths, arguments, logs or other settings to the new client.
    serde_json::json!({
        "type": "welcome", "version": PROTOCOL_VERSION, "app_version": APP_VERSION,
        "status": {
            "state": status.state, "uptime_secs": status.uptime_secs,
            "active_strategy": status.active_strategy.as_deref().filter(|id| !status.active_custom_args && id.len() <= 256),
            "active_custom_args": status.active_custom_args, "capture_state": status.capture_state,
        }
    })
}

fn frame(status: &SupervisorStatus) -> Vec<u8> {
    let mut bytes = projection(status).to_string().into_bytes();
    bytes.push(b'\n');
    bytes
}

pub async fn serve(supervisor: Arc<Supervisor>) {
    if let Err(error) = listen(NAME, || frame(&supervisor.get_status())).await {
        eprintln!("svc: read-only status unavailable: {error}");
    }
}

async fn listen(name: &str, snapshot: impl Fn() -> Vec<u8>) -> io::Result<()> {
    let mut server = create(name)?;
    loop {
        if server.connect().await.is_ok() {
            let data = snapshot();
            let _ = tokio::time::timeout(Duration::from_millis(500), server.write_all(&data)).await;
        }
        drop(server);
        // A reader can still own the previous instance while consuming the
        // frame. Never join another server's pipe or spin on a busy handle.
        let mut delay = Duration::from_millis(10);
        server = loop {
            match create(name) {
                Ok(next) => break next,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(1));
                }
                Err(e) => return Err(e),
            }
        };
    }
}

// Import just the wire client, without Slint or the native application's tests.
#[cfg(test)]
#[allow(dead_code)] // The production read() and its fixed addresses are unused here.
#[path = "../../native/src/service.rs"]
mod native_service;

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::windows::named_pipe::ClientOptions;

    #[test]
    fn service_output_matches_native_fixture() {
        let mut expected: serde_json::Value =
            serde_json::from_str(include_str!("../../native/fixtures/status-v1.json")).unwrap();
        expected["app_version"] = APP_VERSION.into();
        let mut status = expected["status"].clone();
        status["pid"] = 98765.into();
        status["total_logs_buffered"] = 6.into();
        status["binary_path"] = "C:/private/user".into();
        let projected = frame(&serde_json::from_value(status).unwrap());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&projected).unwrap(),
            expected
        );
    }

    #[tokio::test]
    async fn native_client_reads_fresh_snapshots_and_closes_each_pipe() {
        use native_service::{Capture, Failure, State};
        use std::cell::Cell;

        let name = format!(
            r"\\.\pipe\zapret2-native-test-{:032x}",
            rand::random::<u128>()
        );
        let sent = Cell::new(0u64);
        let snapshot = || {
            let n = sent.get() + 1;
            sent.set(n);
            let custom = n % 2 == 0;
            let status = serde_json::from_value(serde_json::json!({
                "state":"running", "capture_state":"ready", "uptime_secs":n,
                "active_strategy":"test-profile", "active_custom_args":custom,
                "pid":123, "binary_path":"private", "active_transport":"private",
                "total_logs_buffered":42, "last_engine_error":"private"
            }))
            .unwrap();
            let bytes = frame(&status);
            // The client accepts unknown legacy fields, so check the exact frame as well.
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                serde_json::json!({
                    "type":"welcome", "version":PROTOCOL_VERSION, "app_version":APP_VERSION,
                    "status": {
                        "state":"running", "capture_state":"ready", "uptime_secs":n,
                        "active_strategy":(!custom).then_some("test-profile"),
                        "active_custom_args":custom
                    }
                })
            );
            bytes
        };

        let reads = async {
            for n in 1..=4 {
                let reply = loop {
                    let address = name.clone();
                    // query() owns a current-thread runtime, just as in the native worker.
                    let result = tokio::task::spawn_blocking(move || {
                        native_service::read_test_pipe(&address)
                    })
                    .await
                    .unwrap();
                    match result {
                        // The single-instance listener may still be between connections.
                        Err(Failure::Absent | Failure::Busy) if n > 1 => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        other => break other.unwrap(),
                    }
                };
                assert_eq!(reply.app_version, APP_VERSION);
                assert!(matches!(reply.status.state, State::Running));
                assert!(matches!(reply.status.capture_state, Some(Capture::Ready)));
                assert_eq!(reply.status.uptime_secs, n);
                assert_eq!(reply.status.active_custom_args, n % 2 == 0);
                assert_eq!(
                    reply.status.active_strategy.as_deref(),
                    (n % 2 != 0).then_some("test-profile")
                );
            }
        };
        tokio::select! {
            biased; // Create the first instance before the client starts.
            result = listen(&name, snapshot) => panic!("listener stopped: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(5), reads) => result.unwrap(),
        }
        assert_eq!(sent.get(), 4);
        // Dropping listen and the last native reader must release the first-instance lock.
        drop(create(&name).unwrap());
    }

    #[tokio::test]
    async fn repeated_status_reads_survive_slow_close() {
        let name = format!(r"\\.\pipe\zapret2-repeat-test-{}", std::process::id());
        let address = name.clone();
        let task = tokio::spawn(async move { listen(&address, || b"ok\n".to_vec()).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            for _ in 0..4 {
                let mut reader = loop {
                    assert!(!task.is_finished());
                    if let Ok(client) = ClientOptions::new().write(false).open(&name) {
                        break BufReader::new(client);
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                };
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                assert_eq!(line, "ok\n");
                tokio::time::sleep(Duration::from_millis(30)).await;
                drop(reader);
            }
        })
        .await
        .unwrap();
        task.abort();
    }

    #[test]
    #[ignore = "250 child processes, 1000 isolated reads; run through cargo test"]
    fn native_status_stress() {
        let exe = std::env::current_exe().unwrap();
        let case = "status_pipe::tests::native_client_reads_fresh_snapshots_and_closes_each_pipe";
        for n in 1..=250 {
            let output = std::process::Command::new(&exe)
                .args(["--exact", case])
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
                "run {n}: {output:?}"
            );
            if n % 25 == 0 {
                println!("Completed {n}/250 runs, {} isolated reads", n * 4);
            }
        }
    }

    #[tokio::test]
    async fn status_is_outbound_only_and_omits_private_fields() {
        let name = format!(r"\\.\pipe\zapret2-status-test-{}", std::process::id());
        let mut server = create(&name).unwrap();
        assert!(create(&name).is_err());
        assert!(ClientOptions::new().open(&name).is_err());
        let client = ClientOptions::new().write(false).open(&name).unwrap();
        let status = serde_json::from_value(serde_json::json!({
            "state":"running", "pid": 12, "active_strategy":"private", "active_custom_args":true,
            "active_transport":null, "binary_path":"private", "uptime_secs":5, "total_logs_buffered":0
        })).unwrap();
        let data = frame(&status);
        server.connect().await.unwrap();
        server.write_all(&data).await.unwrap();
        drop(server);
        let mut reply = String::new();
        tokio::time::timeout(
            Duration::from_secs(2),
            BufReader::new(client).read_line(&mut reply),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(reply.as_bytes(), data);
        assert!(!reply.contains("private"));
        assert!(!reply.contains("binary_path"));
        assert!(reply.ends_with('\n'));
    }
}
