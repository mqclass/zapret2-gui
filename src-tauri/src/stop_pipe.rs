//! Experimental stop-only pipe. Both the build feature and the CLI flag are required.
#[path = "../../native/src/control.rs"]
mod wire;

use crate::{
    engine::Supervisor,
    status_pipe::{projection, secure_pipe},
};
use std::{
    io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::time::timeout;
use wire::{Outcome, Request, Response, Ticket};

struct Offer {
    ticket: Ticket,
    target: (u64, u64),
    issued: Instant,
}

impl Offer {
    fn redeem(self, ticket: Ticket) -> Option<(u64, u64)> {
        (self.ticket == ticket && self.issued.elapsed() < Duration::from_secs(30))
            .then_some(self.target)
    }
}

pub async fn serve(supervisor: Arc<Supervisor>, shutdown: tokio::sync::oneshot::Receiver<()>) {
    let Ok(exe) = wire::own_image() else {
        return;
    };
    if let Err(error) = listen(
        wire::NAME,
        &exe.with_file_name("nezapretka-native.exe"),
        &supervisor,
        shutdown,
    )
    .await
    {
        eprintln!("svc: native stop unavailable: {error}");
    }
}

async fn listen(
    name: &str,
    client: &Path,
    supervisor: &Supervisor,
    mut shutdown: tokio::sync::oneshot::Receiver<()>,
) -> io::Result<()> {
    // FILE_GENERIC_READ | FILE_WRITE_DATA, restricted to the service account.
    let create = || {
        secure_pipe(name, ServerOptions::new().max_instances(1), |sid| {
            format!("D:P(A;;0x12008b;;;{sid})")
        })
    };
    let mut server = create()?;
    let mut offer = None;
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            result = server.connect() => if let Err(e) = result {
                if !matches!(e.raw_os_error(), Some(109 | 232 | 233)) { return Err(e); }
            },
        }
        if wire::verify(&server, wire::Peer::Client, client).is_ok() {
            let _ = exchange(&mut server, supervisor, &mut offer).await;
        }
        // A fresh handle also discards any buffered EOF or partial read from
        // the previous client. Never join a different server's instance.
        drop(server);
        let mut delay = Duration::from_millis(5);
        server = loop {
            match create() {
                Ok(next) => break next,
                Err(e)
                    if e.kind() == io::ErrorKind::PermissionDenied
                        || e.raw_os_error() == Some(231) =>
                {
                    tokio::select! {
                        _ = &mut shutdown => return Ok(()),
                        _ = tokio::time::sleep(delay) => (),
                    }
                    delay = (delay * 2).min(Duration::from_secs(1));
                }
                Err(e) => return Err(e),
            }
        };
    }
}

async fn exchange(
    server: &mut NamedPipeServer,
    supervisor: &Supervisor,
    offer: &mut Option<Offer>,
) -> io::Result<()> {
    let mut line = Vec::new();
    timeout(
        Duration::from_secs(1),
        BufReader::new((&mut *server).take(512)).read_until(b'\n', &mut line),
    )
    .await??;
    if !line.ends_with(b"\n") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let request: Request = serde_json::from_slice(&line)?;
    // No peer-controlled timeout or cancellation once a stop is committed.
    let previous = offer.take();
    let outcome = match request {
        Request::Inspect {} => Outcome::Snapshot,
        Request::Stop { ticket } => match previous.and_then(|o| o.redeem(ticket)) {
            None => Outcome::Changed,
            Some(target) => match supervisor.stop_native(target).await {
                Ok(true) => Outcome::Stopped,
                Ok(false) => Outcome::Changed,
                Err(_) => Outcome::Failed,
            },
        },
    };
    let (status, target) = supervisor.native_snapshot();
    if outcome == Outcome::Snapshot {
        *offer = target.map(|target| Offer {
            ticket: rand::random(),
            target,
            issued: Instant::now(),
        });
    }
    let mut data = serde_json::to_vec(&Response {
        outcome,
        ticket: offer.as_ref().map(|o| o.ticket),
        snapshot: projection(&status),
    })?;
    data.push(b'\n');
    timeout(Duration::from_secs(1), server.write_all(&data)).await??;
    // DisconnectNamedPipe discards unread data. Allow the reader to close first.
    let _ = timeout(Duration::from_secs(1), server.read_u8()).await;
    Ok(())
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../native/src/guarded.rs"]
mod guarded;
#[cfg(test)]
use wire as control;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../native/src/service.rs"]
mod service;

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::process::Command;

    #[test]
    fn expired_offer_is_rejected() {
        let old = Offer {
            ticket: [1; 16],
            target: (2, 3),
            issued: Instant::now() - Duration::from_secs(31),
        };
        assert_eq!(old.redeem([1; 16]), None);
    }

    #[tokio::test]
    async fn both_ends_require_the_expected_image() {
        let name = format!(r"\\.\pipe\labs-peer-test-{:032x}", rand::random::<u128>());
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&name)
            .unwrap();
        let exe = wire::own_image().unwrap();
        let other = exe.with_file_name("not-the-installed-client.exe");
        let client = wire::connect(&name, &exe).unwrap();
        server.connect().await.unwrap();
        assert!(wire::verify(&server, wire::Peer::Client, &exe).is_ok());
        assert!(wire::verify(&server, wire::Peer::Client, &other).is_err());
        assert!(wire::verify(&client, wire::Peer::Service, &other).is_err());
    }

    // Parent = client. Host = real Supervisor in a disposable profile. Child =
    // idle test process assigned to the host's job. No live pipes or drivers.
    #[tokio::test]
    async fn isolated_stop() {
        const TEST: &str = "stop_pipe::tests::isolated_stop";
        const HOST: &str = "LABS_TEST_STOP_HOST";
        const IDLE: &str = "LABS_TEST_STOP_IDLE";
        let exe = wire::own_image().unwrap();
        let mut command = Command::new(&exe);
        command
            .args(["--exact", TEST, "--nocapture"])
            .kill_on_drop(true)
            .creation_flags(0x08000000);
        if std::env::var_os(IDLE).is_some() {
            tokio::time::sleep(Duration::from_secs(30)).await;
            return;
        }
        let host = std::env::var(HOST).ok();
        let id = host
            .as_ref()
            .map(|s| s.parse::<u128>().unwrap())
            .unwrap_or_else(rand::random);
        let name = format!(r"\\.\pipe\labs-stop-test-{id:032x}");
        let root = std::env::temp_dir().join(format!("labs-stop-test-{id:032x}"));
        if host.is_some() {
            assert_eq!(std::env::var_os("LOCALAPPDATA").unwrap(), root);
            let supervisor = Supervisor::new().unwrap();
            assert!(supervisor.native_snapshot().1.is_none());
            supervisor.attach_native_test_child(command.env(IDLE, "1").spawn().unwrap());
            assert!(!supervisor.stop_native((41, 7)).await.unwrap());
            assert!(!supervisor.stop_native((42, 6)).await.unwrap());
            assert_eq!(supervisor.native_snapshot().1, Some((42, 7)));
            let (send, receive) = tokio::sync::oneshot::channel();
            let done = async {
                while supervisor.native_snapshot().0.pid.is_some() {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                let _ = send.send(());
            };
            let (result, ()) = timeout(Duration::from_secs(15), async {
                tokio::join!(listen(&name, &exe, &supervisor, receive), done)
            })
            .await
            .unwrap();
            result.unwrap();
            assert!(supervisor.native_snapshot().1.is_none());
            return;
        }
        std::fs::create_dir(&root).unwrap();
        let mut server = command
            .env(HOST, id.to_string())
            .env("LOCALAPPDATA", &root)
            .env("APPDATA", &root)
            .spawn()
            .unwrap();
        let inspect = || guarded::exchange(&name, &exe, Request::Inspect {});
        let first = timeout(Duration::from_secs(8), async {
            loop {
                match inspect().await {
                    Err(service::Failure::Absent) => {
                        assert!(server.try_wait().unwrap().is_none());
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    reply => break reply.unwrap(),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            first.snapshot.status.active_strategy.as_deref(),
            Some("test-preset")
        );
        let ticket = first.ticket.unwrap();
        let next = inspect().await.unwrap();
        assert_ne!(next.ticket, Some(ticket));
        let stop = |ticket| guarded::exchange(&name, &exe, Request::Stop { ticket });
        assert_eq!(stop(ticket).await.unwrap().outcome, Outcome::Changed);
        assert_eq!(
            stop(next.ticket.unwrap()).await.unwrap().outcome,
            Outcome::Changed
        );
        let latest = inspect().await.unwrap();
        let result = stop(latest.ticket.unwrap()).await.unwrap();
        assert_eq!(result.outcome, Outcome::Stopped);
        assert!(matches!(
            result.snapshot.status.state,
            service::State::Stopped
        ));
        assert!(timeout(Duration::from_secs(5), server.wait())
            .await
            .unwrap()
            .unwrap()
            .success());
        std::fs::remove_dir_all(root).unwrap();
    }
}
