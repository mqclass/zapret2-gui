//! Local appearance of the Slint client. Keep the on-disk schema independent of the service.
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const THEMES: [&str; 3] = ["рассвет", "сумерки", "лагуна"];
const MAX_BYTES: u64 = 4096;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Preferences {
    pub theme: i32,
    pub collapsed: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    theme: String,
    collapsed: bool,
}

fn path() -> io::Result<PathBuf> {
    let root = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "missing absolute LOCALAPPDATA"))?;
    Ok(root.join("Nezapretka").join("Labs").join("native-ui.json"))
}

impl Preferences {
    pub fn load() -> Self {
        path()
            .and_then(|path| Self::read(&path))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save(self) -> io::Result<()> {
        self.save_to(&path()?)
    }

    // Only a missing file is safe to create. Keep parse and I/O errors visible to save_to.
    fn read(path: &Path) -> io::Result<Option<Self>> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !metadata.is_file() || metadata.len() > MAX_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid preferences file",
            ));
        }

        // The file may have grown since the metadata check. Never parse a truncated prefix.
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        // Serde also accepts positional arrays for structs; this format requires named fields.
        if bytes.len() as u64 > MAX_BYTES || !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "invalid preferences object",
            ));
        }
        let stored: Stored = serde_json::from_slice(&bytes)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
        let theme = THEMES
            .iter()
            .position(|&name| name == stored.theme)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "unknown theme"))?;
        Ok(Some(Self {
            theme: theme as i32,
            collapsed: stored.collapsed,
        }))
    }

    fn save_to(self, path: &Path) -> io::Result<()> {
        let theme = THEMES
            .get(self.theme as usize)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid theme index"))?;
        if Self::read(path)? == Some(self) {
            return Ok(());
        }
        let data = serde_json::to_vec(&Stored {
            theme: theme.to_string(),
            collapsed: self.collapsed,
        })?;
        fs::create_dir_all(path.parent().ok_or(ErrorKind::InvalidInput)?)?;
        replace(path, &data)
    }
}

fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    // A sibling keeps rename on the same volume. On Windows fs::rename replaces the
    // destination in one operation; never remove the old file first.
    for slot in 0..16 {
        let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), slot));
        let mut file = match File::create_new(&temp) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let written = file.write_all(data).and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return result;
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "no free preferences temporary file",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let dir =
                    env::temp_dir().join(format!("native-ui-test-{}-{id}", std::process::id()));
                match fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("cannot create test directory: {e}"),
                }
            }
        }

        fn path(&self) -> PathBuf {
            self.0.join("Labs").join("native-ui.json")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stores_only_theme_name_and_menu_choice() {
        let dir = TempDir::new();
        let path = dir.path();
        assert_eq!(Preferences::read(&path).unwrap(), None);
        assert!(!path.parent().unwrap().exists());
        for (theme, name) in [(0, "рассвет"), (1, "сумерки"), (2, "лагуна")] {
            for collapsed in [false, true] {
                let prefs = Preferences { theme, collapsed };
                prefs.save_to(&path).unwrap();
                assert_eq!(Preferences::read(&path).unwrap(), Some(prefs));
                let json: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                assert_eq!(
                    json,
                    serde_json::json!({"theme": name, "collapsed": collapsed})
                );
            }
        }
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn equivalent_json_is_left_untouched() {
        let dir = TempDir::new();
        let path = dir.path();
        fs::create_dir(path.parent().unwrap()).unwrap();
        let original = r#" { "collapsed": false, "theme": "рассвет" } "#;
        fs::write(&path, original).unwrap();
        Preferences::default().save_to(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn preserves_unknown_malformed_and_oversized_files() {
        let dir = TempDir::new();
        let path = dir.path();
        fs::create_dir(path.parent().unwrap()).unwrap();
        let mut oversized = r#"{"theme":"лагуна","collapsed":true}"#.as_bytes().to_vec();
        oversized.resize(MAX_BYTES as usize + 1, b' ');
        for data in [
            r#"{"theme":"лагуна","collapsed":true,"version":2}"#.as_bytes(),
            r#"{"theme":"новая","collapsed":false}"#.as_bytes(),
            r#"{"theme":"лагуна"}"#.as_bytes(),
            r#"["лагуна",true]"#.as_bytes(),
            b"{",
            b"\xff",
            &oversized,
        ] {
            fs::write(&path, data).unwrap();
            assert_eq!(
                Preferences::read(&path).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert!(Preferences::default().save_to(&path).is_err());
            assert_eq!(fs::read(&path).unwrap(), data);
        }
    }

    #[test]
    fn invalid_theme_indices_do_not_create_files() {
        let dir = TempDir::new();
        let path = dir.path();
        for theme in [-1, 3] {
            let prefs = Preferences {
                theme,
                collapsed: true,
            };
            assert_eq!(
                prefs.save_to(&path).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
        assert!(!path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn blocked_replace_keeps_old_file_and_removes_temp() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new();
        let path = dir.path();
        Preferences::default().save_to(&path).unwrap();
        let _reader = File::options()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap(); // FILE_SHARE_READ
        let changed = Preferences {
            theme: 2,
            collapsed: true,
        };
        assert!(changed.save_to(&path).is_err());
        assert_eq!(
            Preferences::read(&path).unwrap(),
            Some(Preferences::default())
        );
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
}
