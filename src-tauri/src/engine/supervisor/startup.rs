use crate::platform::process::SupervisedProcess;
use tokio::io::BufReader;
use tokio::process::{Child, ChildStderr, ChildStdout};

pub(super) struct Launch {
    pub child: Child,
    pub pid: u32,
    pub stdout: Option<BufReader<ChildStdout>>,
    pub stderr: Option<BufReader<ChildStderr>>,
}

impl From<SupervisedProcess> for Launch {
    fn from(process: SupervisedProcess) -> Self {
        Self {
            child: process.child,
            pid: process.pid,
            stdout: process.stdout.map(BufReader::new),
            stderr: process.stderr.map(BufReader::new),
        }
    }
}

#[cfg(windows)]
use {crate::platform::process::ProcessError, std::time::Duration, tokio::io::AsyncBufReadExt};

#[cfg(windows)]
impl Launch {
    // CreateProcess can succeed even if the loader then aborts. Peek without
    // consuming the first log bytes. EOF can precede the process exit signal;
    // in that case keep waiting for the status, within the same deadline.
    async fn dll_init_failed(&mut self) -> bool {
        const STATUS_DLL_INIT_FAILED: u32 = 0xC0000142;
        let (Some(out), Some(err)) = (&mut self.stdout, &mut self.stderr) else {
            return false;
        };
        async fn output(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) {
            if !reader.fill_buf().await.is_ok_and(|bytes| !bytes.is_empty()) {
                std::future::pending::<()>().await;
            }
        }
        tokio::select! {
            biased;
            _ = output(out) => false,
            _ = output(err) => false,
            status = self.child.wait() => {
                status.ok().and_then(|s| s.code()).map(|c| c as u32) == Some(STATUS_DLL_INIT_FAILED)
            }
            _ = tokio::time::sleep(Duration::from_millis(500)) => false,
        }
    }

    /// A loader failure happens before the engine opens its driver. Retry the
    /// exact launch once, under the lifecycle lock, without driver cleanup.
    pub(super) async fn initialize(
        mut self,
        retry: impl FnOnce() -> Result<Self, ProcessError>,
        log: impl Fn(&str),
    ) -> Result<Self, ProcessError> {
        if !self.dll_init_failed().await {
            return Ok(self);
        }
        log(&format!("Engine PID {}: DLL initialization failed (0xC0000142); retrying once", self.pid));
        drop(self);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut second = retry()?;
        if second.dll_init_failed().await {
            log(&format!("Engine PID {}: DLL initialization failed again (0xC0000142)", second.pid));
            return Err(ProcessError::DllInitFailed);
        }
        Ok(second)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::process::Stdio;

    // Real Windows process handles and pipes, no driver or network. cmd's
    // signed exit code -1073741502 is the same DWORD as 0xC0000142.
    fn launch(command: &str) -> Launch {
        let mut child = tokio::process::Command::new(crate::platform::system32("cmd.exe"))
            .args(["/d", "/q", "/c", command])
            .creation_flags(0x08000000)
            .kill_on_drop(true)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().unwrap();
        Launch {
            pid: child.id().unwrap(),
            stdout: child.stdout.take().map(BufReader::new),
            stderr: child.stderr.take().map(BufReader::new),
            child,
        }
    }

    #[tokio::test]
    async fn dll_failure_retries_once_and_preserves_output() {
        let first = launch("exit /b -1073741502");
        let mut result = first.initialize(|| Ok(launch("echo first&echo second 1>&2")), |_| {}).await.unwrap();
        let mut line = String::new();
        result.stdout.as_mut().unwrap().read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), "first");
        line.clear();
        result.stderr.as_mut().unwrap().read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), "second");
        assert!(result.child.wait().await.unwrap().success());
    }

    #[tokio::test]
    async fn repeated_dll_failure_is_terminal() {
        let result = launch("exit /b -1073741502")
            .initialize(|| Ok(launch("exit /b -1073741502")), |_| {}).await;
        assert!(matches!(result, Err(ProcessError::DllInitFailed)));
    }

    #[tokio::test]
    async fn superseded_retry_cannot_return_the_failed_child() {
        let result = launch("exit /b -1073741502")
            .initialize(|| Err(ProcessError::LaunchSuperseded), |_| {}).await;
        assert!(matches!(result, Err(ProcessError::LaunchSuperseded)));
    }

    #[tokio::test]
    async fn other_exits_still_reach_the_monitor_without_retry() {
        for code in [0, 10, 177, 17] {
            let mut result = launch(&format!("exit /b {code}"))
                .initialize(|| panic!("unexpected retry"), |_| {}).await.unwrap();
            assert_eq!(result.child.wait().await.unwrap().code(), Some(code));
        }
    }
}
