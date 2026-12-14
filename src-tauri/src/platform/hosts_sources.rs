//! Shared downloads for Smart Hosts. Parsing and merging remain in smart_hosts.
use super::settings::{settings_snapshot, update_settings, AppSettings};
use super::smart_hosts::{parse_hosts, HostEntry, HOST_SOURCES};
use parking_lot::{Mutex, MutexGuard};
use std::sync::OnceLock;
use std::time::Duration;

const MAX_DOWNLOAD_BYTES: usize = 10 * 1024 * 1024;
static HTTP_CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();

// Smart Hosts writes happen in the GUI. Never hold this lock across network
// I/O. Disabling or starting a newer refresh invalidates pending downloads.
static REVISION: Mutex<u64> = Mutex::new(0);
const SUPERSEDED: &str = "HOSTS_REFRESH_SUPERSEDED";

pub(super) fn invalidate_downloads() -> MutexGuard<'static, u64> {
    let mut revision = REVISION.lock();
    *revision = revision.wrapping_add(1);
    revision
}

fn check_request(
    revision: u64,
    latest: u64,
    requested: &AppSettings,
    current: &AppSettings,
) -> Result<(), String> {
    if revision != latest
        || requested.smart_hosts_enabled != current.smart_hosts_enabled
        || requested.smart_hosts_sources != current.smart_hosts_sources
        || requested.smart_hosts_include_adblock != current.smart_hosts_include_adblock
        || requested.youtube_throttle_enabled != current.youtube_throttle_enabled
        || requested.youtube_asset_healing_enabled != current.youtube_asset_healing_enabled
    {
        return Err(SUPERSEDED.into());
    }
    Ok(())
}

pub(super) fn begin_refresh(enable: bool) -> Result<(u64, std::sync::Arc<AppSettings>), String> {
    let mut revision = REVISION.lock();
    let settings = settings_snapshot();
    if !enable && !settings.smart_hosts_enabled {
        return Err(SUPERSEDED.into());
    }
    *revision = revision.wrapping_add(1);
    Ok((*revision, settings))
}

pub(super) fn apply_if_current(
    revision: u64,
    requested: &AppSettings,
    apply: impl FnOnce() -> Result<(), String>,
) -> Result<MutexGuard<'static, u64>, String> {
    let latest = REVISION.lock();
    check_request(revision, *latest, requested, &settings_snapshot())?;
    // Only an explicit Enable may reach here with the flag off. Defer the
    // change until valid lists are ready so a failed fetch needs no rollback.
    if !requested.smart_hosts_enabled {
        update_settings(|s| s.smart_hosts_enabled = true)?;
    }
    if let Err(e) = apply() {
        if !requested.smart_hosts_enabled {
            update_settings(|s| s.smart_hosts_enabled = false)?;
        }
        return Err(e);
    }
    // Keep the write and the associated counters in the same critical section.
    Ok(latest)
}

fn append_chunk(buf: &mut Vec<u8>, chunk: &[u8]) -> Result<(), String> {
    if chunk.len() > MAX_DOWNLOAD_BYTES.saturating_sub(buf.len()) {
        return Err("Список превышает 10 МиБ".into());
    }
    buf.extend_from_slice(chunk);
    Ok(())
}

pub(super) async fn fetch_source(url: &str) -> Result<String, String> {
    let client = HTTP_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .https_only(true)
                .timeout(Duration::from_secs(30))
                .user_agent("zapret2-gui-smart-hosts/1.0")
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let mut response = client.get(url).send().await.map_err(|e| {
        if e.is_timeout() {
            "Истекло время ожидания ответа".to_string()
        } else {
            format!("Не удалось скачать список: {}", e.without_url())
        }
    })?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let size = response.content_length().unwrap_or(0);
    if size > MAX_DOWNLOAD_BYTES as u64 {
        return Err("Список превышает 10 МиБ".into());
    }
    // Also enforce the limit on chunked responses, before buffering the body.
    let mut bytes = Vec::with_capacity(size as usize);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| e.without_url().to_string())?
    {
        append_chunk(&mut bytes, &chunk)?;
    }
    String::from_utf8(bytes).map_err(|_| "Список не в UTF-8".into())
}

fn parse_source(text: &str) -> Result<Vec<HostEntry>, String> {
    let entries = parse_hosts(text.trim_start_matches('\u{feff}'));
    if entries.is_empty() {
        return Err("Список не содержит корректных записей".into());
    }
    Ok(entries)
}

/// Only the built-in sources may be fetched. Completion order must never
/// change which source wins a conflict for a domain.
pub(super) async fn download_lists(enabled: &[String]) -> (Vec<Vec<HostEntry>>, Vec<String>) {
    let mut tasks = tokio::task::JoinSet::new();
    for (index, source) in HOST_SOURCES.iter().enumerate() {
        if enabled.iter().any(|id| id == source.id) {
            tasks.spawn(async move {
                let result = fetch_source(source.url)
                    .await
                    .and_then(|text| parse_source(&text));
                (index, result)
            });
        }
    }
    let mut results = Vec::new();
    let mut errors = Vec::new();
    while let Some(task) = tasks.join_next().await {
        match task {
            Ok(result) => results.push(result),
            Err(e) => errors.push(e.to_string()),
        }
    }
    results.sort_unstable_by_key(|(index, _)| *index);
    let mut lists = Vec::new();
    for (index, result) in results {
        match result {
            Ok(entries) => lists.push(entries),
            Err(e) => errors.push(format!("{}: {e}", HOST_SOURCES[index].name)),
        }
    }
    (lists, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_download_cannot_undo_a_disable_or_a_newer_choice() {
        let mut original = AppSettings::default();
        original.smart_hosts_enabled = true;
        let mut current = original.clone();
        current.notifications_enabled = !original.notifications_enabled;
        assert!(check_request(7, 7, &original, &current).is_ok());
        current.smart_hosts_enabled = false;
        assert!(check_request(7, 7, &original, &current).is_err());
        current.smart_hosts_enabled = true;
        assert!(check_request(7, 9, &original, &current).is_err());
        current.smart_hosts_sources.clear();
        assert!(check_request(7, 7, &original, &current).is_err());
    }

    #[test]
    fn reject_an_oversized_last_chunk_before_copying() {
        let mut bytes = vec![0; MAX_DOWNLOAD_BYTES - 2];
        append_chunk(&mut bytes, b"ok").unwrap();
        assert!(append_chunk(&mut bytes, b"extra").is_err());
        assert_eq!(&bytes[MAX_DOWNLOAD_BYTES - 2..], b"ok");
    }

    #[test]
    fn an_http_success_must_still_contain_a_list() {
        for body in ["", "# empty\n", "<html>Service unavailable</html>"] {
            assert!(parse_source(body).is_err());
        }
        let list = parse_source("\u{feff}192.0.2.1 example.test\n").unwrap();
        assert_eq!(list[0].domain, "example.test");
    }
}
