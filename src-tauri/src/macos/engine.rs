use super::pf::{remove_file, PacketFilter, PROXY_PORT};
use super::protocol::EngineStatus;
use super::strategy::Configuration;
use super::{RUNTIME_DIR, TPWS_PATH};
use crate::engine_api::Engine;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep, sleep_until, timeout, Instant};

const PROCESS_TIMEOUT: Duration = Duration::from_secs(3);
const RESTART_DELAY: Duration = Duration::from_secs(1);
const STABLE_RUN: Duration = Duration::from_secs(60);
const RESTART_ATTEMPTS: u8 = 3;
const LOG_CAPACITY: usize = 96;
const LOG_MAX_BYTES: usize = 512;
type Logs = Arc<Mutex<LogBuffer>>;
type Response = oneshot::Sender<Result<(), String>>;

#[derive(Default)]
struct LogBuffer {
    owner: Option<u32>,
    lines: VecDeque<String>,
}

pub(crate) struct MacEngine {
    requests: mpsc::Sender<Request>,
    status: Arc<Mutex<EngineStatus>>,
    logs: Logs,
}

enum Request {
    Start(Configuration, Response),
    Stop(Response),
}

struct Running {
    child: Child,
    config: Configuration,
    started: Instant,
    attempts_left: u8,
}

struct Restart {
    config: Configuration,
    at: Instant,
    attempts_left: u8,
}

enum Event {
    Request(Option<Request>),
    Exited(io::Result<ExitStatus>),
    Retry,
}

struct Supervisor {
    filter: PacketFilter,
    pid_file: PathBuf,
    host_list: PathBuf,
    status: Arc<Mutex<EngineStatus>>,
    logs: Logs,
    running: Option<Running>,
    restart: Option<Restart>,
}

impl MacEngine {
    pub(crate) async fn new() -> Result<Arc<Self>, String> {
        let runtime = Path::new(RUNTIME_DIR);
        check_root_owned(runtime, true)?;
        let status = Arc::new(Mutex::new(EngineStatus::default()));
        let logs = Arc::new(Mutex::new(LogBuffer::default()));
        let mut supervisor = Supervisor {
            filter: PacketFilter::new(runtime),
            pid_file: runtime.join("tpws.pid"),
            host_list: runtime.join("tpws-hosts.txt"),
            status: Arc::clone(&status),
            logs: Arc::clone(&logs),
            running: None,
            restart: None,
        };

        // launchd reaps leftover processes in the daemon's process group.
        // Recover the kernel rules and reference that can outlive the group.
        supervisor.shutdown().await?;
        let (requests, receiver) = mpsc::channel(8);
        tokio::spawn(supervisor.run(receiver));
        Ok(Arc::new(Self {
            requests,
            status,
            logs,
        }))
    }

    pub(crate) fn logs(&self, uid: u32) -> Vec<String> {
        let logs = self.logs.lock();
        if logs.owner == Some(uid) {
            logs.lines.iter().cloned().collect()
        } else {
            Vec::new()
        }
    }

    async fn send(&self, request: impl FnOnce(Response) -> Request) -> Result<(), String> {
        let (reply, result) = oneshot::channel();
        self.requests
            .send(request(reply))
            .await
            .map_err(|_| "The tpws supervisor is unavailable".to_string())?;
        result
            .await
            .map_err(|_| "The tpws supervisor stopped".to_string())?
    }
}

impl Engine for MacEngine {
    type Configuration = Configuration;
    type Status = EngineStatus;
    type Error = String;

    fn status(&self) -> Self::Status {
        self.status.lock().clone()
    }

    async fn start_engine(self: Arc<Self>, config: Self::Configuration) -> Result<(), Self::Error> {
        self.send(|reply| Request::Start(config, reply)).await
    }

    async fn stop_engine(&self) -> Result<(), Self::Error> {
        self.send(Request::Stop).await
    }
}

impl Supervisor {
    async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let event = if let Some(running) = &mut self.running {
                tokio::select! {
                    biased;
                    request = requests.recv() => Event::Request(request),
                    result = running.child.wait() => Event::Exited(result),
                }
            } else if let Some(restart) = &self.restart {
                tokio::select! {
                    biased;
                    request = requests.recv() => Event::Request(request),
                    () = sleep_until(restart.at) => Event::Retry,
                }
            } else {
                Event::Request(requests.recv().await)
            };

            match event {
                Event::Request(Some(Request::Start(config, reply))) => {
                    let result = self.start(config).await;
                    let _ = reply.send(result);
                }
                Event::Request(Some(Request::Stop(reply))) => {
                    let result = self.stop().await;
                    let _ = reply.send(result);
                }
                Event::Request(None) => {
                    let _ = self.stop().await;
                    return;
                }
                Event::Exited(result) => self.exited(result).await,
                Event::Retry => self.retry().await,
            }
        }
    }

    async fn start(&mut self, config: Configuration) -> Result<(), String> {
        self.stop().await?;
        *self.logs.lock() = LogBuffer {
            owner: Some(config.uid),
            lines: VecDeque::with_capacity(LOG_CAPACITY),
        };
        match self.launch(&config).await {
            Ok(child) => {
                self.set_running(child, config, RESTART_ATTEMPTS);
                Ok(())
            }
            Err(error) => {
                self.set_error(Some(&config), &error);
                Err(error)
            }
        }
    }

    async fn stop(&mut self) -> Result<(), String> {
        self.restart = None;
        let was_running = self.running.is_some();
        let result = self.shutdown().await;
        *self.status.lock() = EngineStatus {
            error: result.as_ref().err().cloned(),
            ..EngineStatus::default()
        };
        if let Err(error) = &result {
            self.log(error);
        } else if was_running {
            self.log("tpws stopped and PF anchor unloaded");
        }
        result
    }

    async fn shutdown(&mut self) -> Result<(), String> {
        let filter = self.filter.stop().await;
        let process = match self.running.take() {
            Some(mut running) => kill_child(&mut running.child).await,
            None => Ok(()),
        };
        combine([
            filter,
            process,
            remove_file(&self.pid_file),
            remove_file(&self.host_list),
        ])
    }

    async fn launch(&self, config: &Configuration) -> Result<Child, String> {
        let result = self.start_child(config).await;
        match result {
            Ok(child) => Ok(child),
            Err(error) => {
                let cleanup = combine([
                    self.filter.stop().await,
                    remove_file(&self.pid_file),
                    remove_file(&self.host_list),
                ]);
                Err(match cleanup {
                    Ok(()) => error,
                    Err(cleanup) => format!("{error}\n{cleanup}"),
                })
            }
        }
    }

    async fn start_child(&self, config: &Configuration) -> Result<Child, String> {
        if config.uid == 0 || config.domains.is_empty() {
            return Err("tpws needs a non-root console user and a nonempty domain list".into());
        }
        let binary = Path::new(TPWS_PATH);
        check_root_owned(binary.parent().expect("fixed tpws parent"), true)?;
        check_root_owned(binary, false)?;
        save_host_list(&self.host_list, &config.domains)?;

        let mut child = Command::new(binary)
            .env_clear()
            .current_dir(RUNTIME_DIR)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .arg("--user=root")
            .arg("--bind-addr=127.0.0.1")
            .arg(format!("--port={PROXY_PORT}"))
            .arg(format!("--pidfile={}", self.pid_file.display()))
            .arg(format!("--hostlist={}", self.host_list.display()))
            .arg("--debug=1")
            .args(config.strategy.args())
            .spawn()
            .map_err(|err| format!("Launch tpws: {err}"))?;

        tokio::spawn(capture_logs(
            child.stdout.take().expect("tpws stdout is piped"),
            Arc::clone(&self.logs),
            config.uid,
        ));
        tokio::spawn(capture_logs(
            child.stderr.take().expect("tpws stderr is piped"),
            Arc::clone(&self.logs),
            config.uid,
        ));

        // tpws writes its PID only after binding/listening and initialization.
        // A TCP probe alone could mistake some other listener for tpws.
        wait_until_ready(&mut child, &self.pid_file).await?;
        self.filter.start(config.uid).await?;
        if let Some(status) = child
            .try_wait()
            .map_err(|err| format!("Wait for tpws: {err}"))?
        {
            return Err(format!("tpws exited during startup with {status}"));
        }
        Ok(child)
    }

    fn set_running(&mut self, child: Child, config: Configuration, attempts_left: u8) {
        let strategy = config.strategy.id();
        self.log(&format!(
            "tpws ready with strategy {strategy}; PF anchor loaded"
        ));
        *self.status.lock() = EngineStatus {
            running: true,
            strategy: Some(strategy.into()),
            error: None,
        };
        self.running = Some(Running {
            child,
            config,
            started: Instant::now(),
            attempts_left,
        });
    }

    fn set_error(&self, config: Option<&Configuration>, error: &str) {
        self.log(error);
        *self.status.lock() = EngineStatus {
            running: false,
            strategy: config.map(|config| config.strategy.id().into()),
            error: Some(error.into()),
        };
    }

    async fn exited(&mut self, result: io::Result<ExitStatus>) {
        let Some(running) = self.running.take() else {
            return;
        };
        let Running {
            config,
            started,
            attempts_left,
            ..
        } = running;
        let error = match result {
            Ok(status) => format!("tpws exited with {status}"),
            Err(err) => format!("Wait for tpws: {err}"),
        };
        self.set_error(Some(&config), &error);
        let attempts = if started.elapsed() >= STABLE_RUN {
            RESTART_ATTEMPTS
        } else {
            attempts_left
        };
        self.schedule_restart(config, attempts);
        if let Err(error) = self.shutdown().await {
            self.set_error(None, &error);
        }
    }

    async fn retry(&mut self) {
        let Some(restart) = self.restart.take() else {
            return;
        };
        self.log("Restarting tpws after it exited");
        let remaining = restart.attempts_left - 1;
        let result = match self.shutdown().await {
            Ok(()) => self.launch(&restart.config).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(child) => self.set_running(child, restart.config, remaining),
            Err(error) => {
                self.set_error(Some(&restart.config), &error);
                self.schedule_restart(restart.config, remaining);
            }
        }
    }

    fn schedule_restart(&mut self, config: Configuration, attempts_left: u8) {
        if attempts_left == 0 {
            self.set_error(Some(&config), "tpws restart limit reached");
            return;
        }
        self.restart = Some(Restart {
            config,
            at: Instant::now() + RESTART_DELAY,
            attempts_left,
        });
    }

    fn log(&self, message: &str) {
        let _ = writeln!(io::stderr().lock(), "{message}");
        self.logs.lock().push(message.into());
    }
}

fn check_root_owned(path: &Path, directory: bool) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let correct_type = if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    if !correct_type || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(format!(
            "{} must be root-owned and writable only by root",
            path.display()
        ));
    }
    Ok(())
}

fn save_host_list(path: &Path, domains: &[String]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(path)
        .map_err(|err| format!("Create tpws host list: {err}"))?;
    for domain in domains {
        writeln!(file, "{domain}").map_err(|err| format!("Write tpws host list: {err}"))?;
    }
    Ok(())
}

async fn wait_until_ready(child: &mut Child, pid_file: &Path) -> Result<(), String> {
    let expected = child.id().ok_or("tpws has already exited")?;
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| format!("Wait for tpws: {err}"))?
        {
            return Err(format!("tpws exited before it was ready with {status}"));
        }
        match fs::read_to_string(pid_file) {
            Ok(content) if content.trim().parse::<u32>() == Ok(expected) => return Ok(()),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("Read tpws PID file: {err}")),
        }
        if Instant::now() >= deadline {
            return Err("tpws did not start listening in time".into());
        }
        sleep(Duration::from_millis(25)).await;
    }
}

async fn kill_child(child: &mut Child) -> Result<(), String> {
    timeout(PROCESS_TIMEOUT, child.kill())
        .await
        .map_err(|_| "Timed out waiting for tpws to stop".to_string())?
        .map_err(|err| format!("Stop tpws: {err}"))
}

fn combine<const N: usize>(results: [Result<(), String>; N]) -> Result<(), String> {
    let errors: Vec<_> = results.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

async fn capture_logs(mut source: impl AsyncRead + Unpin, logs: Logs, uid: u32) {
    let mut chunk = [0u8; 1024];
    let mut line = Vec::with_capacity(LOG_MAX_BYTES);
    while let Ok(count @ 1..) = source.read(&mut chunk).await {
        for byte in &chunk[..count] {
            if *byte == b'\n' {
                record_tpws_line(&logs, &mut line, uid);
            } else if !byte.is_ascii_control() && line.len() < LOG_MAX_BYTES {
                line.push(*byte);
            }
        }
    }
    record_tpws_line(&logs, &mut line, uid);
}

fn record_tpws_line(logs: &Logs, line: &mut Vec<u8>, uid: u32) {
    if !line.is_empty() {
        let mut logs = logs.lock();
        if logs.owner == Some(uid) {
            logs.push(String::from_utf8_lossy(line).into_owned());
        }
        line.clear();
    }
}

impl LogBuffer {
    fn push(&mut self, message: String) {
        if self.lines.len() == LOG_CAPACITY {
            self.lines.pop_front();
        }
        self.lines.push_back(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn readiness_requires_the_live_child_pid() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("tpws.pid");
        let mut child = Command::new("/bin/sleep")
            .arg("10")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        fs::write(&pid_file, child.id().unwrap().to_string()).unwrap();
        assert!(wait_until_ready(&mut child, &pid_file).await.is_ok());
        kill_child(&mut child).await.unwrap();
        assert!(wait_until_ready(&mut child, &pid_file).await.is_err());
    }

    #[tokio::test]
    async fn tpws_logs_are_bounded_and_strip_control_bytes() {
        let logs = Arc::new(Mutex::new(LogBuffer {
            owner: Some(501),
            ..LogBuffer::default()
        }));
        let mut input = "message\n".repeat(LOG_CAPACITY).into_bytes();
        input.extend_from_slice(b"last\x00 message\r\n");
        input.extend(std::iter::repeat_n(b'x', LOG_MAX_BYTES * 2));
        capture_logs(input.as_slice(), Arc::clone(&logs), 501).await;
        capture_logs("other user\n".as_bytes(), Arc::clone(&logs), 502).await;
        let logs = logs.lock();
        assert_eq!(logs.lines.len(), LOG_CAPACITY);
        assert_eq!(logs.lines[LOG_CAPACITY - 2], "last message");
        assert_eq!(logs.lines[LOG_CAPACITY - 1].len(), LOG_MAX_BYTES);
    }
}
