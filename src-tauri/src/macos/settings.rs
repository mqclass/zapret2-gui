use super::strategy::{parse_domains, MAX_LIST_BYTES};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tempfile::NamedTempFile;

const AGENT_LABEL: &str = "com.zapret2gui.gui";
const GOOGLE_LIST: &str = include_str!("../../../lists/list-google.txt");
const GENERAL_LIST: &str = include_str!("../../../lists/list-general.txt");
const UPSTREAM_LISTS: [&str; 2] = [
    "https://raw.githubusercontent.com/Flowseal/zapret-discord-youtube/main/lists/list-google.txt",
    "https://raw.githubusercontent.com/Flowseal/zapret-discord-youtube/main/lists/list-general.txt",
];

fn list_path(home: &Path) -> PathBuf {
    home.join("Library/Application Support/zapret2/lists/domains.txt")
}

pub(crate) fn default_list() -> String {
    combine_lists(GOOGLE_LIST, GENERAL_LIST)
}

fn combine_lists(google: &str, general: &str) -> String {
    format!("{}\n\n{}\n", google.trim(), general.trim())
}

pub(crate) fn load_list(home: &Path) -> Result<String, String> {
    match File::open(list_path(home)) {
        Ok(file) => {
            let mut contents = String::new();
            file.take((MAX_LIST_BYTES + 1) as u64)
                .read_to_string(&mut contents)
                .map_err(|error| format!("Could not read the domain list: {error}"))?;
            if contents.len() > MAX_LIST_BYTES {
                return Err("The saved domain list is too large".into());
            }
            Ok(contents)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(default_list()),
        Err(error) => Err(error.to_string()),
    }
}

pub(crate) fn save_list(home: &Path, contents: &str) -> Result<(), String> {
    parse_domains(contents)?;
    atomic_write(&list_path(home), contents.as_bytes())
        .map_err(|error| format!("Could not save the domain list: {error}"))
}

pub(crate) async fn download_list() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| error.to_string())?;
    let (google, general) = tokio::try_join!(
        download_one(&client, UPSTREAM_LISTS[0]),
        download_one(&client, UPSTREAM_LISTS[1])
    )?;
    let contents = combine_lists(&google, &general);
    parse_domains(&contents)?;
    Ok(contents)
}

async fn download_one(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| format!("Could not download the domain list: {error}"))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if chunk.len() > MAX_LIST_BYTES - bytes.len() {
            return Err("The downloaded domain list is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("No parent directory"))?;
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn agent_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{AGENT_LABEL}.plist"))
}

pub(crate) fn autostart_enabled(home: &Path) -> bool {
    agent_path(home).is_file()
}

fn bundled_application(executable: &Path) -> Option<&Path> {
    let macos = executable.parent().filter(|path| path.ends_with("MacOS"))?;
    let contents = macos.parent().filter(|path| path.ends_with("Contents"))?;
    contents
        .parent()
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
}

pub(crate) fn set_autostart(home: &Path, enabled: bool) -> Result<(), String> {
    let path = agent_path(home);
    if enabled {
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let app = bundled_application(&executable)
            .and_then(Path::to_str)
            .ok_or("Move zapret2.app to Applications before enabling login launch")?;
        let mut document = plist::Dictionary::new();
        document.insert("Label".into(), AGENT_LABEL.into());
        document.insert("RunAtLoad".into(), true.into());
        document.insert(
            "ProgramArguments".into(),
            plist::Value::Array(
                ["/usr/bin/open", "-g", "--", app, "--args", "--background"]
                    .into_iter()
                    .map(plist::Value::from)
                    .collect(),
            ),
        );
        let mut bytes = Vec::new();
        plist::to_writer_xml(&mut bytes, &document).map_err(|error| error.to_string())?;
        atomic_write(&path, &bytes).map_err(|error| error.to_string())?;
    } else {
        let service = format!("gui/{}/{AGENT_LABEL}", unsafe { libc::geteuid() });
        let loaded = Command::new("/bin/launchctl")
            .args(["print", &service])
            .output()
            .map_err(|error| error.to_string())?
            .status
            .success();
        if loaded {
            let output = Command::new("/bin/launchctl")
                .args(["bootout", &service])
                .output()
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
            }
        }
        if let Err(error) = fs::remove_file(&path) {
            if error.kind() != io::ErrorKind::NotFound {
                return Err(error.to_string());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_valid_and_save_is_atomic_on_validation_failure() {
        let home = tempfile::tempdir().unwrap();
        let original = load_list(home.path()).unwrap();
        let domains = parse_domains(&original).unwrap();
        assert!(domains.iter().any(|entry| entry == "youtube.com"));
        assert!(domains.iter().any(|entry| entry == "discord.com"));
        let edited = "# custom\n^youtube.com\n";
        save_list(home.path(), edited).unwrap();
        assert!(save_list(home.path(), "--arbitrary option").is_err());
        assert_eq!(load_list(home.path()).unwrap(), edited);
        assert!(list_path(home.path()).is_file());
    }

    #[test]
    fn resolves_only_an_app_bundle_for_launch_agent() {
        let executable = Path::new("/Applications/zapret2 testing.app/Contents/MacOS/zapret2");
        assert_eq!(
            bundled_application(executable),
            Some(Path::new("/Applications/zapret2 testing.app"))
        );
        assert_eq!(
            bundled_application(Path::new("/tmp/build/debug/zapret2")),
            None
        );
        assert_eq!(
            agent_path(Path::new("/Users/test")),
            Path::new("/Users/test/Library/LaunchAgents/com.zapret2gui.gui.plist")
        );
    }
}
