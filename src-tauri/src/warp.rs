//! System WARP is managed by Cloudflare's installed client, independently
//! of engine presets. Only a verified trace can show a working tunnel.
use std::{path::PathBuf, time::Duration};
use tokio::{process::Command, time::timeout};

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action { Status, Connect, Disconnect }

#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State { Missing, Disconnected, Pending, Connected, Unverified, DnsOnly, Unknown, Conflict, Unchecked }

#[cfg(windows)]
fn executable() -> Result<PathBuf, String> {
    use windows::Win32::UI::Shell::{SHGetFolderPathW, CSIDL_PROGRAM_FILES};
    // The GUI may run elevated. Never search PATH or the working directory.
    let mut path = [0u16; 260];
    unsafe { SHGetFolderPathW(None, CSIDL_PROGRAM_FILES as i32, None, 0, &mut path) }
        .map_err(|e| e.to_string())?;
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    Ok(PathBuf::from(String::from_utf16_lossy(&path[..end]))
        .join(r"Cloudflare\Cloudflare WARP\warp-cli.exe"))
}

#[cfg(not(windows))]
fn executable() -> Result<PathBuf, String> { Ok(PathBuf::from("/usr/bin/warp-cli")) }

async fn cli(path: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(path);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command.args(args).kill_on_drop(true).env("NO_COLOR", "1").env("LC_ALL", "C")
        .stdin(std::process::Stdio::null());
    let output = timeout(Duration::from_secs(6), command.output()).await
        .map_err(|_| "warp-cli: timeout".to_string())?.map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let message = if err.trim().is_empty() { &text } else { err.trim() };
        return Err(format!("warp-cli ({}): {}", output.status, message.chars().take(300).collect::<String>()));
    }
    Ok(text)
}

fn parse_status(text: &str) -> State {
    let line = text.lines().find(|s| s.trim().starts_with("Status update:"))
        .unwrap_or_else(|| text.lines().next().unwrap_or_default());
    let value = line.trim().trim_start_matches("Status update:").trim();
    match value.split_whitespace().next() {
        Some("Connected") => State::Unverified,
        Some("Disconnected") => State::Disconnected,
        Some("Connecting" | "Disconnecting" | "Reconnecting" | "Initializing") => State::Pending,
        _ => State::Unknown,
    }
}

fn trace_state(text: &str) -> State {
    match text.lines().find_map(|line| line.strip_prefix("warp=")) {
        Some("on" | "plus") => State::Connected,
        Some("off") => State::DnsOnly,
        _ => State::Unverified,
    }
}

async fn verify() -> Result<State, reqwest::Error> {
    let response = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none()).build()?
        .get("https://www.cloudflare.com/cdn-cgi/trace").send().await?.error_for_status()?;
    Ok(trace_state(&response.text().await?))
}

#[cfg(windows)]
fn connect_guard(routes: Option<Vec<u32>>) -> Option<State> {
    match routes {
        None => Some(State::Unchecked),
        Some(indices) if !indices.is_empty() => Some(State::Conflict),
        Some(_) => None,
    }
}

#[tauri::command]
pub async fn warp_client(action: Action) -> Result<State, String> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let path = executable()?;
    if !path.is_file() { return Ok(State::Missing); }
    match action {
        Action::Connect => {
            // A VPN can appear after the card rendered. Check again under the
            // command lock; never disconnect somebody else's tunnel for them.
            #[cfg(windows)]
            if let Some(blocked) = connect_guard(crate::network::tunnel::routes()) {
                return Ok(blocked);
            }
            cli(&path, &["connect"]).await?;
        }
        Action::Disconnect => { cli(&path, &["disconnect"]).await?; }
        Action::Status => {}
    }
    for attempt in 0..=6 {
        let status = parse_status(&cli(&path, &["status"]).await?);
        let waiting = match action {
            Action::Connect => matches!(status, State::Disconnected | State::Pending),
            Action::Disconnect => matches!(status, State::Unverified | State::Pending),
            Action::Status => false,
        };
        if waiting && attempt < 6 {
            tokio::time::sleep(Duration::from_millis(650)).await;
            continue;
        }
        if status == State::Unverified { return Ok(verify().await.unwrap_or(State::Unverified)); }
        #[cfg(windows)]
        if status == State::Disconnected {
            return Ok(connect_guard(crate::network::tunnel::routes()).unwrap_or(status));
        }
        return Ok(status);
    }
    Ok(State::Pending)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn only_a_complete_snapshot_without_a_tunnel_allows_connect() {
        assert_eq!(connect_guard(None), Some(State::Unchecked));
        assert_eq!(connect_guard(Some(vec![10])), Some(State::Conflict));
        assert_eq!(connect_guard(Some(vec![])), None);
    }
    #[test]
    fn only_trace_confirms_tunnel() {
        assert_eq!(parse_status("Status update: Disconnected\nReason: User request"), State::Disconnected);
        assert_eq!(parse_status("Status update: Connected\nNetwork: healthy"), State::Unverified);
        assert_eq!(parse_status("Status update: Connecting to server"), State::Pending);
        assert_eq!(trace_state("warp=plus\r\ngateway=off"), State::Connected);
        assert_eq!(trace_state("warp=off\n"), State::DnsOnly);
        assert_eq!(trace_state("<html>warp=on</html>"), State::Unverified);
    }
}
