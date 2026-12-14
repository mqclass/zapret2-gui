//! High-Performance Persistent File Logger for zapret2 Supervisor
//!
//! Features:
//! - Thread-safe, buffered disk persistence for engine & supervisor events.
//! - Automatic directory detection (`./logs` adjacent to executable or working directory).
//! - Graceful fallback to `%LOCALAPPDATA%\zapret2\logs` if the working directory is read-only.
//! - Timestamped ISO formatting: `[YYYY-MM-DD HH:MM:SS.mmm] [LEVEL] message`.
//! - File rotation when log size exceeds 5 MB (preserves previous log as `.old`).
//! - Native Windows Explorer integration (`open_logs_folder`).

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use parking_lot::Mutex;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// Creation flag to spawn helper processes without a console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Maximum log file size before rotation (5 MB).
const MAX_LOG_SIZE_BYTES: u64 = 5 * 1024 * 1024;

// Child output can use a Windows code page and can arrive without a newline.
// Bound both the raw scratch buffer and the decoded message kept in the ring.
const MAX_LINE_BYTES: usize = 8 * 1024;
pub(crate) const TRUNCATED: &str = " … [truncated]";

pub(super) fn bounded_message(text: &str) -> String {
    if text.len() <= MAX_LINE_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_LINE_BYTES - TRUNCATED.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TRUNCATED}", &text[..end])
}

/// Drain the entire line even after reaching the cap. Otherwise the tail would
/// be logged as a separate message and could hide the next real diagnostic.
pub(super) async fn read_engine_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    scratch: &mut Vec<u8>,
) -> std::io::Result<Option<String>> {
    scratch.clear();
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if scratch.is_empty() {
                return Ok(None);
            }
            break;
        }
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let len = newline.unwrap_or(chunk.len());
        // One extra byte distinguishes an exact fit followed by CRLF from
        // truncation. Keep another so a discarded tail cannot look like CRLF.
        let keep = len.min(MAX_LINE_BYTES + 2 - scratch.len());
        scratch.extend_from_slice(&chunk[..keep]);
        reader.consume(len + usize::from(newline.is_some()));
        if newline.is_some() {
            if scratch.last() == Some(&b'\r') {
                scratch.pop();
            }
            break;
        }
    }
    Ok(Some(bounded_message(&String::from_utf8_lossy(scratch))))
}

/// Central file logger singleton for the supervisor.
pub struct FileLogger {
    log_dir: PathBuf,
    current_file: PathBuf,
    writer: Mutex<Option<BufWriter<File>>>,
    bytes_written: AtomicUsize,
    dirty: Arc<tokio::sync::Notify>,
}

impl FileLogger {
    /// Initializes the file logger, creating the logs folder and rotating stale logs if needed.
    pub fn new() -> Self {
        let log_dir = Self::resolve_log_directory();
        let _ = fs::create_dir_all(&log_dir);
        Self::in_directory(log_dir)
    }

    fn in_directory(log_dir: PathBuf) -> Self {
        let current_file = log_dir.join("zapret2.log");
        let initial_bytes = current_file.metadata().map(|m| m.len() as usize).unwrap_or(0);

        let file_opt = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&current_file)
            .ok();

        let logger = Self {
            log_dir,
            current_file,
            writer: Mutex::new(file_opt.map(BufWriter::new)),
            bytes_written: AtomicUsize::new(initial_bytes),
            dirty: Arc::default(),
        };

        logger.write_entry("INFO", "=== zapret2 Supervisor Logging Session Started ===");
        logger
    }

    /// Schedule one flush after the first buffered write. A quiet supervisor
    /// doesn't need a periodic timer. The task never owns the last writer.
    pub fn spawn_flush_worker(self: &Arc<Self>) {
        self.spawn_flush_worker_after(std::time::Duration::from_secs(5));
    }

    fn spawn_flush_worker_after(self: &Arc<Self>, delay: std::time::Duration) {
        let logger = Arc::downgrade(self);
        let dirty = self.dirty.clone();
        tokio::spawn(async move {
            loop {
                dirty.notified().await;
                if logger.strong_count() == 0 { break; }
                tokio::time::sleep(delay).await;
                let Some(writer) = logger.upgrade() else { break };
                writer.flush();
            }
        });
    }

    /// Resolves the optimal log directory.
    ///
    /// SECURITY (L-5): `%LOCALAPPDATA%` is preferred — it is per-user with a
    /// restrictive default ACL. Whichever directory is chosen, its ACL is
    /// locked down to the current user + SYSTEM + Administrators, because logs
    /// contain adapter names, DNS configuration and full engine arguments.
    fn resolve_log_directory() -> PathBuf {
        // 1. Per-user LocalAppData (restrictive ACL by default)
        if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
            let app_logs = PathBuf::from(local_appdata).join("zapret2").join("logs");
            if fs::create_dir_all(&app_logs).is_ok() {
                Self::harden_log_dir_acl(&app_logs);
                return app_logs;
            }
        }

        // 2. Adjacent to current executable (portable installs)
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(parent) = exe_path.parent() {
                let candidate = parent.join("logs");
                if fs::create_dir_all(&candidate).is_ok() {
                    Self::harden_log_dir_acl(&candidate);
                    return candidate;
                }
            }
        }

        // 3. Last resort: temp dir (potentially shared) — locked down explicitly.
        let tmp = std::env::temp_dir().join("zapret2-logs");
        if fs::create_dir_all(&tmp).is_ok() {
            Self::harden_log_dir_acl(&tmp);
        }
        tmp
    }

    /// Restricts a log directory to the current user (plus SYSTEM and
    /// Administrators on Windows). Best-effort: failures are ignored
    /// and the directory remains usable.
    ///
    /// Windows: ACL rewrite via icacls (inheritance removed).
    /// Unix: mode 0700 — the owner-only directory is the direct analog.
    fn harden_log_dir_acl(dir: &Path) {
        #[cfg(windows)]
        {
            let username = std::env::var("USERNAME").unwrap_or_else(|_| "Administrators".to_string());
            let dir_str = dir.to_string_lossy().to_string();
            let _ = std::process::Command::new(crate::platform::system32("icacls.exe"))
                .args([
                    dir_str.as_str(),
                    "/inheritance:r",
                    "/grant:r",
                    "*S-1-5-18:(OI)(CI)F", // SYSTEM
                    "*S-1-5-32-544:(OI)(CI)F", // Administrators
                    &format!("{}:(OI)(CI)F", username),
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }

    /// Formats current time into readable string `YYYY-MM-DD HH:MM:SS.mmm` (UTC).
    ///
    /// Uses Howard Hinnant's civil-from-days algorithm — no heavy date dependencies.
    fn format_now() -> String {
        let now = SystemTime::now();
        let since_epoch = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let total_secs = since_epoch.as_secs();
        let millis = since_epoch.subsec_millis();

        let s = total_secs % 60;
        let m = (total_secs / 60) % 60;
        let h = (total_secs / 3600) % 24;

        let (year, month, day) = Self::civil_from_days(total_secs / 86400);

        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", year, month, day, h, m, s, millis)
    }

    /// Converts days since the Unix epoch to a (year, month, day) calendar date.
    fn civil_from_days(z: u64) -> (i64, u32, u32) {
        let z = z as i64 + 719468;
        let era = z.div_euclid(146097);
        let doe = z.rem_euclid(146097); // day of era [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // year of era [0, 399]
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of year [0, 365]
        let mp = (5 * doy + 2) / 153; // month of [Mar=0 .. Feb=11]
        let d = doy - (153 * mp + 2) / 5 + 1; // day of month [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // calendar month [1, 12]
        (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
    }

    /// Appends a structured log entry to `zapret2.log`, triggering rotation if size exceeds limit.
    ///
    /// Batch normal traffic in memory. Preserve errors immediately even on abrupt exit.
    pub fn write_entry(&self, level: &str, message: &str) {
        let timestamp = Self::format_now();
        let level = level.to_ascii_uppercase();
        let line = format!("[{timestamp}] [{level}] {message}\n");
        let line_bytes = line.as_bytes();

        let mut guard = self.writer.lock();
        if let Some(file) = guard.as_mut() {
            let was_empty = file.buffer().is_empty();
            if file.write_all(line_bytes).is_ok() {
                let current_size = self.bytes_written.fetch_add(line_bytes.len(), Ordering::Relaxed) + line_bytes.len();

                // Rotate log if it exceeds MAX_LOG_SIZE_BYTES
                if current_size as u64 >= MAX_LOG_SIZE_BYTES {
                    // Flush before rotating so no buffered data is lost in the rename.
                    let _ = file.flush();
                    Self::rotate_locked(&mut guard, &self.log_dir, &self.current_file);
                    self.bytes_written.store(0, Ordering::Relaxed);
                } else if matches!(level.as_str(), "ERROR" | "STDERR") {
                    let _ = file.flush();
                } else if was_empty && !file.buffer().is_empty() {
                    self.dirty.notify_one();
                }
            }
        }
    }

    /// Performs the log rotation; caller must hold the writer lock.
    fn rotate_locked(
        guard: &mut parking_lot::MutexGuard<Option<BufWriter<File>>>,
        log_dir: &Path,
        current_file: &Path,
    ) {
        **guard = None;

        let old_file = log_dir.join("zapret2.log.old");
        let _ = fs::remove_file(&old_file);
        let _ = fs::rename(current_file, &old_file);

        let new_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(current_file)
            .ok();

        **guard = new_file.map(BufWriter::new);
    }

    /// Pass buffered lines to the OS.
    pub fn flush(&self) {
        if let Some(file) = self.writer.lock().as_mut() {
            let _ = file.flush();
        }
    }

    /// Retrieves the path to the current log file.
    pub fn get_log_file_path(&self) -> PathBuf {
        self.flush();
        self.current_file.clone()
    }

    /// Resolves the log directory for read-only consumers (e.g. the "open
    /// logs folder" button): same lookup order as resolve_log_directory,
    /// but without re-hardening the ACL (icacls subprocess) or opening the
    /// log file. Previously the button constructed a throwaway FileLogger
    /// on every click, which re-ran icacls, appended a session-start line
    /// to zapret2.log and held a second file handle; any failure in that
    /// chain failed the click silently.
    pub fn log_dir_path() -> PathBuf {
        if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
            let app_logs = PathBuf::from(local_appdata).join("zapret2").join("logs");
            if app_logs.is_dir() || fs::create_dir_all(&app_logs).is_ok() {
                return app_logs;
            }
        }
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(parent) = exe_path.parent() {
                let candidate = parent.join("logs");
                if candidate.is_dir() || fs::create_dir_all(&candidate).is_ok() {
                    return candidate;
                }
            }
        }
        let tmp = std::env::temp_dir().join("zapret2-logs");
        let _ = fs::create_dir_all(&tmp);
        tmp
    }

    /// Opens a directory in Windows Explorer, falling back to PATH lookup
    /// if the System32 path spawn fails. Returns the opened directory.
    pub fn open_dir_in_explorer(dir: &Path) -> Result<PathBuf, String> {
        #[cfg(target_os = "windows")]
        {
            let spawn = std::process::Command::new(crate::platform::system32("explorer.exe"))
                .arg(dir)
                .spawn()
                .or_else(|_| std::process::Command::new("explorer.exe").arg(dir).spawn());
            spawn.map_err(|e| format!("Failed to open Explorer: {}", e))?;
            Ok(dir.to_path_buf())
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = dir;
            Ok(dir.to_path_buf())
        }
    }

    /// Opens the resolved log directory in Explorer without constructing
    /// a logger (no icacls, no file open). Used by the logs-folder button
    /// in remote (svc) mode, where no GUI-side logger exists.
    pub fn open_log_dir_in_explorer() -> Result<PathBuf, String> {
        let dir = Self::log_dir_path();
        Self::open_dir_in_explorer(&dir)
    }

    /// Retrieves the log directory.
    #[allow(dead_code)]
    pub fn get_log_dir(&self) -> PathBuf {
        self.log_dir.clone()
    }

    /// Opens the logs directory in Windows Explorer.
    pub fn open_in_explorer(&self) -> Result<PathBuf, String> {
        self.flush();
        Self::open_dir_in_explorer(&self.log_dir)
    }
}

impl Drop for FileLogger {
    fn drop(&mut self) {
        self.dirty.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn engine_log_survives_invalid_bytes_and_drains_oversized_lines() {
        let mut data = b"bad\xffbyte\r\n\n".to_vec();
        data.extend_from_slice("я".repeat(MAX_LINE_BYTES / 2).as_bytes());
        data.extend_from_slice(b"\r\n");
        data.extend_from_slice("京".repeat(100_000).as_bytes());
        data.extend_from_slice(b"\nnext error\nlast line");
        let mut reader = tokio::io::BufReader::with_capacity(37, data.as_slice());
        let mut scratch = Vec::new();
        for expected in ["bad�byte", ""] {
            assert_eq!(read_engine_line(&mut reader, &mut scratch).await.unwrap().as_deref(), Some(expected));
        }
        let exact = read_engine_line(&mut reader, &mut scratch).await.unwrap().unwrap();
        assert_eq!(exact, "я".repeat(MAX_LINE_BYTES / 2));
        let long = read_engine_line(&mut reader, &mut scratch).await.unwrap().unwrap();
        assert!(long.len() <= MAX_LINE_BYTES && long.ends_with(TRUNCATED));
        assert!(!long.contains('�'));
        assert!(scratch.len() <= MAX_LINE_BYTES + 2);
        for expected in [Some("next error"), Some("last line"), None] {
            assert_eq!(read_engine_line(&mut reader, &mut scratch).await.unwrap().as_deref(), expected);
        }
    }

    #[tokio::test]
    async fn buffered_log_is_flushed_after_a_write_without_an_idle_poll() {
        let dir = std::env::temp_dir().join(format!("zapret-log-flush-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let logger = Arc::new(FileLogger::in_directory(dir.clone()));
        let path = logger.current_file.clone();
        logger.write_entry("INFO", "flush verification marker");
        logger.spawn_flush_worker_after(std::time::Duration::from_millis(5));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                if fs::read_to_string(&path).is_ok_and(|contents| contents.contains("flush verification marker")) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }).await.unwrap();
        drop(logger);
        fs::remove_dir_all(dir).unwrap();
    }
}
