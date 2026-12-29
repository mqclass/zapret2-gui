//! Self-update pipeline: GitHub release check, streaming download with SHA256
//! verification, and atomic directory-swap installation with rollback.
//!
//! Design notes:
//! - Everything that touches the network or the filesystem runs here in the
//!   elevated supervisor process (admin rights, access to Program Files).
//! - Nothing is ever downloaded or installed silently: the frontend shows a
//!   confirmation dialog with the release notes before `download_update` runs,
//!   and stops the bypass engine (with the user's explicit consent) before
//!   `install_update` runs.
//! - Windows file semantics: renaming a *running* executable is allowed, but
//!   overwriting it is not. Installation is therefore a rename-cycle of whole
//!   directories (install -> backup, staging -> install) — there is never a
//!   half-replaced tree on disk.
//! - `install_update` is fail-closed: it refuses to run while the bypass
//!   engine — or any registered sidecar process — is active, so an update can
//!   never silently kill live connections.
//!
//! Security model of the staging area (TOCTOU hardening):
//! - Each download gets a *random* work directory (`%TEMP%\zapret2-update-<rand>`)
//!   whose DACL is restricted to SYSTEM + Administrators (best-effort via
//!   icacls; the downloader runs elevated so this normally succeeds).
//! - The backend records the verified zip path, its expected SHA256 and the
//!   tag in `STAGED_UPDATE` — never a frontend-supplied path.
//! - `install_update` does NOT trust the tree left in %TEMP%: it re-hashes the
//!   zip against the recorded digest and re-extracts into a fresh directory
//!   before the swap. A same-user process that tampered with the staging area
//!   between download and install only triggers a clean refusal.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

use crate::engine::managed::ManagedSidecar;
use crate::engine::supervisor::SupervisorState;
use crate::platform::settings::{settings_snapshot, update_settings};

/// GitHub API endpoint for the latest zapret2-gui release.
const GITHUB_API_LATEST: &str = "https://api.github.com/repos/mqclass/zapret2-gui/releases/latest";
/// GitHub API rejects requests without a User-Agent (HTTP 403), even on a
/// perfectly working network — this is not a "block", it is our bug if missing.
const USER_AGENT: &str = "zapret2-gui-updater";
const GITHUB_ACCEPT: &str = "application/vnd.github+json";

/// Upper bound on the total uncompressed size of the release archive.
/// A compromised release is the only realistic source of a zip bomb; the
/// digest check alone cannot stop it from filling the disk.
const MAX_EXTRACT_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB

/// Subset of the GitHub release-asset JSON we rely on.
#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    /// Content digest in the form `sha256:<hex>` (may be absent on old releases).
    digest: Option<String>,
    browser_download_url: String,
}

/// Subset of the GitHub release JSON we rely on.
#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    body: Option<String>,
    html_url: String,
    prerelease: bool,
    published_at: Option<String>,
    assets: Vec<GhAsset>,
}

/// Release information returned to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_notes: String,
    pub release_url: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub asset_sha256: String,
    pub published_at: String,
}

/// Download progress snapshot emitted over the `update-download-progress` event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: u8,
}

/// Status snapshot of one registered sidecar, for the frontend update flow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidecarStatusView {
    pub name: String,
    pub active: bool,
}

/// Scheduler preferences: the auto-check toggle plus bookkeeping for the
/// "at most once per 6h" schedule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePrefs {
    pub auto_check_enabled: bool,
    pub last_check_epoch: u64,
}

/// A verified download, recorded by `download_update` and consumed (taken) by
/// `install_update`. The zip path + expected hash + tag live here backend-side
/// so the frontend can never point the installer at an arbitrary directory,
/// and `install_update` can re-verify the payload it is about to install.
#[derive(Debug, Clone)]
struct StagedRecord {
    zip_path: PathBuf,
    work_dir: PathBuf,
    expected_sha256: String,
    tag: String,
}

static STAGED_UPDATE: RwLock<Option<StagedRecord>> = RwLock::new(None);

/// Compare the dialog snapshot to both this record and fresh GitHub metadata.
/// A scheduled check may complete while the confirmation dialog is open.
static LAST_CHECKED: RwLock<Option<UpdateInfo>> = RwLock::new(None);

// A new subscriber sees only future cancellations. Even a blocked read wakes
// immediately, and a second click cannot clear the first download's cancel.
static DOWNLOAD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static CANCEL_DOWNLOAD: LazyLock<tokio::sync::watch::Sender<()>> =
    LazyLock::new(|| tokio::sync::watch::channel(()).0);
const CANCELLED: &str = "DOWNLOAD_CANCELLED: download cancelled by user";

// Remove only the work directory allocated for this attempt. File handles are
// dropped before the guard, including on network, write and extraction errors.
struct PendingDownload(PathBuf);

impl Drop for PendingDownload {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Accept GitHub's `v` prefix and legacy short tags such as `v2.1`.
fn parse_semver(tag: &str) -> Option<semver::Version> {
    let tag = tag.trim();
    let raw = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    if raw.matches('.').count() == 1 && raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return semver::Version::parse(&format!("{raw}.0")).ok();
    }
    semver::Version::parse(raw).ok()
}

/// Apply the same stable-channel rule at check, download and install time.
fn newer_stable_release(current: &str, tag: &str) -> bool {
    match (parse_semver(current), parse_semver(tag)) {
        (Some(cur), Some(next)) => next.pre.is_empty() && next.cmp_precedence(&cur).is_gt(),
        _ => false,
    }
}

fn build_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(30))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| format!("NETWORK: failed to build HTTP client: {e}"))
}

async fn fetch_latest_release(client: &reqwest::Client) -> Result<GhRelease, String> {
    let resp = client
        .get(GITHUB_API_LATEST)
        .timeout(Duration::from_secs(20))
        .header("Accept", GITHUB_ACCEPT)
        .send()
        .await
        .map_err(|e| format!("NETWORK: GitHub API unreachable: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "NETWORK: GitHub API returned HTTP {}",
            resp.status()
        ));
    }

    let text = resp
        .text()
        .await
        .map_err(|e| format!("NETWORK: failed reading GitHub response: {e}"))?;
    serde_json::from_str::<GhRelease>(&text)
        .map_err(|e| format!("Failed to parse GitHub release metadata: {e}"))
}

/// Only the exact Windows portable asset emitted by the release workflow.
fn find_asset<'a>(release: &'a GhRelease, tag: &str) -> Option<&'a GhAsset> {
    let exact = format!("zapret2-{tag}-windows-x64.zip");
    let mut matches = release.assets.iter().filter(|a| a.name == exact);
    let asset = matches.next()?;
    matches.next().is_none().then_some(asset)
}

/// Best-effort restrictive DACL on the work dir: strip inherited ACEs (the
/// user's %TEMP% grants the user full control) and grant full control only to
/// Administrators and SYSTEM. This is the primary barrier against a same-user
/// (non-admin) process tampering with the staged payload; the random directory
/// name and the re-verification in `install_update` are the fallback layers.
///
/// Best-effort by design: if icacls is unavailable we continue anyway — the
/// update must keep working, and `install_update` re-verifies regardless.
#[cfg(windows)]
fn restrict_dir_to_admins(dir: &Path) {
    let ok = std::process::Command::new("icacls")
        .arg(dir)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg("*S-1-5-32-544:(OI)(CI)F")
        .arg("/grant:r")
        .arg("SYSTEM:(OI)(CI)F")
        .arg("/Q")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        eprintln!(
            "updater: warning: could not restrict DACL on {}",
            dir.display()
        );
    }
}

/// Scratch directory for one download (`%TEMP%\zapret2-update-<random>`).
///
/// The name is unpredictable per download so a same-user process cannot
/// pre-create or reliably watch the staging area. The directory is created
/// with a restrictive DACL (see `restrict_dir_to_admins`).
fn update_work_dir() -> Result<PathBuf, String> {
    let uniq = format!("{:032x}", rand::random::<u128>());
    let dir = std::env::temp_dir().join(format!("zapret2-update-{uniq}"));
    fs::create_dir(&dir)
        .map_err(|e| format!("Cannot create update work dir {}: {e}", dir.display()))?;
    restrict_dir_to_admins(&dir);
    if let Err(e) = fs::write(dir.join(".zapret2-work"), uniq) {
        let _ = fs::remove_dir(&dir);
        return Err(format!("Cannot mark update work directory: {e}"));
    }
    Ok(dir)
}

/// A name prefix alone could also match a user's unpacked preview or backup.
/// Leave unmarked legacy directories and reparse points alone.
fn cleanup_stale_work_dirs(tmp: &Path, now: SystemTime) {
    use std::os::windows::fs::MetadataExt;
    let Ok(entries) = fs::read_dir(tmp) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_prefix("zapret2-update-")) else { continue };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) { continue; }
        let dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&dir) else { continue };
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 { continue; }
        let Some(age) = meta.modified().ok().and_then(|t| now.duration_since(t).ok()) else { continue };
        if age < Duration::from_secs(24 * 3600) { continue; }
        let marker = dir.join(".zapret2-work");
        let Ok(file) = fs::symlink_metadata(&marker) else { continue };
        if file.is_file() && file.file_attributes() & 0x400 == 0 && file.len() == 32
            && fs::read(marker).is_ok_and(|bytes| bytes == id.as_bytes()) {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Checks GitHub for a newer release and compares it against the running version.
///
/// A successful check records `last_update_check` in settings so the frontend
/// scheduler measures the 6h interval from the last *success*, not the last
/// attempt — GitHub being unreachable simply shifts the next attempt instead
/// of spamming the user. Store the complete offer so the next check cannot
/// silently change an open confirmation dialog.
pub async fn check_for_updates() -> Result<UpdateInfo, String> {
    let client = build_client()?;
    let release = fetch_latest_release(&client).await?;
    let info = release_info(&release, env!("CARGO_PKG_VERSION"))?;
    *LAST_CHECKED.write() = Some(info.clone());
    let _ = update_settings(|s| s.last_update_check = Some(unix_now()));
    Ok(info)
}

fn release_info(release: &GhRelease, current: &str) -> Result<UpdateInfo, String> {
    let latest = release.tag_name.trim().to_string();
    // `/releases/latest` never returns prereleases, but gate explicitly:
    // a prerelease must never be auto-offered even if the API ever changes.
    let update_available = !release.prerelease && newer_stable_release(current, &latest);
    let asset = find_asset(release, &latest);
    let digest = asset.and_then(|a| a.digest.as_deref())
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    if update_available && (digest.is_none() || !asset.is_some_and(|a| a.size > 0)) {
        return Err("UPDATE_PACKAGE_INCOMPLETE".into());
    }

    Ok(UpdateInfo {
        current_version: current.into(),
        latest_version: latest,
        update_available,
        release_notes: release.body.clone().unwrap_or_default(),
        release_url: release.html_url.clone(),
        asset_name: asset.map(|a| a.name.clone()).unwrap_or_default(),
        asset_size: asset.map_or(0, |a| a.size),
        asset_sha256: digest.unwrap_or_default().to_ascii_lowercase(),
        published_at: release.published_at.clone().unwrap_or_default(),
    })
}

fn confirmed_asset<'a>(release: &'a GhRelease, current: &str, checked: Option<&UpdateInfo>,
    confirmed: &UpdateInfo) -> Result<&'a GhAsset, String> {
    if !confirmed.update_available || checked != Some(confirmed)
        || release_info(release, current).as_ref().ok() != Some(confirmed) {
        return Err("RELEASE_CHANGED".into());
    }
    find_asset(release, &confirmed.latest_version).ok_or_else(|| "RELEASE_CHANGED".into())
}

/// Extracts `zip_path` into `dest`, rejecting entries that would escape `dest`
/// (zip-slip protection) and aborting if the uncompressed total exceeds
/// `MAX_EXTRACT_BYTES` (zip-bomb protection — a compromised release is the only
/// realistic source of such an archive, and the digest check cannot stop it
/// from filling the disk).
fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    extract_zip_limited(zip_path, dest, MAX_EXTRACT_BYTES)
}

fn extract_zip_limited(zip_path: &Path, dest: &Path, limit: u64) -> Result<(), String> {
    let file = fs::File::open(zip_path)
        .map_err(|e| format!("Cannot open downloaded archive: {e}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("Downloaded file is not a valid zip archive: {e}"))?;

    // Validate the whole directory first, before creating any output. On
    // Windows two case variants can overwrite the same destination. Refuse
    // aliases, device names and links rather than interpreting them as files.
    if archive.len() > 16_384 { return Err("Too many entries in update archive".into()); }
    let mut names = HashSet::new();
    let mut declared = 0u64;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| format!("Corrupt zip entry #{i}: {e}"))?;
        let name = entry.name().strip_suffix('/').unwrap_or(entry.name());
        let unsafe_name = name.is_empty() || name.contains(['\\', ':']) || name.split('/').any(|part| {
            let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            part.is_empty() || part == "." || part == ".." || part.ends_with(['.', ' '])
                || part.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
                || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'))
                || ["COM", "LPT"].iter().any(|prefix| stem.strip_prefix(prefix)
                    .is_some_and(|suffix| matches!(suffix, "¹" | "²" | "³")))
        });
        if unsafe_name || entry.enclosed_name().is_none() || !names.insert(name.to_lowercase())
            || entry.unix_mode().is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000)) {
            return Err(format!("Zip entry #{i} has an unsafe or duplicate path"));
        }
        declared = declared.checked_add(entry.size()).filter(|size| *size <= limit)
            .ok_or_else(|| format!("Archive expands beyond {limit} bytes; refusing to extract"))?;
    }

    let mut total_uncompressed = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Corrupt zip entry #{i}: {e}"))?;
        let out_path = match entry.enclosed_name() {
            Some(p) => dest.join(p),
            None => {
                return Err(format!(
                    "Zip entry #{} has an unsafe path; aborting extraction",
                    i
                ))
            }
        };
        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Cannot create dir {}: {e}", out_path.display()))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Cannot create dir {}: {e}", parent.display()))?;
            }
            let mut out = fs::File::create(&out_path)
                .map_err(|e| format!("Cannot write {}: {e}", out_path.display()))?;
            // Do not trust the declared size alone. Stop reading after at most
            // one byte beyond the remaining budget, even for a forged header.
            let remaining = limit - total_uncompressed;
            let written = std::io::copy(&mut entry.by_ref().take(remaining.saturating_add(1)), &mut out)
                .map_err(|e| format!("Failed extracting {}: {e}", out_path.display()))?;
            if written > remaining {
                return Err(format!(
                    "Archive expands beyond {} bytes; refusing to extract (possible zip bomb)",
                    limit
                ));
            }
            total_uncompressed += written;
        }
    }
    Ok(())
}

/// Streams SHA256 over `path` without loading it into memory.
fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|e| format!("Cannot open {} for verification: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Requests cancellation of an in-flight `download_update`.
pub fn cancel_download_update() {
    CANCEL_DOWNLOAD.send_replace(());
}

async fn cancellable<T>(
    cancel: &mut tokio::sync::watch::Receiver<()>,
    operation: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = cancel.changed() => Err(CANCELLED.into()),
        result = operation => result,
    }
}

/// Downloads the release asset with streaming SHA256 verification.
///
/// The hash is computed incrementally while chunks arrive and compared against
/// the `sha256:<hex>` digest from the asset metadata (fetched over TLS from
/// the GitHub API — no hardcoded hashes). On mismatch the partial file is
/// deleted and installation never starts. Emits `update-download-progress`
/// events for the UI progress bar.
///
/// The release is re-resolved here so the download URL and digest always come
/// from fresh API metadata. The offer must match both the latest backend
/// check and the dialog, even if the ZIP changed under the same tag.
///
/// Returns the staging directory (informational — `install_update` re-verifies
/// the zip and re-extracts into a fresh directory rather than trusting it).
pub async fn download_update(app: AppHandle, confirmed: UpdateInfo) -> Result<PathBuf, String> {
    let _download = DOWNLOAD.try_lock().map_err(|_| "DOWNLOAD_IN_PROGRESS")?;
    let mut cancel = CANCEL_DOWNLOAD.subscribe();
    if let Some(previous) = STAGED_UPDATE.write().take() {
        discard_staged(&previous);
    }
    cleanup_stale_work_dirs(&std::env::temp_dir(), SystemTime::now());

    let client = build_client()?;

    let release = cancellable(&mut cancel, fetch_latest_release(&client)).await?;
    let asset = confirmed_asset(&release, env!("CARGO_PKG_VERSION"), LAST_CHECKED.read().as_ref(), &confirmed)?;
    let tag = confirmed.latest_version;
    let expected_hex = confirmed.asset_sha256;

    let mut pending = PendingDownload(update_work_dir()?);
    let work_dir = &pending.0;
    let tmp_path = work_dir.join(format!("{}.part", asset.name));
    let final_path = work_dir.join(&asset.name);

    let mut resp = cancellable(&mut cancel, async {
        client
            .get(&asset.browser_download_url)
            .send()
            .await
            .map_err(|e| format!("NETWORK: download failed: {}", e.without_url()))
    })
    .await?;
    if !resp.status().is_success() {
        return Err(format!(
            "NETWORK: asset download returned HTTP {}",
            resp.status()
        ));
    }
    let total = asset.size;
    if total == 0 || resp.content_length().is_some_and(|len| len != total) {
        return Err("NETWORK: unexpected archive size".into());
    }

    let mut file = fs::File::create(&tmp_path)
        .map_err(|e| format!("Cannot write {}: {e}", tmp_path.display()))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_event = None::<Instant>;

    // Chunked streaming (see engine/speedtest.rs): the whole archive is never
    // buffered in RAM, and the hash is incremental. File writes are small and
    // network-bound; the heavy extraction below runs in spawn_blocking.
    while let Some(chunk) = cancellable(&mut cancel, async {
        resp.chunk()
            .await
            .map_err(|e| format!("NETWORK: download interrupted: {}", e.without_url()))
    })
    .await?
    {
        if chunk.len() as u64 > total - downloaded {
            return Err("NETWORK: archive larger than the release metadata".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| format!("Cannot write {}: {e}", tmp_path.display()))?;
        downloaded += chunk.len() as u64;
        // A fast connection can deliver thousands of chunks per second.
        // Always send the first and last chunk, cap intermediate UI updates.
        if downloaded < total && last_event.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            continue;
        }
        last_event = Some(Instant::now());
        let percent = (downloaded.saturating_mul(100) / total) as u8;
        let _ = app.emit(
            "update-download-progress",
            UpdateProgress {
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent,
            },
        );
    }
    drop(file);
    if downloaded != total {
        return Err("NETWORK: download interrupted before the end of the archive".into());
    }

    let actual_hex = hex::encode(hasher.finalize());
    if actual_hex != expected_hex {
        return Err(format!(
            "SHA256 mismatch for {}: expected {expected_hex}, got {actual_hex}. \
             The temporary files were deleted; the update was NOT installed.",
            asset.name
        ));
    }

    // Hash verified — promote the download and extract it to a staging dir.
    fs::rename(&tmp_path, &final_path)
        .map_err(|e| format!("Cannot finalize download: {e}"))?;
    let staging = work_dir.join("staging");
    fs::create_dir_all(&staging)
        .map_err(|e| format!("Cannot create staging dir: {e}"))?;
    // Extraction is CPU/disk-heavy (tens of MB) — keep it off the async worker.
    let ez_path = final_path.clone();
    let ez_dest = staging.clone();
    // Do not remove the work directory until the blocking worker releases it.
    let extracted = tokio::task::spawn_blocking(move || {
        extract_zip(&ez_path, &ez_dest)?;
        // Fail before the user is asked to interrupt a working connection.
        validate_package(&ez_dest)?;
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        let install = current.parent().ok_or("Cannot resolve installation directory")?;
        check_backup_slot(&backup_slot_dir(install)).map(|_| ())
    })
        .await
        .map_err(|e| format!("Extraction task failed: {e}"))?;
    if cancel.has_changed().unwrap_or(true) {
        return Err(CANCELLED.into());
    }
    extracted?;

    *STAGED_UPDATE.write() = Some(StagedRecord {
        zip_path: final_path,
        work_dir: std::mem::take(&mut pending.0),
        expected_sha256: expected_hex,
        tag,
    });
    Ok(staging)
}

fn validate_package(root: &Path) -> Result<(), String> {
    use std::io::Read;
    // Layout check in addition to the release digest verification.
    for name in ["zapret2.exe", "zapret2-svc.exe", "zapret2-logon.exe", "bin/winws2.exe"] {
        let mut magic = [0u8; 2];
        if fs::File::open(root.join(name)).and_then(|mut file| file.read_exact(&mut magic)).is_err()
            || magic != *b"MZ" {
            return Err(format!("UPDATE_PACKAGE_INCOMPLETE: {name}"));
        }
    }
    Ok(())
}

/// Directories inside an installation (or backup) tree that can hold
/// user-owned list files, in priority order.
///
/// The lists the running program actually reads and writes live next to
/// the engine binaries: `resolve_binaries` anchors at `<exe_dir>/bin`,
/// so the working directory is `bin/lists` (that is where the supervisor
/// passes `--hostlist`/`--hostlist-auto` paths from and where the list
/// editor writes). The tree-root `lists/` is a mirror the release zip
/// ships; in a tree backed up by an older version it may be the only
/// place user files were ever restored to, so it stays as a fallback
/// source — but never as the restore target.
fn user_list_source_dirs(tree: &Path) -> Vec<PathBuf> {
    vec![tree.join("bin").join("lists"), tree.join("lists")]
}

/// The directory user list files are restored INTO: the working lists
/// directory of the fresh installation (see `user_list_source_dirs`).
fn user_list_dest_dir(install: &Path) -> PathBuf {
    install.join("bin").join("lists")
}

/// Whether `name` is a user-owned list file: personal domain additions
/// follow the `*-user.txt` convention, and the learned auto-hostlist
/// (`list-auto.txt`) is user data in the same sense.
fn is_user_list_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("-user.txt") || lower == "list-auto.txt"
}

// Missing optional files are normal; an IO error must stop migration.
fn user_path_exists(path: &Path, directory: bool) -> Result<bool, String> {
    match fs::metadata(path) {
        Ok(meta) if (directory && meta.is_dir()) || (!directory && meta.is_file()) => Ok(true),
        Ok(_) => Err(format!("Unexpected user data type at {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("Cannot inspect {}: {e}", path.display())),
    }
}

/// Copies user-owned data from the backup into the fresh installation tree.
///
/// The release zip ships *default* configs and lists; without this step an
/// update would silently wipe the user's settings, custom profiles and
/// personal domain additions.
fn restore_user_data(backup: &Path, install: &Path) -> Result<(), String> {
    // 1. Known user-owned config files.
    for rel in ["configs/app_settings.json", "configs/custom_profiles.json", "configs/network_profiles.json", "installed.txt"] {
        let src = backup.join(rel);
        if user_path_exists(&src, false)? {
            let dst = install.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
            }
            fs::copy(&src, &dst)
                .map_err(|e| format!("Cannot restore {}: {e}", src.display()))?;
        }
    }

    // Inno's uninstall log must travel with its executable. A previous
    // installation can use another index; do not assume unins000.
    for entry in fs::read_dir(backup).map_err(|e| format!("Cannot read backup: {e}"))? {
        let entry = entry.map_err(|e| format!("Cannot read backup: {e}"))?;
        if entry.file_type().map_err(|e| e.to_string())?.is_file()
            && is_uninstaller_file(&entry.file_name().to_string_lossy()) {
            fs::copy(entry.path(), install.join(entry.file_name()))
                .map_err(|e| format!("Cannot restore uninstaller: {e}"))?;
        }
    }

    // 2. Personal domain additions follow the `*-user.txt` convention.
    //    The learned auto-hostlist (list-auto.txt) is user data in the
    //    same sense and is carried over too: without it an update
    //    would forget everything the engine learned about the user's
    //    provider (auto-hostlist design §9 step 3).
    //
    //    Both the source and the destination are the *working* lists
    //    directory (`bin/lists`): that is the directory the new version
    //    will actually read. The backup's tree-root `lists/` is scanned
    //    afterwards as a fallback for backups written by older versions,
    //    but a file already taken from `bin/lists` wins over its
    //    same-named root copy.
    let install_lists = user_list_dest_dir(install);
    let mut restored: HashSet<String> = HashSet::new();
    for backup_lists in user_list_source_dirs(backup) {
        if !user_path_exists(&backup_lists, true)? {
            continue;
        }
        let entries = fs::read_dir(&backup_lists)
            .map_err(|e| format!("Cannot read {}: {e}", backup_lists.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Cannot read user list entry: {e}"))?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy().into_owned();
            if !is_user_list_file(&name_str) {
                continue;
            }
            if !restored.insert(name_str.to_ascii_lowercase()) {
                continue;
            }
            if !user_path_exists(&entry.path(), false)? {
                return Err(format!("User list disappeared during restore: {name_str}"));
            }
            let dst = install_lists.join(&name);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
            }
            fs::copy(entry.path(), &dst)
                .map_err(|e| format!("Cannot restore {}: {e}", name_str))?;
        }
    }
    Ok(())
}

fn is_uninstaller_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let Some((stem, ext)) = name.rsplit_once('.') else { return false; };
    let Some(index) = stem.strip_prefix("unins") else { return false; };
    index.len() == 3 && index.bytes().all(|b| b.is_ascii_digit()) && matches!(ext, "exe" | "dat" | "msg")
}

/// Latest backup next to the installation directory: `<install name>.bak`.
/// Older installations are kept under a unique sibling name. Never recursively
/// delete an existing sibling, which might be unrelated to the application.
fn backup_slot_dir(install_dir: &Path) -> PathBuf {
    let backup_name = match install_dir.file_name() {
        Some(n) => format!("{}.bak", n.to_string_lossy()),
        None => "zapret2.bak".to_string(),
    };
    install_dir.with_file_name(backup_name)
}

fn check_backup_slot(slot: &Path) -> Result<bool, String> {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    match fs::symlink_metadata(slot) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Ok(meta) if meta.is_dir() && meta.file_attributes() & REPARSE_POINT == 0
            && (slot.join("zapret2.exe").is_file() || slot.join("zapret2-supervisor.exe").is_file())
            && slot.join("zapret2-svc.exe").is_file() && slot.join("bin").is_dir() => Ok(true),
        _ => Err("UPDATE_BACKUP_CONFLICT".into()),
    }
}

fn unique_sibling(path: &Path, kind: &str) -> Result<PathBuf, String> {
    let mut name = path.file_name().ok_or("Missing directory name")?.to_os_string();
    name.push(format!(".{kind}-{:016x}", rand::random::<u64>()));
    Ok(path.with_file_name(name))
}

fn rotate_backup(slot: &Path) -> Result<Option<PathBuf>, String> {
    if !check_backup_slot(slot)? { return Ok(None); }
    let older = unique_sibling(slot, "previous")?;
    fs::rename(slot, &older).map_err(|e| format!("Cannot preserve previous backup: {e}"))?;
    Ok(Some(older))
}

/// One-shot repair for the 1.2.1 -> 1.3.0 transition.
///
/// `install_update` is a command of the *running* (old) app, so that
/// particular upgrade is performed by 1.2.1's defective restore, which
/// restored user lists into the tree-root `lists/` nobody reads and
/// read them from there too — the live `*-user.txt` files were never
/// carried into the new `bin/lists`. The fixed restore protects
/// upgrades starting from 1.3.0, but not this one. The files are not
/// lost, though: the backup slot is the old tree renamed wholesale, so
/// the live copies still sit in `backup/bin/lists`. On startup, copy
/// any user list file that the new working directory lacks from the
/// backup slot into it.
///
/// Existing working files are NEVER overwritten — the working copy is
/// by definition at least as fresh as the backup one. That same rule
/// is what makes the repair idempotent without a "done" flag: once a
/// file has been rescued it exists in the working directory, so every
/// later launch finds nothing to do. A missing backup slot (fresh
/// installs, manual zip updates) is a quiet no-op, as is any I/O
/// error — this runs on the startup path and must never block it.
pub fn rescue_user_lists_from_backup(install_dir: &Path, backup_dir: &Path) -> usize {
    if !backup_dir.is_dir() {
        return 0;
    }
    let dest = user_list_dest_dir(install_dir);
    let mut rescued = 0;
    for backup_lists in user_list_source_dirs(backup_dir) {
        if !backup_lists.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&backup_lists) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy().into_owned();
            if !is_user_list_file(&name_str) || !entry.path().is_file() {
                continue;
            }
            // Sources are visited in priority order; after a successful
            // copy the destination exists, so a same-named file from a
            // lower-priority source is skipped by this very check (and
            // a failed copy simply falls through to the next source).
            let dst = dest.join(&name);
            if dst.exists() {
                continue;
            }
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::copy(entry.path(), &dst).is_ok() {
                rescued += 1;
            }
        }
    }
    rescued
}

/// Startup entry point for `rescue_user_lists_from_backup`: resolves
/// this installation and its backup slot from the running executable,
/// mirroring how `install_update` derives them. Best-effort by design
/// (see the repair's docs) — failures are logged, never propagated.
pub fn rescue_user_lists_at_startup() {
    let Some(install_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
    else {
        return;
    };
    let backup_dir = backup_slot_dir(&install_dir);
    let rescued = rescue_user_lists_from_backup(&install_dir, &backup_dir);
    if rescued > 0 {
        eprintln!(
            "Rescued {rescued} user list file(s) from the pre-update backup {}",
            backup_dir.display()
        );
    }
}

/// Recursively copies a directory tree.
fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let dst_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &dst_path)?;
        } else {
            fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}

// Copy into a fresh sibling and publish it in one rename. A full disk must
// never expose a partially copied release at the live installation path.
fn publish_copy(src: &Path, dst: &Path) -> Result<(), String> {
    let scratch = unique_sibling(dst, "installing")?;
    fs::create_dir(&scratch).map_err(|e| format!("Cannot create staging directory: {e}"))?;
    let mut pending = PendingDownload(scratch);
    copy_dir_all(src, &pending.0).map_err(|e| format!("Cannot copy update across volumes: {e}"))?;
    fs::rename(&pending.0, dst).map_err(|e| format!("Cannot publish staged update: {e}"))?;
    pending.0.clear();
    // The source is in the update work directory and will be removed by
    // regular cleanup. Failure to delete a temp file is not a failed swap.
    Ok(())
}

/// Move a staged release into an absent destination. The live tree and its
/// backup are always siblings and use rename directly.
fn move_dir(src: &Path, dst: &Path) -> Result<(), String> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => publish_copy(src, dst),
        Err(e) => Err(format!("Cannot move {}: {e}", src.display())),
    }
}

/// Move only a tree this attempt successfully published. If rollback fails,
/// leave the backup intact and never launch the unconfirmed installation.
fn rollback_swap(install_dir: &Path, backup_dir: &Path, staging_dir: &Path) -> Result<(), String> {
    if let Err(e) = fs::rename(install_dir, staging_dir) {
        // A cross-volume copy leaves the original staged tree in place.
        let failed = unique_sibling(install_dir, "failed")?;
        fs::rename(install_dir, failed).map_err(|other| format!("Cannot move failed update aside: {e}; {other}"))?;
    }
    fs::rename(backup_dir, install_dir).map_err(|e| format!("Cannot restore installation: {e}"))
}

/// Fail-closed gate: the bypass engine and every registered sidecar must be
/// fully stopped before the installation directory is touched.
///
/// Called twice by `install_update` — once at entry and once immediately
/// before the rename cycle — so a start racing the install is caught as late
/// as possible.
fn check_engines_stopped(
    engine_state: SupervisorState,
    sidecars: &[Arc<dyn ManagedSidecar>],
) -> Result<(), String> {
    if engine_state != SupervisorState::Stopped {
        return Err(
            "ENGINE_RUNNING: stop the bypass engine before installing the update".to_string(),
        );
    }
    for sidecar in sidecars {
        if sidecar.is_active() {
            return Err(format!(
                "SIDECAR_RUNNING: {} is still active — stop it before installing the update",
                sidecar.name()
            ));
        }
    }
    Ok(())
}

/// Removes a staged record's whole work directory (zip + staging trees).
fn discard_staged(staged: &StagedRecord) {
    let _ = fs::remove_dir_all(&staged.work_dir);
}

/// Atomically installs a previously staged update and restarts the app.
///
/// Fail-closed on a running engine or an active sidecar: refuses with
/// `ENGINE_RUNNING` / `SIDECAR_RUNNING` unless everything is fully stopped,
/// so an update can never silently drop live connections or rename a
/// directory a sidecar still executes from.
///
/// TOCTOU hardening: the tree left in %TEMP% by `download_update` is NOT
/// trusted. The recorded zip is re-hashed against the recorded digest, and
/// only then re-extracted into a *fresh* directory that is swapped into
/// place. Any tampering between download and install ends in a clean refusal.
///
/// Also refuses to install a staged version that is not newer than the
/// running one (defense in depth — the UI already blocks downgrades).
///
/// Runs on a blocking thread (see the `install_update` command): hashing,
/// extraction and the cross-volume copy fallback are disk-heavy. On success
/// this function spawns the new executable and terminates the current
/// process — it never returns `Ok`.
pub fn install_update(
    engine_state: SupervisorState,
    sidecars: &[Arc<dyn ManagedSidecar>],
    resume_strategy: Option<String>,
    before_exit: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    check_engines_stopped(engine_state, sidecars)?;

    let staged = STAGED_UPDATE
        .write()
        .take()
        .ok_or_else(|| "No staged update found — download the update first".to_string())?;

    // Defense in depth: never install a version that is not newer than the
    // running one, no matter what the frontend claims.
    let current = env!("CARGO_PKG_VERSION");
    if !newer_stable_release(current, &staged.tag) {
        discard_staged(&staged);
        return Err(format!(
            "STAGED_VERSION_INVALID: staged version {} is not a newer stable release than {}",
            staged.tag, current
        ));
    }

    // Re-hash the zip: the %TEMP% tree is untrusted between download and
    // install, so the recorded digest is checked again *now*.
    let actual_hex =
        sha256_file(&staged.zip_path).map_err(|e| {
            discard_staged(&staged);
            e
        })?;
    if actual_hex != staged.expected_sha256 {
        discard_staged(&staged);
        return Err(format!(
            "STAGED_TAMPERED: staged archive hash mismatch (expected {}, got {}). \
             The staged files were deleted; the update was NOT installed.",
            staged.expected_sha256, actual_hex
        ));
    }

    // Re-extract into a fresh directory — never reuse the %TEMP% tree that
    // sat there, potentially tampered with, since the download.
    let fresh_staging = staged.work_dir.join("install-staging");
    fs::create_dir(&fresh_staging)
        .map_err(|e| format!("Cannot create staging dir: {e}"))?;
    if let Err(e) = extract_zip(&staged.zip_path, &fresh_staging).and_then(|_| validate_package(&fresh_staging)) {
        discard_staged(&staged);
        return Err(e);
    }

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Cannot resolve current executable path: {e}"))?;
    let install_dir = current_exe
        .parent()
        .ok_or_else(|| "Cannot resolve installation directory".to_string())?
        .to_path_buf();

    // The release zip ships the exe as `zapret2.exe`; a dev build runs as
    // `zapret2-supervisor.exe`. Prefer the current exe name, fall back to the
    // release name.
    let exe_file_name = current_exe
        .file_name()
        .ok_or_else(|| "Cannot resolve executable file name".to_string())?;
    let staged_exe = [
        fresh_staging.join(exe_file_name),
        fresh_staging.join("zapret2.exe"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .ok_or_else(|| {
        discard_staged(&staged);
        "Staged update does not contain the application executable".to_string()
    })?;
    let staged_exe_name = staged_exe
        .file_name()
        .ok_or_else(|| "Cannot resolve staged executable file name".to_string())?
        .to_os_string();

    // Build and persist the helper plan BEFORE anything destructive:
    // a failure here must leave a healthy svc (and the bypass it
    // serves) untouched, per the fail-closed rule below.
    let backup_dir = backup_slot_dir(&install_dir);
    if let Err(e) = check_backup_slot(&backup_dir) {
        discard_staged(&staged);
        return Err(e);
    }
    let plan = UpdatePlan {
        install_dir: install_dir.clone(),
        backup_dir: backup_dir.clone(),
        staging_dir: fresh_staging.clone(),
        staged_exe_name: staged_exe_name.to_string_lossy().into_owned(),
        current_exe_name: exe_file_name.to_string_lossy().into_owned(),
        resume_strategy,
        parent_pid: Some(std::process::id()),
    };
    let plan_path = staged.work_dir.join("plan.json");
    let plan_json = match serde_json::to_string(&plan) {
        Ok(j) => j,
        Err(e) => {
            discard_staged(&staged);
            return Err(format!("Cannot serialize update plan: {e}"));
        }
    };
    if let Err(e) = fs::write(&plan_path, plan_json) {
        discard_staged(&staged);
        return Err(format!("Cannot write update plan: {e}"));
    }

    // Copy this version so the other end speaks the same handoff protocol.
    // GNU builds need the loader even for the helper entry.
    let helper_exe = staged.work_dir.join("zapret2-updater-helper.exe");
    if let Err(e) = prepare_helper(&current_exe, &helper_exe) {
        discard_staged(&staged);
        return Err(format!("Cannot stage the update helper: {e}"));
    }
    let handoff = || -> Result<(), String> {
        let mut child = std::process::Command::new(&helper_exe)
            .current_dir(&staged.work_dir)
            .stdin(std::process::Stdio::piped())
            .arg("--apply-update")
            .arg(&plan_path)
            .spawn()
            .map_err(|e| format!("Cannot start the update helper: {e}"))?;
        // CreateProcess can succeed even if loading the helper subsequently
        // fails. Wait for it to read the plan and open our process handle.
        let ready = plan_path.with_extension("ready");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.is_file() {
            if child.try_wait().map_err(|e| e.to_string())?.is_some() || Instant::now() >= deadline {
                return Err("UPDATE_NOT_APPLIED: helper did not become ready".into());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let mut signal = child.stdin.take().ok_or("UPDATE_NOT_APPLIED: missing helper channel")?;
        let result = (|| {
            check_engines_stopped(engine_state, sidecars)?;
            if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                return Err("UPDATE_NOT_APPLIED: helper exited".into());
            }
            before_exit()?;
            // Avoid another disk operation after service shutdown. Only this
            // parent can send the commit byte. EOF without it cancels the swap.
            signal.write_all(b"Y").map_err(|e| format!("Cannot commit update handoff: {e}"))
        })();
        drop(signal);
        if result.is_err() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        result
    };
    if let Err(e) = handoff() {
        discard_staged(&staged);
        return Err(e);
    }
    // The helper takes over from here; leaving immediately is what
    // releases the installation directory.
    std::process::exit(0);
}

fn prepare_helper(current_exe: &Path, helper: &Path) -> std::io::Result<()> {
    fs::copy(current_exe, helper)?;
    let loader = current_exe.with_file_name("WebView2Loader.dll");
    if loader.try_exists()? {
        fs::copy(loader, helper.with_file_name("WebView2Loader.dll"))?;
    }
    Ok(())
}

/// Older GUIs pass neither a process handle nor a recovery profile.
#[derive(serde::Serialize, serde::Deserialize)]
struct UpdatePlan {
    install_dir: PathBuf,
    backup_dir: PathBuf,
    staging_dir: PathBuf,
    staged_exe_name: String,
    current_exe_name: String,
    #[serde(default)]
    resume_strategy: Option<String>,
    #[serde(default)]
    parent_pid: Option<u32>,
}

fn wait_for_handoff(plan_path: &Path, pid: u32) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_ACCESS_RIGHTS};
    // Hold the exact parent, even if Windows subsequently reuses its PID.
    let parent = unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(0x00100000), false, pid) }
        .map_err(|e| format!("Cannot wait for update parent: {e}"))?;
    let ready = plan_path.with_extension("ready");
    let result = fs::File::create_new(ready).and_then(|file| {
        drop(file);
        let mut byte = [0u8];
        std::io::stdin().read_exact(&mut byte)?;
        if byte != *b"Y" { return Err(std::io::Error::other("Unexpected handoff message")); }
        Ok(unsafe { WaitForSingleObject(parent, 60_000) })
    });
    unsafe { let _ = CloseHandle(parent); }
    if result.map_err(|e| format!("Update handoff was not committed: {e}"))? != WAIT_OBJECT_0 {
        return Err("Update parent did not exit".into());
    }
    Ok(())
}

/// Entry point for `--apply-update <plan.json>`, run outside the install
/// tree. Progress is logged to %TEMP%/zapret2-update.log.
pub fn run_update_helper(plan_path: &Path) -> i32 {
    // Stand in neither the install nor the staging directory: a
    // process blocks moving its own working directory.
    let _ = std::env::set_current_dir(std::env::temp_dir());
    let log_path = std::env::temp_dir().join("zapret2-update.log");
    let log = |msg: &str| {
        eprintln!("[updater-helper] {msg}");
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    };
    let raw = match fs::read_to_string(plan_path) {
        Ok(r) => r,
        Err(e) => {
            log(&format!("cannot read plan: {e}"));
            return 1;
        }
    };
    let plan: UpdatePlan = match serde_json::from_str(&raw) {
        Ok(p) => p,
        Err(e) => {
            log(&format!("cannot parse plan: {e}"));
            return 1;
        }
    };
    // Consume the plan: a leftover plan file must never be replayed by
    // a later manual launch of the binary with the same argument.
    if let Err(e) = fs::remove_file(plan_path) {
        log(&format!("cannot consume update plan: {e}"));
        return 1;
    }
    if let Some(pid) = plan.parent_pid {
        if let Err(e) = wait_for_handoff(plan_path, pid) {
            log(&e);
            return 1;
        }
    }
    let launch = |exe: &Path, target: LaunchTarget| {
        let mut cmd = std::process::Command::new(exe);
        cmd.current_dir(&plan.install_dir);
        if let Some(id) = &plan.resume_strategy {
            match target {
                LaunchTarget::Restored => { cmd.arg(format!("--update-rollback={id}")); }
                LaunchTarget::Candidate => {
                    // Keep the candidate from starting a service that could
                    // lock its directory while early rollback is still possible.
                    cmd.arg(format!("--update-resume={id}")).stdin(std::process::Stdio::piped());
                }
            }
        }
        let mut child = cmd.spawn().map_err(|e| format!("Cannot launch {}: {e}", exe.display()))?;
        // A loader error (e.g. DLL initialization) may follow a successful
        // CreateProcess. Roll back only on confirmed failure, never on a
        // slow launch, an unreadable status, or a normal single-instance exit.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(exit)) if !exit.success() => return Err(format!("Application exited early: {exit}")),
                Ok(None) => std::thread::sleep(Duration::from_millis(80)),
                _ => return Ok(()),
            }
        }
        if let Some(mut channel) = child.stdin.take() {
            // Once the GUI is running, a failed resume must not replace it.
            if let Err(e) = channel.write_all(b"Y") {
                log(&format!("Cannot confirm the pre-update profile: {e}"));
            }
        }
        Ok(())
    };
    match apply_plan(&plan, Duration::from_secs(60), launch, log) {
        Ok(()) => { log("update applied, new version launched"); 0 }
        Err(e) => { log(&e); 1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchTarget { Candidate, Restored }

/// Only the helper can confirm a candidate launch. An interrupted handoff
/// leaves the engine idle. A rollback has already restored the original tree.
pub async fn resume_profile() -> Option<String> {
    let arg = std::env::args().nth(1)?;
    if let Some(id) = arg.strip_prefix("--update-rollback=") {
        return (!id.is_empty()).then(|| id.to_owned());
    }
    let id = arg.strip_prefix("--update-resume=").filter(|s| !s.is_empty())?;
    let confirmed = tokio::task::spawn_blocking(|| {
        let mut signal = [0u8];
        std::io::stdin().read_exact(&mut signal).is_ok() && signal == *b"Y"
    }).await.ok()?;
    confirmed.then(|| id.to_owned())
}

/// A failed publication does not give us ownership of the destination.
/// Track both renames separately so recovery never moves a stranger's tree.
fn apply_plan(
    plan: &UpdatePlan,
    retry: Duration,
    mut launch: impl FnMut(&Path, LaunchTarget) -> Result<(), String>,
    log: impl Fn(&str),
) -> Result<(), String> {
    let install = &plan.install_dir;
    let backup = &plan.backup_dir;
    let stage = &plan.staging_dir;
    if backup_slot_dir(install) != *backup || !install.is_absolute() || !stage.is_absolute()
        || stage.starts_with(install) || stage.starts_with(backup) || install.starts_with(stage)
        || backup.starts_with(stage) || [plan.current_exe_name.as_str(), plan.staged_exe_name.as_str()]
            .iter().any(|name| !matches!(*name, "zapret2.exe" | "zapret2-supervisor.exe")) {
        return Err("Invalid update paths".into());
    }
    let old_exe = install.join(&plan.current_exe_name);
    if !install.try_exists().map_err(|e| e.to_string())? {
        if !check_backup_slot(backup)? || !backup.join(&plan.current_exe_name).is_file() {
            return Err("Previous installation missing".into());
        }
        fs::rename(backup, install).map_err(|e| format!("Cannot restore missing installation: {e}"))?;
        launch(&old_exe, LaunchTarget::Restored)?;
        return Err("Restored missing installation from backup".into());
    }
    if !old_exe.is_file() { return Err("Previous executable missing".into()); }

    let mut older = None;
    let mut backed_up = false;
    let mut published = false;
    let attempt = (|| {
        validate_package(stage)?;
        older = rotate_backup(backup)?;
        if let Some(path) = &older {
            log(&format!("Preserved earlier backup: {}", path.display()));
        }
        let deadline = Instant::now() + retry;
        while let Err(e) = fs::rename(install, backup) {
            if Instant::now() >= deadline || !matches!(e.raw_os_error(), Some(5 | 32 | 33)) {
                return Err(format!("Cannot back up installation: {e}"));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        backed_up = true;
        // Only publish a complete tree, including the user's own data.
        restore_user_data(backup, stage)?;
        move_dir(stage, install)?;
        published = true;
        launch(&install.join(&plan.staged_exe_name), LaunchTarget::Candidate)
    })();
    let Err(mut error) = attempt else { return Ok(()); };
    if backed_up {
        let result = if published {
            rollback_swap(install, backup, stage)
        } else {
            fs::rename(backup, install).map_err(|e| format!("Cannot restore installation: {e}"))
        };
        if let Err(e) = result {
            return Err(format!("{error}; rollback failed: {e}; original retained at {}", backup.display()));
        }
    }
    if let Some(path) = older {
        if let Err(e) = fs::rename(&path, backup) {
            error.push_str(&format!("; previous backup retained at {}: {e}", path.display()));
        }
    }
    if let Err(e) = launch(&old_exe, LaunchTarget::Restored) {
        error.push_str(&format!("; relaunch failed: {e}"));
    }
    Err(error)
}

/// Returns the auto-check toggle and the last successful check timestamp.
pub fn get_update_prefs() -> UpdatePrefs {
    let s = settings_snapshot();
    UpdatePrefs {
        auto_check_enabled: s.auto_update_enabled,
        last_check_epoch: s.last_update_check.unwrap_or(0),
    }
}

/// Enables or disables the scheduled update check.
pub fn set_auto_update_enabled(enable: bool) -> Result<bool, String> {
    update_settings(|s| s.auto_update_enabled = enable)?;
    Ok(enable)
}

#[cfg(test)]
mod tests {
    use super::{
        apply_plan, backup_slot_dir, is_user_list_file, parse_semver, rescue_user_lists_from_backup,
        LaunchTarget, PendingDownload, UpdatePlan,
        restore_user_data, user_list_dest_dir, user_list_source_dirs,
    };
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    fn release() -> super::GhRelease {
        super::GhRelease {
            tag_name: "v1.8.0".into(), body: Some("release notes".into()),
            html_url: "https://example.org/release".into(), prerelease: false, published_at: None,
            assets: vec![super::GhAsset {
                name: "zapret2-v1.8.0-windows-x64.zip".into(), size: 12345,
                digest: Some(format!("sha256:{}", "A".repeat(64))),
                browser_download_url: "https://example.org/zip".into(),
            }],
        }
    }

    #[test]
    fn scheduled_check_or_replaced_zip_cannot_change_confirmed_offer() {
        let current = "1.7.0";
        let before = super::release_info(&release(), current).unwrap();
        assert_eq!(before.asset_sha256, "a".repeat(64));
        assert!(super::confirmed_asset(&release(), current, Some(&before), &before).is_ok());
        assert!(super::confirmed_asset(&release(), current, None, &before).is_err());
        for change in 0..5 {
            let mut latest = release();
            match change {
                0 => latest.assets[0].digest = Some(format!("sha256:{}", "b".repeat(64))),
                1 => latest.body = Some("different notes".into()),
                2 => latest.assets[0].size += 1,
                3 => latest.prerelease = true,
                _ => {
                    latest.tag_name = "v1.8.1".into();
                    latest.assets[0].name = "zapret2-v1.8.1-windows-x64.zip".into();
                }
            }
            let background = super::release_info(&latest, current).unwrap();
            for checked in [&before, &background] {
                assert_eq!(super::confirmed_asset(&latest, current, Some(checked), &before).unwrap_err(), "RELEASE_CHANGED");
            }
        }
    }

    #[test]
    fn do_not_offer_ambiguous_incomplete_or_unverifiable_archives() {
        for change in 0..6 {
            let mut r = release();
            match change {
                0 => r.assets.clear(),
                1 => r.assets[0].name = "other-windows-x64.zip".into(),
                2 => r.assets[0].size = 0,
                3 => r.assets[0].digest = None,
                4 => r.assets[0].digest = Some(format!("sha256:{}", "z".repeat(64))),
                _ => r.assets.push(release().assets.pop().unwrap()),
            }
            assert_eq!(super::release_info(&r, "1.7.0").unwrap_err(), "UPDATE_PACKAGE_INCOMPLETE");
            assert!(!super::release_info(&r, "1.8.0").unwrap().update_available);
        }
    }

    #[test]
    fn cleanup_only_removes_expired_directories_marked_for_this_download() {
        let (root, _) = swap_fixture();
        let id = "1".repeat(32);
        let ours = root.0.join(format!("zapret2-update-{id}"));
        let others = [root.0.join("zapret2-update"), root.0.join("zapret2-update-backup"),
            root.0.join(format!("zapret2-update-{}", "2".repeat(32))),
            root.0.join(format!("zapret2-update-{}", "3".repeat(32)))];
        for dir in others.iter().chain([&ours]) {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("data"), "keep").unwrap();
        }
        fs::write(ours.join(".zapret2-work"), &id).unwrap();
        fs::write(others[2].join(".zapret2-work"), &id).unwrap();
        let now = std::time::SystemTime::now();
        super::cleanup_stale_work_dirs(&root.0, now);
        assert!(ours.exists());
        super::cleanup_stale_work_dirs(&root.0, now + Duration::from_secs(25 * 3600));
        assert!(!ours.exists());
        for dir in others { assert_eq!(fs::read(dir.join("data")).unwrap(), b"keep"); }
    }

    fn test_plan(root: &Path) -> UpdatePlan {
        let install_dir = root.join("Тест обновления");
        UpdatePlan {
            backup_dir: backup_slot_dir(&install_dir), install_dir,
            staging_dir: root.join("stage"),
            current_exe_name: "zapret2.exe".into(), staged_exe_name: "zapret2.exe".into(),
            resume_strategy: Some("custom-zip".into()), parent_pid: None,
        }
    }

    fn fake_release(dir: &Path, version: &str) {
        fs::create_dir_all(dir.join("bin")).unwrap();
        for exe in ["zapret2.exe", "zapret2-svc.exe", "zapret2-logon.exe", "bin/winws2.exe"] {
            fs::write(dir.join(exe), format!("MZ-{version}")).unwrap();
        }
    }

    fn swap_fixture() -> (PendingDownload, UpdatePlan) {
        let root = std::env::temp_dir().join(format!("zapret-swap-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let plan = test_plan(&root);
        fake_release(&plan.install_dir, "live");
        fake_release(&plan.backup_dir, "older");
        fake_release(&plan.staging_dir, "new");
        fs::write(plan.install_dir.join("installed.txt"), "keep").unwrap();
        (PendingDownload(root), plan)
    }

    fn archive_fixture(root: &Path, entries: &[(&str, &[u8])]) -> std::path::PathBuf {
        use std::io::Write;
        let file = root.join("fixture.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&file).unwrap());
        for (name, contents) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap();
        file
    }

    #[test]
    fn extraction_checks_total_budget_before_writing_any_entry() {
        let (root, _) = swap_fixture();
        let archive = archive_fixture(&root.0, &[("small.txt", b"12"), ("large.txt", b"3456")]);
        let dest = root.0.join("extracted");
        assert!(super::extract_zip_limited(&archive, &dest, 5).unwrap_err().contains("beyond 5"));
        assert!(!dest.exists(), "preflight must not leave a partially extracted tree");
        super::extract_zip_limited(&archive, &dest, 6).unwrap();
        assert_eq!(fs::read(dest.join("large.txt")).unwrap(), b"3456");
    }

    #[test]
    fn extraction_rejects_windows_aliases_devices_and_path_escapes() {
        let (root, _) = swap_fixture();
        for name in ["../escape.txt", "/root.txt", "C:/root.txt", "bin\\file.txt", "bin/../file.txt",
            "bin/./file.txt", "bin//file.txt", "bin/file.txt.", "bin/file.txt ", "bin/file:stream",
            "bin/NUL.txt", "aux", "bin/CoM1.log", "LPT9", "bin/COM¹", "LPT².txt", "CONIN$", "CONOUT$.txt",
            "bin/fi?le", "bin/fi\u{1}le", "bin//"] {
            let archive = archive_fixture(&root.0, &[("good.txt", b"good"), (name, b"bad")]);
            let dest = root.0.join("extracted");
            assert!(super::extract_zip_limited(&archive, &dest, 100).is_err(), "{name}");
            assert!(!dest.exists(), "created output before rejecting {name}");
        }
    }

    #[test]
    fn extraction_rejects_case_insensitive_duplicates_and_links() {
        use std::io::Write;
        let (root, _) = swap_fixture();
        let archive = archive_fixture(&root.0, &[("bin/data", b"one"), ("BIN/Data", b"two")]);
        let dest = root.0.join("extracted");
        assert!(super::extract_zip_limited(&archive, &dest, 100).is_err());
        assert!(!dest.exists());
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        zip.start_file("good.txt", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"good").unwrap();
        zip.add_symlink("link", "../outside", zip::write::SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap();
        assert!(super::extract_zip_limited(&archive, &dest, 100).is_err());
        assert!(!dest.exists());
    }

    #[test]
    fn extraction_accepts_nested_and_unicode_files_at_the_exact_limit() {
        let (root, _) = swap_fixture();
        let archive = archive_fixture(&root.0, &[("bin/file.txt", b"12"), ("Тест/Файл.txt", b"345")]);
        let dest = root.0.join("extracted");
        super::extract_zip_limited(&archive, &dest, 5).unwrap();
        assert_eq!(fs::read(dest.join("bin/file.txt")).unwrap(), b"12");
        assert_eq!(fs::read(dest.join("Тест/Файл.txt")).unwrap(), b"345");
    }

    #[test]
    fn extraction_bounds_writes_even_if_the_zip_header_understates_size() {
        let (root, _) = swap_fixture();
        let archive = archive_fixture(&root.0, &[("large.bin", &[b'x'; 65_536])]);
        let mut bytes = fs::read(&archive).unwrap();
        // Understate both headers while leaving the compressed data and CRC.
        // Either the ZIP reader rejects it or our bounded reader stops it.
        for (magic, offset) in [(b"PK\x03\x04", 22usize), (b"PK\x01\x02", 24usize)] {
            let pos = bytes.windows(4).position(|p| p == magic).unwrap() + offset;
            bytes[pos..pos+4].copy_from_slice(&1u32.to_le_bytes());
        }
        fs::write(&archive, bytes).unwrap();
        let dest = root.0.join("extracted");
        assert!(super::extract_zip_limited(&archive, &dest, 8).is_err());
        assert!(fs::metadata(dest.join("large.bin")).map_or(0, |m| m.len()) <= 9);
    }

    #[test]
    fn extraction_rejects_excess_entries_before_writing() {
        let (root, _) = swap_fixture();
        let archive = root.0.join("entries.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        for i in 0..16_385 {
            zip.start_file(format!("{i}.txt"), zip::write::SimpleFileOptions::default()).unwrap();
        }
        zip.finish().unwrap();
        let dest = root.0.join("extracted");
        assert_eq!(super::extract_zip_limited(&archive, &dest, 100).unwrap_err(), "Too many entries in update archive");
        assert!(!dest.exists());
    }

    fn assert_original(plan: &UpdatePlan) {
        assert_eq!(fs::read(plan.install_dir.join("zapret2.exe")).unwrap(), b"MZ-live");
        assert_eq!(fs::read(plan.install_dir.join("installed.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(plan.backup_dir.join("zapret2.exe")).unwrap(), b"MZ-older");
    }

    #[test]
    fn two_updates_keep_both_older_backups_and_the_latest_slot() {
        let (root, plan) = swap_fixture();
        for version in ["new", "next"] {
            fake_release(&plan.staging_dir, version);
            apply_plan(&plan, Duration::ZERO, |exe, target| {
                assert_eq!(fs::read_to_string(exe).unwrap(), format!("MZ-{version}"));
                assert_eq!(target, LaunchTarget::Candidate);
                assert_eq!(fs::read(plan.install_dir.join("installed.txt")).unwrap(), b"keep");
                Ok(())
            }, |_| {}).unwrap();
        }
        assert_eq!(fs::read(plan.backup_dir.join("zapret2.exe")).unwrap(), b"MZ-new");
        let mut versions: Vec<_> = fs::read_dir(&root.0).unwrap().map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".bak.previous-"))
            .map(|p| fs::read_to_string(p.join("zapret2.exe")).unwrap()).collect();
        versions.sort();
        assert_eq!(versions, ["MZ-live", "MZ-older"]);
    }

    #[test]
    fn unrelated_backup_is_never_moved_or_deleted() {
        let (root, plan) = swap_fixture();
        fs::remove_file(plan.backup_dir.join("zapret2-svc.exe")).unwrap();
        fs::write(plan.backup_dir.join("personal"), b"unique").unwrap();
        let err = apply_plan(&plan, Duration::ZERO, |_, _| Ok(()), |_| {}).unwrap_err();
        assert_eq!(err, "UPDATE_BACKUP_CONFLICT");
        assert_original(&plan);
        assert_eq!(fs::read(plan.backup_dir.join("personal")).unwrap(), b"unique");
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 3);
    }

    #[test]
    fn invalid_package_and_failed_migration_keep_both_generations() {
        for bad_package in [true, false] {
            let (_root, plan) = swap_fixture();
            if bad_package {
                fs::write(plan.staging_dir.join("zapret2-logon.exe"), b"broken").unwrap();
            } else {
                fs::create_dir(plan.staging_dir.join("installed.txt")).unwrap();
            }
            let mut calls = 0;
            let error = apply_plan(&plan, Duration::ZERO, |exe, target| {
                calls += 1;
                assert_eq!(fs::read(exe).unwrap(), b"MZ-live");
                assert_eq!(target, LaunchTarget::Restored);
                Ok(())
            }, |_| {}).unwrap_err();
            assert_eq!(calls, 1);
            assert!(error.contains(if bad_package { "UPDATE_PACKAGE_INCOMPLETE" } else { "Cannot restore" }));
            assert_original(&plan);
        }
    }

    // Windows directory handle without FILE_SHARE_DELETE: the actual OS
    // blocks rename, without involving the working program or a running EXE.
    fn pin_directory(dir: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().read(true).share_mode(3).custom_flags(0x02000000).open(dir).unwrap()
    }

    #[test]
    fn locked_source_or_staging_restores_the_previous_backup_slot() {
        for lock_stage in [false, true] {
            let (_root, plan) = swap_fixture();
            let _lock = pin_directory(if lock_stage { &plan.staging_dir } else { &plan.install_dir });
            let err = apply_plan(&plan, Duration::ZERO, |exe, target| {
                assert_eq!(fs::read(exe).unwrap(), b"MZ-live");
                assert_eq!(target, LaunchTarget::Restored);
                Ok(())
            }, |_| {}).unwrap_err();
            assert!(err.contains(if lock_stage { "Cannot move" } else { "Cannot back up" }), "{err}");
            assert_original(&plan);
        }
    }

    #[test]
    fn blocked_rollback_keeps_the_only_good_copy_and_never_relaunches() {
        let (_root, plan) = swap_fixture();
        let mut lock = None;
        let err = apply_plan(&plan, Duration::ZERO, |exe, target| {
            assert!(lock.is_none(), "unconfirmed tree was launched again");
            assert_eq!(target, LaunchTarget::Candidate);
            lock = Some(pin_directory(exe.parent().unwrap()));
            Err("launch failed".into())
        }, |_| {}).unwrap_err();
        assert!(err.contains("rollback failed"), "{err}");
        assert_eq!(fs::read(plan.backup_dir.join("zapret2.exe")).unwrap(), b"MZ-live");
        assert_eq!(fs::read(plan.backup_dir.join("installed.txt")).unwrap(), b"keep");
    }

    #[test]
    fn failed_launch_retries_only_the_restored_version() {
        let (_root, mut plan) = swap_fixture();
        plan.resume_strategy = None;
        let mut calls = 0;
        let err = apply_plan(&plan, Duration::ZERO, |_, target| {
            calls += 1;
            assert_eq!(target, if calls == 1 { LaunchTarget::Candidate } else { LaunchTarget::Restored });
            if calls == 1 { Err("launch failed".into()) } else { Ok(()) }
        }, |_| {}).unwrap_err();
        assert_eq!(calls, 2);
        assert_eq!(err, "launch failed");
        assert_original(&plan);
    }

    #[test]
    fn copy_fallback_cleans_partial_copy_and_leaves_source_untouched() {
        use std::os::windows::fs::OpenOptionsExt;
        let (root, plan) = swap_fixture();
        let dest = root.0.join("copy");
        let lock = fs::OpenOptions::new().read(true).share_mode(0)
            .open(plan.staging_dir.join("zapret2.exe")).unwrap();
        assert!(super::publish_copy(&plan.staging_dir, &dest).is_err());
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 3);
        drop(lock);
        super::publish_copy(&plan.staging_dir, &dest).unwrap();
        for dir in [&dest, &plan.staging_dir] { super::validate_package(dir).unwrap(); }
    }

    /// Exercises the production file operations on two local archives. Never
    /// launches the installed executable or looks up the real install path.
    #[test]
    #[ignore = "requires ZAPRET_TEST_BASE_ZIP and ZAPRET_TEST_CANDIDATE_ZIP"]
    fn portable_zip_upgrade_and_rollback() {
        let base = std::env::var_os("ZAPRET_TEST_BASE_ZIP").expect("ZAPRET_TEST_BASE_ZIP");
        let candidate = std::env::var_os("ZAPRET_TEST_CANDIDATE_ZIP").expect("ZAPRET_TEST_CANDIDATE_ZIP");
        exercise_zip_upgrade_and_rollback(Some(Path::new(&base)), Path::new(&candidate));
    }

    /// CI checks the actual package, without downloading or launching an old
    /// release. This synthetic starting tree does not establish 1.7.0 coverage.
    #[test]
    #[ignore = "requires ZAPRET_TEST_CANDIDATE_ZIP"]
    fn packaged_zip_upgrade_and_rollback() {
        let candidate = std::env::var_os("ZAPRET_TEST_CANDIDATE_ZIP").expect("ZAPRET_TEST_CANDIDATE_ZIP");
        exercise_zip_upgrade_and_rollback(None, Path::new(&candidate));
    }

    #[test]
    fn packaged_zip_fixture_preserves_data_and_both_backups() {
        let (root, _) = swap_fixture();
        let candidate = archive_fixture(&root.0, &[
            ("zapret2.exe", b"MZ-candidate"), ("zapret2-svc.exe", b"MZ-candidate-service"),
            ("zapret2-logon.exe", b"MZ-candidate-logon"), ("bin/winws2.exe", b"MZ-candidate-engine"),
        ]);
        exercise_zip_upgrade_and_rollback(None, &candidate);
    }

    fn exercise_zip_upgrade_and_rollback(base: Option<&Path>, candidate: &Path) {
        use super::{extract_zip, sha256_file};
        use crate::platform::settings::{AppSettings, SplitTunnelMode};
        use crate::platform::process::LuaStrategy;
        let root = std::env::temp_dir().join(format!("zapret-zip-test-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        let plan = test_plan(&root);
        let install = plan.install_dir.clone();
        let backup = plan.backup_dir.clone();
        let stage = plan.staging_dir.clone();
        fake_release(&backup, "older");
        if let Some(archive) = base { extract_zip(archive, &install).unwrap(); }
        else { fake_release(&install, "synthetic-old"); }
        extract_zip(candidate, &stage).unwrap();
        let settings = AppSettings {
            split_tunnel_mode: SplitTunnelMode::GameMode,
            last_strategy_id: Some("custom-zip".into()),
            ..Default::default()
        };
        let profile = LuaStrategy {
            id: "custom-zip".into(), name: "Личный профиль".into(), category: "custom".into(),
            engine: "winws2".into(), description: "ZIP test".into(), size_bytes: 0,
            path: "configs/custom-zip.json".into(), filename: "custom-zip.json".into(),
            custom_args: Some(vec!["--dry-run".into()]),
        };
        let data = [
            ("configs/app_settings.json", serde_json::to_vec(&settings).unwrap()),
            ("configs/custom_profiles.json", serde_json::to_vec(&[profile]).unwrap()),
            ("configs/network_profiles.json", br#"{"generation":3,"profiles":[]}"#.to_vec()),
            ("bin/lists/list-general-user.txt", b"personal.example\r\n".to_vec()),
            ("bin/lists/list-exclude-user.txt", b"except.example\r\n".to_vec()),
            ("bin/lists/ipset-exclude-user.txt", b"192.0.2.1\r\n".to_vec()),
            ("bin/lists/list-auto.txt", b"learned.example\r\n".to_vec()),
            ("installed.txt", b"zapret2-gui installer v1".to_vec()),
            ("unins012.exe", b"MZ-uninstaller-fixture".to_vec()),
            ("unins012.dat", b"uninstall-data-fixture".to_vec()),
            ("unins012.msg", b"uninstall-language-fixture".to_vec()),
        ];
        for (name, bytes) in &data {
            let file = install.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        let verify_data = |dir: &Path| {
            for (name, bytes) in &data {
                assert_eq!(fs::read(dir.join(name)).unwrap(), *bytes, "{name}");
            }
        };
        let binaries = |dir: &Path| ["zapret2.exe", "zapret2-svc.exe", "zapret2-logon.exe"]
            .map(|name| sha256_file(&dir.join(name)).unwrap());
        let original = binaries(&install);
        let candidate = binaries(&stage);
        assert_ne!(original[0], candidate[0]);
        let mut launches = 0;
        let error = apply_plan(&plan, Duration::ZERO, |_, target| {
            launches += 1;
            verify_data(&install);
            if launches == 1 {
                assert_eq!(binaries(&install), candidate);
                assert_eq!(binaries(&backup), original);
                verify_data(&backup);
                assert_eq!(target, LaunchTarget::Candidate);
                return Err("simulated launch failure".into());
            }
            assert_eq!(target, LaunchTarget::Restored);
            assert_eq!(binaries(&install), original);
            Ok(())
        }, |_| {}).unwrap_err();
        assert_eq!(error, "simulated launch failure");
        assert_eq!(launches, 2);
        assert_eq!(fs::read(backup.join("zapret2.exe")).unwrap(), b"MZ-older");
        assert_eq!(binaries(&stage), candidate);
        apply_plan(&plan, Duration::ZERO, |_, _| Ok(()), |_| {}).unwrap();
        verify_data(&install);
        verify_data(&backup);
        assert_eq!(binaries(&install), candidate);
        assert_eq!(binaries(&backup), original);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cancel_interrupts_a_stalled_download_without_cancelling_the_retry() {
        let (sender, mut receiver) = tokio::sync::watch::channel(());
        let blocked = super::cancellable::<()>(&mut receiver, std::future::pending());
        let signal = async {
            tokio::task::yield_now().await;
            sender.send_replace(());
        };
        let (outcome, _) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(blocked, signal)
        })
        .await
        .unwrap();
        assert_eq!(outcome.unwrap_err(), super::CANCELLED);
        let mut retry = sender.subscribe();
        assert_eq!(super::cancellable(&mut retry, async { Ok(42) }).await, Ok(42));
    }

    #[test]
    fn failed_download_removes_partial_files_and_leaves_siblings_alone() {
        let dir = std::env::temp_dir().join(format!("zapret-part-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let partial = dir.join("attempt");
        fs::create_dir(&partial).unwrap();
        fs::write(dir.join("keep"), b"previous").unwrap();
        {
            let _work = super::PendingDownload(partial.clone());
            let _file = fs::File::create(partial.join("asset.part")).unwrap();
        }
        assert!(!partial.exists());
        assert_eq!(fs::read(dir.join("keep")).unwrap(), b"previous");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn semver_parses_v_prefixed_tags() {
        assert_eq!(parse_semver("v1.0.10"), Some(semver::Version::new(1, 0, 10)));
        assert_eq!(parse_semver("1.0.10"), Some(semver::Version::new(1, 0, 10)));
        assert_eq!(parse_semver("v2.1"), Some(semver::Version::new(2, 1, 0)));
        assert_eq!(parse_semver("v1.0.10-rc1").unwrap().pre.as_str(), "rc1");
    }

    #[test]
    fn beta_can_upgrade_to_stable_without_offering_test_builds_or_downgrades() {
        use super::newer_stable_release;
        assert!(newer_stable_release("1.7.0-beta.1", "v1.7.0"));
        assert!(!newer_stable_release("1.7.0-beta.1", "v1.6.0"));
        assert!(!newer_stable_release("1.6.0", "v1.7.0-beta.1"));
        assert!(!newer_stable_release("1.7.0-beta.1", "v1.7.0-beta.2"));
        assert!(!newer_stable_release("1.7.0", "v1.7.0+build.2"));
        assert!(!newer_stable_release("1.7.0", "v1.8.0beta"));
    }

    #[test]
    fn semver_rejects_non_version_tags() {
        assert_eq!(parse_semver("nightly"), None);
        assert_eq!(parse_semver(""), None);
    }

    #[test]
    fn semver_orders_correctly() {
        assert!(parse_semver("v1.0.11").unwrap() > parse_semver("v1.0.10").unwrap());
        assert!(parse_semver("v1.0.9").unwrap() < parse_semver("v1.0.10").unwrap());
        assert!(parse_semver("v2.0.0").unwrap() > parse_semver("v1.99.99").unwrap());
    }

    #[test]
    fn user_list_dirs_target_the_working_bin_lists() {
        let tree = Path::new("tree");
        // bin/lists is the working directory (resolve_binaries anchors
        // there) and must be both the restore target and the first
        // source; the tree-root lists/ is only a fallback source for
        // backups written by older versions.
        assert_eq!(user_list_dest_dir(tree), tree.join("bin").join("lists"));
        assert_eq!(
            user_list_source_dirs(tree),
            vec![tree.join("bin").join("lists"), tree.join("lists")]
        );
    }

    #[test]
    fn user_list_file_names_match_the_convention() {
        assert!(is_user_list_file("list-general-user.txt"));
        assert!(is_user_list_file("list-exclude-user.txt"));
        assert!(is_user_list_file("ipset-exclude-user.txt"));
        assert!(is_user_list_file("list-auto.txt"));
        assert!(!is_user_list_file("list-general.txt"));
        assert!(!is_user_list_file("list-auto.txt.bak"));
        assert!(!is_user_list_file("user.txt"));
    }

    #[test]
    fn restore_user_data_prefers_bin_lists_and_keeps_auto() {
        let base = std::env::temp_dir().join(format!(
            "zapret2-updater-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let backup = base.join("backup");
        let install = base.join("install");
        // The live user file sits in the working bin/lists; a stale
        // namesake sits in the root lists of the same backup.
        fs::create_dir_all(backup.join("bin/lists")).unwrap();
        fs::create_dir_all(backup.join("lists")).unwrap();
        fs::write(
            backup.join("bin/lists/list-general-user.txt"),
            "live.example\r\n",
        )
        .unwrap();
        fs::write(
            backup.join("lists/list-general-user.txt"),
            "stale.example\r\n",
        )
        .unwrap();
        // An old-layout backup may hold the auto-hostlist only in the
        // root lists — the fallback source must still pick it up.
        fs::write(backup.join("lists/list-auto.txt"), "learned.example\r\n").unwrap();
        // A shipped (non-user) list must NOT be carried over.
        fs::write(backup.join("bin/lists/list-general.txt"), "shipped\r\n").unwrap();
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(backup.join("configs")).unwrap();
        fs::write(backup.join("configs/network_profiles.json"), "local-profile").unwrap();
        for name in ["installed.txt", "unins001.exe", "unins001.dat", "unins001.msg", "unins-custom.exe"] {
            fs::write(backup.join(name), name).unwrap();
        }

        restore_user_data(&backup, &install).unwrap();
        assert_eq!(fs::read_to_string(install.join("configs/network_profiles.json")).unwrap(), "local-profile");
        for name in ["installed.txt", "unins001.exe", "unins001.dat", "unins001.msg"] {
            assert_eq!(fs::read_to_string(install.join(name)).unwrap(), name);
        }
        assert!(!install.join("unins-custom.exe").exists());

        let dest = install.join("bin/lists");
        assert_eq!(
            fs::read_to_string(dest.join("list-general-user.txt")).unwrap(),
            "live.example\r\n",
            "the bin/lists copy must win over the root-lists namesake"
        );
        assert_eq!(
            fs::read_to_string(dest.join("list-auto.txt")).unwrap(),
            "learned.example\r\n",
            "the fallback source must restore list-auto.txt"
        );
        assert!(!dest.join("list-general.txt").exists());
        assert!(
            !install.join("lists").exists(),
            "the new tree's root lists must stay untouched"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn backup_slot_dir_appends_bak_to_install_name() {
        let install = Path::new("apps").join("zapret2");
        assert_eq!(
            backup_slot_dir(&install),
            Path::new("apps").join("zapret2.bak")
        );
    }

    #[test]
    fn rescue_copies_missing_user_lists_from_backup_bin_lists() {
        let base = std::env::temp_dir().join(format!(
            "zapret2-updater-test-{}-rescue-a",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let backup = base.join("backup");
        let install = base.join("install");
        // The stranded live user files sit in the backup's working
        // lists dir; a stale namesake sits in its root lists.
        fs::create_dir_all(backup.join("bin/lists")).unwrap();
        fs::create_dir_all(backup.join("lists")).unwrap();
        fs::write(
            backup.join("bin/lists/list-general-user.txt"),
            "live.example\r\n",
        )
        .unwrap();
        fs::write(
            backup.join("lists/list-general-user.txt"),
            "stale.example\r\n",
        )
        .unwrap();
        fs::write(backup.join("bin/lists/list-exclude-user.txt"), "x.example\r\n").unwrap();
        // The fresh install ships an empty working lists dir.
        fs::create_dir_all(install.join("bin/lists")).unwrap();

        let rescued = rescue_user_lists_from_backup(&install, &backup);

        assert_eq!(rescued, 2);
        let dest = install.join("bin/lists");
        assert_eq!(
            fs::read_to_string(dest.join("list-general-user.txt")).unwrap(),
            "live.example\r\n",
            "the bin/lists copy must win over the root-lists namesake"
        );
        assert_eq!(
            fs::read_to_string(dest.join("list-exclude-user.txt")).unwrap(),
            "x.example\r\n"
        );
        // Idempotency: a second launch finds everything in place.
        assert_eq!(rescue_user_lists_from_backup(&install, &backup), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rescue_never_overwrites_existing_working_files() {
        let base = std::env::temp_dir().join(format!(
            "zapret2-updater-test-{}-rescue-b",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let backup = base.join("backup");
        let install = base.join("install");
        fs::create_dir_all(backup.join("bin/lists")).unwrap();
        fs::write(
            backup.join("bin/lists/list-general-user.txt"),
            "old.example\r\n",
        )
        .unwrap();
        // The working copy is fresher than the backup one and must win.
        fs::create_dir_all(install.join("bin/lists")).unwrap();
        fs::write(
            install.join("bin/lists/list-general-user.txt"),
            "fresh.example\r\n",
        )
        .unwrap();

        let rescued = rescue_user_lists_from_backup(&install, &backup);

        assert_eq!(rescued, 0);
        assert_eq!(
            fs::read_to_string(install.join("bin/lists/list-general-user.txt")).unwrap(),
            "fresh.example\r\n"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rescue_falls_back_to_backup_root_lists() {
        let base = std::env::temp_dir().join(format!(
            "zapret2-updater-test-{}-rescue-c",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let backup = base.join("backup");
        let install = base.join("install");
        // An old-layout backup holds the learned auto-hostlist only in
        // the tree-root lists.
        fs::create_dir_all(backup.join("lists")).unwrap();
        fs::write(backup.join("lists/list-auto.txt"), "learned.example\r\n").unwrap();
        fs::create_dir_all(&install).unwrap();

        let rescued = rescue_user_lists_from_backup(&install, &backup);

        assert_eq!(rescued, 1);
        assert_eq!(
            fs::read_to_string(install.join("bin/lists/list-auto.txt")).unwrap(),
            "learned.example\r\n"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rescue_without_backup_is_a_quiet_noop() {
        let base = std::env::temp_dir().join(format!(
            "zapret2-updater-test-{}-rescue-d",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let install = base.join("install");
        fs::create_dir_all(install.join("bin/lists")).unwrap();

        // No backup slot at all (fresh install / manual zip update).
        assert_eq!(
            rescue_user_lists_from_backup(&install, &base.join("backup")),
            0
        );
        assert!(fs::read_dir(install.join("bin/lists"))
            .unwrap()
            .next()
            .is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rescue_ignores_shipped_lists() {
        let base = std::env::temp_dir().join(format!(
            "zapret2-updater-test-{}-rescue-e",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let backup = base.join("backup");
        let install = base.join("install");
        fs::create_dir_all(backup.join("bin/lists")).unwrap();
        fs::write(backup.join("bin/lists/list-general.txt"), "old-shipped\r\n").unwrap();
        fs::write(backup.join("bin/lists/ipset-all.txt"), "old-shipped\r\n").unwrap();
        // The fresh install's factory lists must stay exactly as shipped.
        fs::create_dir_all(install.join("bin/lists")).unwrap();
        fs::write(install.join("bin/lists/list-general.txt"), "new-shipped\r\n").unwrap();

        let rescued = rescue_user_lists_from_backup(&install, &backup);

        assert_eq!(rescued, 0);
        let dest = install.join("bin/lists");
        assert_eq!(
            fs::read_to_string(dest.join("list-general.txt")).unwrap(),
            "new-shipped\r\n"
        );
        assert!(!dest.join("ipset-all.txt").exists());
        let _ = fs::remove_dir_all(&base);
    }
}
