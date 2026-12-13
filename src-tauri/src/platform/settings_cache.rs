//! Shared by the GUI and service builds on Windows and Linux.
use super::{decode_settings, get_settings_file_path, save_settings, AppSettings};
use parking_lot::Mutex;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

struct Snapshot {
    path: PathBuf,
    stamp: Option<(SystemTime, u64)>,
    settings: Arc<AppSettings>,
}

static CACHE: Mutex<Option<Snapshot>> = Mutex::new(None);

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// Read-only callers share the snapshot, including large domain and application lists.
pub fn settings_snapshot() -> Arc<AppSettings> {
    let path = get_settings_file_path();
    let mut cache = CACHE.lock();
    let before = stamp(&path);
    if let Some(current) = cache.as_ref() {
        if current.path == path && current.stamp == before {
            return current.settings.clone();
        }
    }
    let settings = match read_settings_from_disk(&path, false) {
        Ok(settings) => Arc::new(settings),
        Err(_) => return cache.as_ref().filter(|s| s.path == path)
            .map(|s| s.settings.clone()).unwrap_or_default(),
    };
    // A concurrent atomic rename must not associate old contents with a new stamp.
    if before == stamp(&path) {
        *cache = Some(Snapshot { path, stamp: before, settings: settings.clone() });
    }
    settings
}

pub fn load_settings() -> AppSettings {
    (*settings_snapshot()).clone()
}

fn read_settings_from_disk(path: &Path, writing: bool) -> Result<AppSettings, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AppSettings::default()),
        Err(e) => return Err(format!("Cannot read settings: {e}")),
    };
    match serde_json::from_slice(&bytes) {
        Ok(settings) => Ok(decode_settings(settings)),
        // Only a writer holding the file lock can safely quarantine a corrupt file.
        Err(e) if writing => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            let backup = path.with_extension(format!("json.corrupt-{now}"));
            fs::rename(path, &backup).map_err(|err| format!("Cannot back up invalid settings: {err}"))?;
            eprintln!("Invalid settings ({e}), moved to {}", backup.display());
            Ok(AppSettings::default())
        }
        Err(e) => Err(format!("Invalid settings: {e}")),
    }
}

pub fn update_settings<R>(edit: impl FnOnce(&mut AppSettings) -> R) -> Result<R, String> {
    update_at(&get_settings_file_path(), edit)
}

fn update_at<R>(path: &Path, edit: impl FnOnce(&mut AppSettings) -> R) -> Result<R, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // Atomic replacement changes the JSON file's identity. Lock a stable sibling
    // through the whole read/modify/rename sequence, including across processes.
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(path.with_extension("lock")).map_err(|e| format!("settings lock: {e}"))?;
    lock.lock().map_err(|e| format!("settings lock: {e}"))?;
    let mut settings = read_settings_from_disk(path, true)?;
    let result = edit(&mut settings);
    save_settings(path, &settings)?;
    *CACHE.lock() = Some(Snapshot {
        path: path.to_owned(), stamp: stamp(path), settings: Arc::new(settings),
    });
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_writers_preserve_each_others_changes() {
        let dir = std::env::temp_dir().join(format!("zapret-settings-{}", std::process::id()));
        let path = dir.join("app_settings.json");
        std::thread::scope(|scope| {
            for index in 0..8 {
                let path = &path;
                scope.spawn(move || update_at(path, |s| s.app_split_list.push(index.to_string())).unwrap());
            }
        });
        let settings = read_settings_from_disk(&path, false).unwrap();
        fs::write(&path, b"{interrupted").unwrap();
        assert!(read_settings_from_disk(&path, false).is_err());
        assert!(path.exists());
        update_at(&path, |s| s.notifications_enabled = false).unwrap();
        assert!(fs::read_dir(&dir).unwrap().flatten().any(|entry| {
            entry.file_name().to_string_lossy().contains(".corrupt-")
                && fs::read(entry.path()).unwrap() == b"{interrupted"
        }));
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(settings.app_split_list.len(), 8);
    }
}
