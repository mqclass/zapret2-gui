use super::{engine::MacEngine, protocol, strategy, RUNTIME_DIR, SOCKET_PATH};
use crate::engine_api::Engine;
use protocol::{Command, Reply, Request, PROTOCOL_VERSION};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{
    chown, DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt,
};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::{interval, sleep, timeout, Instant};

const FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CLIENTS: usize = 16;

pub(crate) async fn run() -> Result<(), Box<dyn std::error::Error>> {
    if unsafe { libc::geteuid() } != 0 {
        return Err("Launch the macOS helper through its system LaunchDaemon".into());
    }
    let cleanup = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--cleanup" => true,
        _ => return Err("Usage: zapret2-svc [--cleanup]".into()),
    };
    let _lease = acquire_daemon_lease(cleanup).await?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let engine = MacEngine::new().await?;
    remove_socket()?;
    if cleanup {
        engine.stop_engine().await?;
        return Ok(());
    }

    let listener = UnixListener::bind(SOCKET_PATH)?;
    let _socket = SocketGuard;
    let mut socket_uid = None;
    let mut session_check = interval(Duration::from_secs(1));
    let mut clients = JoinSet::new();
    let service = Arc::new(Service {
        engine,
        owner: Mutex::new(None),
        closing: AtomicBool::new(false),
    });
    update_session(&service, &mut socket_uid).await?;

    let result = loop {
        tokio::select! {
            biased;
            _ = terminate.recv() => break Ok(()),
            _ = interrupt.recv() => break Ok(()),
            _ = session_check.tick() => {
                if let Err(error) = update_session(&service, &mut socket_uid).await {
                    break Err(error);
                }
            }
            _ = clients.join_next(), if !clients.is_empty() => {}
            accepted = listener.accept(), if clients.len() < MAX_CLIENTS => {
                match accepted {
                    Ok((stream, _)) => {
                        clients.spawn(Arc::clone(&service).serve(stream));
                    }
                    Err(err) => break Err(err),
                }
            }
        }
    };
    service.closing.store(true, Ordering::Release);
    drop(listener);
    {
        let _lock = service.owner.lock().await;
        service.engine.stop_engine().await?;
    }
    result?;
    Ok(())
}

async fn acquire_daemon_lease(wait: bool) -> io::Result<File> {
    let runtime = Path::new(RUNTIME_DIR);
    match fs::DirBuilder::new().mode(0o755).create(runtime) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(runtime)?;
    if !metadata.is_dir() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe helper runtime directory",
        ));
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(runtime.join("helper.lock"))?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid helper lock file",
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(22);
    loop {
        // The file owns the descriptor for the entire service or cleanup run.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(lock);
        }
        let error = io::Error::last_os_error();
        if !wait || error.kind() != io::ErrorKind::WouldBlock || Instant::now() >= deadline {
            return Err(error);
        }
        sleep(Duration::from_millis(100)).await;
    }
}

struct SocketGuard;

impl Drop for SocketGuard {
    fn drop(&mut self) {
        if let Err(error) = remove_socket() {
            eprintln!("Could not remove control socket: {error}");
        }
    }
}

fn remove_socket() -> io::Result<()> {
    match fs::symlink_metadata(SOCKET_PATH) {
        Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(SOCKET_PATH),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unexpected file at control socket path",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn console_uid() -> io::Result<Option<u32>> {
    let uid = fs::metadata("/dev/console")?.uid();
    Ok((uid >= 500).then_some(uid))
}

async fn update_session(service: &Service, socket_uid: &mut Option<Option<u32>>) -> io::Result<()> {
    let console = console_uid()?;
    if *socket_uid != Some(console) {
        fs::set_permissions(SOCKET_PATH, fs::Permissions::from_mode(0o600))?;
        chown(SOCKET_PATH, Some(console.unwrap_or(0)), Some(0))?;
        *socket_uid = Some(console);
    }
    let mut owner = service.owner.lock().await;
    if owner.is_some() && *owner != console {
        match service.engine.stop_engine().await {
            Ok(()) => *owner = None,
            Err(error) => eprintln!("Could not stop tpws after console user changed: {error}"),
        }
    }
    Ok(())
}

struct Service {
    engine: Arc<MacEngine>,
    owner: Mutex<Option<u32>>,
    closing: AtomicBool,
}

impl Service {
    async fn serve(self: Arc<Self>, mut stream: UnixStream) {
        let Ok(credentials) = stream.peer_cred() else {
            return;
        };
        let uid = credentials.uid();
        if console_uid().ok().flatten() != Some(uid) {
            return;
        }
        let Ok(Ok(request)) = timeout(FRAME_TIMEOUT, protocol::read::<Request>(&mut stream)).await
        else {
            return;
        };
        let reply = self
            .dispatch(uid, request)
            .await
            .unwrap_or_else(|error| Reply::Error { error });
        let _ = timeout(FRAME_TIMEOUT, protocol::write(&mut stream, &reply)).await;
    }

    async fn dispatch(&self, uid: u32, request: Request) -> Result<Reply, String> {
        if request.version != PROTOCOL_VERSION {
            return Err("Incompatible helper protocol. Reinstall the helper from this app".into());
        }
        let mut owner = self.owner.lock().await;
        if self.closing.load(Ordering::Acquire)
            || console_uid().map_err(|error| error.to_string())? != Some(uid)
        {
            return Err("Control is restricted to the current console user".into());
        }
        if owner.is_some_and(|previous| previous != uid) {
            self.engine.stop_engine().await?;
            *owner = None;
        }
        match request.command {
            Command::Status => Ok(Reply::Status {
                status: self.engine.status(),
                version: env!("CARGO_PKG_VERSION").into(),
            }),
            Command::Logs => Ok(Reply::Logs {
                lines: if *owner == Some(uid) {
                    self.engine.logs(uid)
                } else {
                    Vec::new()
                },
            }),
            Command::Start { strategy, contents } => {
                let config = strategy::Configuration {
                    strategy: strategy::Strategy::parse(&strategy)?,
                    domains: strategy::parse_domains(&contents)?,
                    uid,
                };
                *owner = Some(uid);
                Arc::clone(&self.engine).start_engine(config).await?;
                Ok(Reply::Done)
            }
            Command::Stop => {
                self.engine.stop_engine().await?;
                Ok(Reply::Done)
            }
        }
    }
}
