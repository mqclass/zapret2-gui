use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::process::Command;
use tokio::time::{sleep, timeout, Instant};

pub(super) const PROXY_PORT: u16 = 988;
const PFCTL: &str = "/sbin/pfctl";
const ANCHOR: &str = "com.apple/com.zapret2gui";
const ATTACHMENT: &str = "com.apple/*";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct PacketFilter {
    rules_file: PathBuf,
    reference_file: PathBuf,
}

impl PacketFilter {
    pub(super) fn new(runtime_dir: &Path) -> Self {
        Self {
            rules_file: runtime_dir.join("anchor.conf"),
            reference_file: runtime_dir.join("pf-reference"),
        }
    }

    pub(super) async fn start(&self, uid: u32) -> Result<(), String> {
        let rules = rules(uid)?;
        for (modifier, keyword) in [("rules", "anchor"), ("nat", "rdr-anchor")] {
            let output = checked(pfctl().args(["-s", modifier])).await?;
            let rules = String::from_utf8_lossy(&output.stdout);
            if !has_attachment(&rules, keyword) {
                return Err(format!(
                    "The live PF ruleset is missing {keyword} \"{ATTACHMENT}\""
                ));
            }
        }

        // Before any live change, leave a marker so the next launch can undo it.
        use std::io::Write;
        let mut file = private_file(&self.rules_file)?;
        file.write_all(rules.as_bytes())
            .map_err(|err| format!("Write PF rules: {err}"))?;
        drop(file);

        checked(pfctl().args(["-a", ANCHOR, "-nf"]).arg(&self.rules_file)).await?;
        self.acquire_reference().await?;
        checked(pfctl().args(["-a", ANCHOR, "-f"]).arg(&self.rules_file)).await?;
        Ok(())
    }

    pub(super) async fn stop(&self) -> Result<(), String> {
        // Acquire this lock before cleanup. A pfctl -E already started by a
        // crashed daemon can finish recording its token before we inspect it.
        let reference = match File::open(&self.reference_file) {
            Ok(file) => {
                lock_reference(&file).await?;
                Some(file)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("Read PF reference: {err}")),
        };

        let marker_exists = self
            .rules_file
            .try_exists()
            .map_err(|err| format!("Inspect PF recovery marker: {err}"))?;
        if marker_exists || reference.is_some() {
            // Replacing only our ruleset avoids the global state flush that
            // pfctl -F all / -F states would perform even with an anchor.
            checked(pfctl().args(["-a", ANCHOR, "-f", "/dev/null"])).await?;
        }

        if let Some(mut file) = reference {
            use std::io::Read;
            let mut output = String::new();
            file.read_to_string(&mut output)
                .map_err(|err| format!("Read PF reference: {err}"))?;
            if let Some(token) = enable_token(&output) {
                let release = run(pfctl().arg("-X").arg(token.to_string())).await?;
                let message = String::from_utf8_lossy(&release.stderr);
                if !release.status.success()
                    && !message.contains("pf: token invalid")
                    && !message.contains("pf not enabled")
                {
                    return Err(format!("Release PF reference: {}", message.trim()));
                }
            } else if output.lines().any(|line| line.starts_with("Token")) {
                return Err("Cannot parse the recorded PF enable reference".into());
            }
            remove_file(&self.reference_file)?;
        }

        remove_file(&self.rules_file)
    }

    async fn acquire_reference(&self) -> Result<(), String> {
        let journal = private_file(&self.reference_file)?;
        lock_reference(&journal).await?;
        let stdout = journal
            .try_clone()
            .map_err(|err| format!("Open PF reference journal: {err}"))?;
        let stderr = journal
            .try_clone()
            .map_err(|err| format!("Open PF reference journal: {err}"))?;

        let mut enable = pfctl();
        // Keep this short, journaled operation alive on daemon death. Its
        // duplicated stdout/stderr keep the lock held until the token is saved.
        enable.process_group(0);
        enable.arg("-E").stdout(stdout).stderr(stderr);
        let status = timeout(COMMAND_TIMEOUT, enable.status())
            .await
            .map_err(|_| "pfctl -E timed out".to_string())?
            .map_err(|err| format!("Execute pfctl -E: {err}"))?;
        let result = fs::read_to_string(&self.reference_file)
            .map_err(|err| format!("Read PF reference journal: {err}"))?;
        if !status.success() || enable_token(&result).is_none() {
            return Err(format!("Enable PF: {}", result.trim()));
        }
        Ok(())
    }
}

fn private_file(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|err| format!("Create {}: {err}", path.display()))
}

async fn lock_reference(file: &File) -> Result<(), String> {
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        // SAFETY: `file` owns the descriptor for the duration of the call.
        let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if locked == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::WouldBlock || Instant::now() >= deadline {
            return Err(format!("Lock PF reference journal: {err}"));
        }
        sleep(Duration::from_millis(25)).await;
    }
}

pub(super) fn remove_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Remove {}: {err}", path.display())),
    }
}

fn pfctl() -> Command {
    let mut command = Command::new(PFCTL);
    command.env_clear().stdin(Stdio::null()).kill_on_drop(true);
    command
}

async fn run(command: &mut Command) -> Result<Output, String> {
    timeout(COMMAND_TIMEOUT, command.output())
        .await
        .map_err(|_| "pfctl timed out".to_string())?
        .map_err(|err| format!("Execute pfctl: {err}"))
}

async fn checked(command: &mut Command) -> Result<Output, String> {
    let output = run(command).await?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(format!(
            "pfctl exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn enable_token(output: &str) -> Option<u64> {
    output.lines().find_map(|line| {
        let (name, token) = line.split_once(':')?;
        if name.trim() != "Token" {
            return None;
        }
        token.trim().parse::<u64>().ok().filter(|token| *token != 0)
    })
}

fn has_attachment(output: &str, keyword: &str) -> bool {
    output.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next() == Some(keyword)
            && words.next().map(|word| word.trim_matches('"')) == Some(ATTACHMENT)
            && words.next().is_none_or(|word| word == "all")
    })
}

fn rules(uid: u32) -> Result<String, String> {
    if uid == 0 {
        return Err("Cannot redirect the root user's traffic".into());
    }
    // Match the console UID only. tpws must stay root for DIOCNATLOOK on
    // macOS, so its outbound sockets can never match this route-to rule.
    // (self) tracks the Mac's interface addresses as they change and keeps
    // connections to HTTP(S) services on this Mac outside the proxy.
    Ok(format!(
        "rdr on lo0 inet proto tcp from !127.0.0.0/8 to !(self) port {{80,443}} -> 127.0.0.1 port {PROXY_PORT}\n\
         pass out on !lo0 route-to (lo0 127.0.0.1) inet proto tcp from !127.0.0.0/8 to !(self) port {{80,443}} user {uid}\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn redirect_rules_are_scoped_to_local_nonroot_tcp() {
        let output = rules(501).unwrap();
        assert_eq!(output.lines().count(), 2);
        assert!(output.contains("rdr on lo0 inet proto tcp"));
        assert!(output.contains("route-to (lo0 127.0.0.1)"));
        assert!(output.contains("-> 127.0.0.1 port 988"));
        assert!(output.contains("port {80,443} user 501"));
        assert!(output.lines().all(|line| line.contains("to !(self)")));
        assert!(rules(0).is_err());
    }

    #[test]
    fn generated_anchor_passes_native_pf_syntax_check() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(rules(501).unwrap().as_bytes()).unwrap();
        let output = std::process::Command::new(PFCTL)
            .args(["-a", ANCHOR, "-nf"])
            .arg(file.path())
            .output()
            .expect("run native pfctl");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn validates_live_hook_and_own_reference() {
        assert!(has_attachment("anchor \"com.apple/*\" all\n", "anchor"));
        assert!(has_attachment(
            "rdr-anchor \"com.apple/*\" all\n",
            "rdr-anchor"
        ));
        assert!(!has_attachment(
            "rdr-anchor \"com.apple/*\" all\n",
            "anchor"
        ));
        assert!(!has_attachment("anchor \"com.apple/*\" on en2", "anchor"));
        assert_eq!(
            enable_token("pf enabled\nToken : 18446744073709551615\n"),
            Some(u64::MAX)
        );
        assert_eq!(enable_token("token invalid\nToken : 0\n"), None);
        assert_eq!(enable_token("Token : 12; -d\n"), None);
    }
}
