//! Local network identity and a bounded history of verified strategies.
//! Raw Windows network identifiers never leave this module or reach disk.
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_PROFILES: usize = 24;
const PROFILE_TTL: u64 = 7 * 86400;
static STORE_LOCK: Mutex<()> = Mutex::new(());
static LAST_NETWORK: Mutex<Option<Option<String>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EconomyMode {
    #[default]
    Auto,
    On,
    Off,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Profile {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    signature: String,
    #[serde(default)]
    verified_at: u64,
    #[serde(default)]
    services: BTreeMap<String, ServiceVerification>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct ServiceVerification {
    strategy: String,
    signature: String,
    verified_at: u64,
}

pub struct StrategySuccess {
    pub strategy: String,
    pub youtube: bool,
    // Gateway and CDN; this does not establish voice connectivity.
    pub discord: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Store {
    #[serde(default)]
    secret: String,
    #[serde(default)]
    economy: EconomyMode,
    #[serde(default)]
    profiles: Vec<Profile>,
    #[serde(default)]
    generation: u64,
}

#[derive(Debug, Serialize)]
pub struct NetworkContext {
    pub id: Option<String>,
    pub kind: String,
    pub metered: Option<bool>,
    pub economy_mode: EconomyMode,
    pub economy: bool,
    pub label: String,
    pub preferred_strategy: Option<String>,
    pub preferred_strategies: BTreeMap<String, String>,
    pub verified_at: Option<u64>,
}

struct Observation {
    identity: Option<String>,
    kind: &'static str,
    metered: Option<bool>,
}

fn path() -> PathBuf {
    crate::platform::settings::get_settings_file_path().with_file_name("network_profiles.json")
}

fn load(path: &Path) -> Result<Store, String> {
    match fs::read(path) {
        Ok(bytes) if bytes.len() <= 128 * 1024 => {
            serde_json::from_slice(&bytes).map_err(|_| "NETWORK_STORAGE".into())
        }
        Ok(_) => Err("NETWORK_STORAGE".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(_) => Err("NETWORK_STORAGE".into()),
    }
}

fn save(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|_| "NETWORK_STORAGE")?;
    }
    let bytes = serde_json::to_vec_pretty(store).map_err(|_| "NETWORK_STORAGE")?;
    crate::platform::settings::atomic_write(path, &bytes).map_err(|_| "NETWORK_STORAGE".into())
}

fn identify(secret: &str, identity: &str) -> String {
    // A local random secret prevents a stored ID being a reusable hash of a
    // network name. This is not an anonymisation claim for exported data.
    let mut hash = Sha256::new();
    hash.update(b"zapret2-network-v1\0");
    hash.update(secret.as_bytes());
    hash.update([0]);
    hash.update(identity.as_bytes());
    hex::encode(hash.finalize())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn signature() -> Result<String, String> {
    let s = crate::platform::settings::settings_snapshot();
    let mut hash = Sha256::new();
    hash.update(env!("CARGO_PKG_VERSION"));
    hash.update(serde_json::to_vec(&serde_json::json!({
        "split": s.split_tunnel_mode, "apps": s.app_split_list, "app_mode": s.app_split_mode,
        "tcp": s.game_filter_tcp, "udp": s.game_filter_udp, "quic": s.quic_to_tcp,
        "auto": s.auto_hostlist_enabled, "monkey": s.monkey_driver,
        "dns": s.dns_provider, "scope": s.dns_scope, "domains": s.dns_split_custom_domains,
        "custom_dns": s.custom_dns, "hosts": s.smart_hosts_enabled, "sources": s.smart_hosts_sources,
        "adblock": s.smart_hosts_include_adblock, "youtube": s.youtube_throttle_enabled,
        "assets": s.youtube_asset_healing_enabled,
        "transport": s.active_transport_id, "transport_configs": s.transport_configs,
    })).unwrap_or_default());
    let b = crate::platform::process::resolve_binaries().map_err(|_| "NETWORK_UNAVAILABLE")?;
    for file in [Some(b.winws2_exe), b.winws_exe, b.winws2_split_exe]
        .into_iter()
        .flatten()
    {
        stamp(&mut hash, &file);
    }
    // Resolve actual strategy paths too: Monkey mode's bin/monkey is not
    // adjacent to the installed strategies directory. Imported Lua can be nested.
    let strategies =
        crate::platform::process::discover_strategies().map_err(|_| "NETWORK_UNAVAILABLE")?;
    let mut files = vec![crate::platform::custom_profiles::get_custom_profiles_path()];
    for strategy in strategies {
        files.push(strategy.path);
    }
    for dir in [Some(b.bin_dir), b.lists_dir].into_iter().flatten() {
        collect_files(&dir, 4, &mut files)?;
    }
    if let Some(base) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        for dir in [base.join("strategies"), base.join("lua")] {
            if dir.is_dir() {
                collect_files(&dir, 4, &mut files)?;
            }
        }
    }
    files.sort();
    files.dedup();
    for file in files {
        stamp(&mut hash, &file);
    }
    Ok(hex::encode(hash.finalize()))
}

fn collect_files(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|_| "NETWORK_UNAVAILABLE")? {
        let entry = entry.map_err(|_| "NETWORK_UNAVAILABLE")?;
        let kind = entry.file_type().map_err(|_| "NETWORK_UNAVAILABLE")?;
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            collect_files(&path, depth - 1, files)?;
        } else if kind.is_file()
            && path.file_name().and_then(|n| n.to_str()) != Some("list-auto.txt")
            && matches!(
                path.extension().and_then(|v| v.to_str()),
                Some("lua" | "txt" | "bin")
            )
        {
            files.push(path);
        }
    }
    Ok(())
}

fn stamp(hash: &mut Sha256, path: &Path) {
    hash.update(path.to_string_lossy().as_bytes());
    if let Ok(meta) = fs::metadata(path) {
        hash.update(meta.len().to_le_bytes());
        hash.update(
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|v| v.as_nanos())
                .unwrap_or_default()
                .to_le_bytes(),
        );
    }
}

fn preferred(profile: &Profile, signature: &str, time: u64) -> Option<String> {
    (profile.signature == signature
        && time >= profile.verified_at
        && time - profile.verified_at < PROFILE_TTL)
        .then(|| profile.strategy.clone())
        .flatten()
}

fn preferred_services(profile: &Profile, signature: &str, time: u64) -> BTreeMap<String, String> {
    let mut services: BTreeMap<String, String> = profile
        .services
        .iter()
        .filter(|(goal, record)| {
            matches!(goal.as_str(), "youtube" | "discord")
                && record.signature == signature
                && time >= record.verified_at
                && time - record.verified_at < PROFILE_TTL
        })
        .map(|(goal, record)| (goal.clone(), record.strategy.clone()))
        .collect();
    if let Some(strategy) = preferred(profile, signature, time) {
        services.insert("all".into(), strategy.clone());
        services
            .entry("youtube".into())
            .or_insert_with(|| strategy.clone());
        services.entry("discord".into()).or_insert(strategy);
    }
    services
}

fn economy(mode: EconomyMode, metered: Option<bool>) -> bool {
    mode == EconomyMode::On || (mode == EconomyMode::Auto && metered == Some(true))
}

pub fn context() -> Result<NetworkContext, String> {
    let observed = observe();
    let _guard = STORE_LOCK.lock();
    let location = path();
    let mut store = load(&location)?;
    if store.secret.is_empty() {
        let mut secret = [0u8; 32];
        rand::rngs::OsRng
            .try_fill_bytes(&mut secret)
            .map_err(|_| "NETWORK_STORAGE")?;
        store.secret = hex::encode(secret);
        save(&location, &store)?;
    }
    let id = observed
        .identity
        .as_deref()
        .map(|raw| identify(&store.secret, raw));
    let profile = id
        .as_ref()
        .and_then(|id| store.profiles.iter().find(|p| &p.id == id));
    let preferred_strategies = profile
        .and_then(|p| signature().ok().map(|s| preferred_services(p, &s, now())))
        .unwrap_or_default();
    let preferred_strategy = preferred_strategies.get("all").cloned();
    Ok(NetworkContext {
        id,
        kind: observed.kind.into(),
        metered: observed.metered,
        economy_mode: store.economy,
        economy: economy(store.economy, observed.metered),
        label: profile.map(|p| p.label.clone()).unwrap_or_default(),
        verified_at: preferred_strategy
            .as_ref()
            .and_then(|_| profile.map(|p| p.verified_at)),
        preferred_strategy,
        preferred_strategies,
    })
}

pub struct Verification {
    id: String,
    signature: String,
    generation: u64,
}

pub async fn begin(expected: Option<String>) -> Result<Option<Verification>, String> {
    let Some(expected) = expected else {
        return Ok(None);
    };
    tauri::async_runtime::spawn_blocking(move || {
        let observed = observe();
        let _guard = STORE_LOCK.lock();
        let store = load(&path())?;
        verify_identity(&store, &observed, &expected)?;
        Ok(Some(Verification {
            id: expected,
            signature: signature()?,
            generation: store.generation,
        }))
    })
    .await
    .map_err(|_| "NETWORK_UNAVAILABLE")?
}

fn verify_identity(store: &Store, observed: &Observation, expected: &str) -> Result<(), String> {
    if store.secret.is_empty()
        || observed
            .identity
            .as_ref()
            .map(|raw| identify(&store.secret, raw))
            .as_deref()
            != Some(expected)
    {
        return Err("NETWORK_CHANGED".into());
    }
    Ok(())
}

fn verify_configuration(start: &Verification, signature: &str) -> Result<(), String> {
    if start.signature != signature {
        return Err("NETWORK_CONFIGURATION_CHANGED".into());
    }
    Ok(())
}

pub async fn finish(
    start: Option<Verification>,
    strategy: Option<StrategySuccess>,
) -> Result<(), String> {
    let Some(start) = start else {
        return Ok(());
    };
    tauri::async_runtime::spawn_blocking(move || {
        // Re-read the OS rather than trusting the context supplied by the UI.
        let observed = observe();
        let _guard = STORE_LOCK.lock();
        let location = path();
        let mut store = load(&location)?;
        verify_identity(&store, &observed, &start.id)?;
        verify_configuration(&start, &signature()?)?;
        if record(&mut store, start, strategy, now()) {
            save(&location, &store)?;
        }
        Ok(())
    })
    .await
    .map_err(|_| "NETWORK_STORAGE")?
}

fn record(
    store: &mut Store,
    start: Verification,
    strategy: Option<StrategySuccess>,
    time: u64,
) -> bool {
    // Forgetting a profile during a slow check must remain effective.
    if store.generation != start.generation {
        return false;
    }
    let Some(strategy) = strategy else {
        return false;
    };
    if !strategy.youtube && !strategy.discord {
        return false;
    }
    let profile = profile_mut(store, &start.id);
    for (goal, success) in [("youtube", strategy.youtube), ("discord", strategy.discord)] {
        if success {
            profile.services.insert(
                goal.into(),
                ServiceVerification {
                    strategy: strategy.strategy.clone(),
                    signature: start.signature.clone(),
                    verified_at: time,
                },
            );
        }
    }
    if strategy.youtube && strategy.discord {
        profile.strategy = Some(strategy.strategy);
        profile.signature = start.signature;
        profile.verified_at = time;
    }
    true
}

fn profile_mut<'a>(store: &'a mut Store, id: &str) -> &'a mut Profile {
    if let Some(index) = store.profiles.iter().position(|p| p.id == id) {
        return &mut store.profiles[index];
    }
    if store.profiles.len() >= MAX_PROFILES {
        let oldest = store
            .profiles
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| {
                p.services
                    .values()
                    .map(|r| r.verified_at)
                    .max()
                    .unwrap_or(0)
                    .max(p.verified_at)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        store.profiles.remove(oldest);
    }
    store.profiles.push(Profile {
        id: id.into(),
        ..Default::default()
    });
    store.profiles.last_mut().unwrap()
}

#[tauri::command]
pub async fn get_network_context(
    state: tauri::State<'_, crate::commands::AppState>,
) -> Result<NetworkContext, String> {
    let context = tauri::async_runtime::spawn_blocking(context)
        .await
        .map_err(|_| "NETWORK_UNAVAILABLE")??;
    invalidate_previous_network(&state, &context);
    Ok(context)
}

fn invalidate_previous_network(state: &crate::commands::AppState, context: &NetworkContext) {
    let mut previous = LAST_NETWORK.lock();
    if previous.as_ref() != Some(&context.id) {
        state.diagnostics.invalidate();
        *previous = Some(context.id.clone());
    }
}

#[tauri::command]
pub async fn set_network_preferences(
    mode: EconomyMode,
    network_id: Option<String>,
    label: Option<String>,
    forget: bool,
    state: tauri::State<'_, crate::commands::AppState>,
) -> Result<NetworkContext, String> {
    let context = tauri::async_runtime::spawn_blocking(move || {
        let observed = observe();
        {
            let _guard = STORE_LOCK.lock();
            let location = path();
            let mut store = load(&location)?;
            if let Some(id) = network_id {
                verify_identity(&store, &observed, &id)?;
                if forget {
                    store.profiles.retain(|p| p.id != id);
                    store.generation = store.generation.saturating_add(1);
                } else if let Some(label) = label {
                    let label = label.trim();
                    if label.chars().count() > 48 || label.chars().any(char::is_control) {
                        return Err("NETWORK_LABEL".into());
                    }
                    profile_mut(&mut store, &id).label = label.into();
                }
            }
            store.economy = mode;
            save(&location, &store)?;
        }
        context()
    })
    .await
    .map_err(|_| "NETWORK_STORAGE")??;
    invalidate_previous_network(&state, &context);
    Ok(context)
}

#[cfg(windows)]
fn observe() -> Observation {
    use windows::{
        Networking::Connectivity::{NetworkCostType, NetworkInformation},
        Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    };
    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { RoUninitialize() };
            }
        }
    }
    let _apartment = Apartment(unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok());
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else {
        return Observation {
            identity: None,
            kind: "unknown",
            metered: None,
        };
    };
    let identity = profile
        .NetworkAdapter()
        .and_then(|a| a.NetworkItem())
        .and_then(|n| n.NetworkId())
        .ok()
        .filter(|id| *id != windows::core::GUID::zeroed())
        .map(|id| format!("{id:?}"));
    let kind = if profile.IsWwanConnectionProfile().unwrap_or(false) {
        "cellular"
    } else if profile.IsWlanConnectionProfile().unwrap_or(false) {
        "wifi"
    } else {
        "wired"
    };
    let metered = profile.GetConnectionCost().ok().and_then(|cost| {
        if cost.Roaming().unwrap_or(false)
            || cost.OverDataLimit().unwrap_or(false)
            || cost.ApproachingDataLimit().unwrap_or(false)
            || cost.BackgroundDataUsageRestricted().unwrap_or(false)
        {
            return Some(true);
        }
        match cost.NetworkCostType().ok()? {
            NetworkCostType::Unrestricted => Some(false),
            NetworkCostType::Fixed | NetworkCostType::Variable => Some(true),
            _ => None,
        }
    });
    Observation {
        identity,
        kind,
        metered,
    }
}

#[cfg(not(windows))]
fn observe() -> Observation {
    Observation {
        identity: None,
        kind: "unknown",
        metered: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    #[ignore = "read-only Windows connectivity API smoke check"]
    fn windows_connectivity_api_observation() {
        let current = observe();
        assert!(matches!(
            current.kind,
            "wifi" | "wired" | "cellular" | "unknown"
        ));
        eprintln!(
            "Network kind={}, cost={:?}, identity available={}",
            current.kind,
            current.metered,
            current.identity.is_some()
        );
    }
    #[test]
    fn identity_is_local_and_profiles_expire_on_configuration_changes() {
        assert_ne!(
            identify("secret-a", "network"),
            identify("secret-b", "network")
        );
        assert_ne!(
            identify("secret-a", "home"),
            identify("secret-a", "hotspot")
        );
        let p = Profile {
            strategy: Some("orbit".into()),
            signature: "v1".into(),
            verified_at: 100,
            ..Default::default()
        };
        assert_eq!(preferred(&p, "v1", 101).as_deref(), Some("orbit"));
        assert!(preferred(&p, "v2", 101).is_none());
        assert!(preferred(&p, "v1", 99).is_none());
        assert!(preferred(&p, "v1", 100 + PROFILE_TTL).is_none());
        let mut store = Store::default();
        for i in 0..40 {
            profile_mut(&mut store, &i.to_string()).verified_at = i;
        }
        assert_eq!(store.profiles.len(), MAX_PROFILES);
        assert!(!store.profiles.iter().any(|p| p.id == "0"));
    }
    #[test]
    fn unknown_cost_does_not_claim_a_metered_or_unrestricted_connection() {
        assert!(!economy(EconomyMode::Auto, None));
        assert!(economy(EconomyMode::Auto, Some(true)));
        assert!(!economy(EconomyMode::Off, Some(true)));
        assert!(economy(EconomyMode::On, None));
    }

    #[test]
    fn changed_network_or_settings_and_forgetting_in_flight_cannot_gain_trust() {
        let mut store = Store {
            secret: "local-secret".into(),
            ..Default::default()
        };
        let id = identify(&store.secret, "home");
        let home = Observation {
            identity: Some("home".into()),
            kind: "wifi",
            metered: None,
        };
        let other = Observation {
            identity: Some("hotspot".into()),
            kind: "wifi",
            metered: None,
        };
        assert!(verify_identity(&store, &home, &id).is_ok());
        assert_eq!(
            verify_identity(&store, &other, &id).unwrap_err(),
            "NETWORK_CHANGED"
        );
        let start = || Verification {
            id: id.clone(),
            signature: "before".into(),
            generation: 0,
        };
        assert!(verify_configuration(&start(), "before").is_ok());
        assert_eq!(
            verify_configuration(&start(), "after").unwrap_err(),
            "NETWORK_CONFIGURATION_CHANGED"
        );
        assert!(!record(&mut store, start(), None, 100));
        let success = || {
            Some(StrategySuccess {
                strategy: "orbit".into(),
                youtube: true,
                discord: true,
            })
        };
        assert!(record(&mut store, start(), success(), 100));
        assert_eq!(
            preferred(&store.profiles[0], "before", 101).as_deref(),
            Some("orbit")
        );
        store.profiles.clear();
        store.generation += 1;
        assert!(!record(&mut store, start(), success(), 102));
        assert!(store.profiles.is_empty());
    }

    #[test]
    fn service_success_is_scoped_and_legacy_profiles_remain_usable() {
        let mut store = Store::default();
        let start = || Verification {
            id: "home".into(),
            signature: "v1".into(),
            generation: 0,
        };
        assert!(record(
            &mut store,
            start(),
            Some(StrategySuccess {
                strategy: "youtube-only".into(),
                youtube: true,
                discord: false,
            }),
            100
        ));
        assert!(record(
            &mut store,
            start(),
            Some(StrategySuccess {
                strategy: "discord-only".into(),
                youtube: false,
                discord: true,
            }),
            101
        ));
        let profile = &store.profiles[0];
        let services = preferred_services(profile, "v1", 102);
        assert_eq!(
            services.get("youtube").map(String::as_str),
            Some("youtube-only")
        );
        assert_eq!(
            services.get("discord").map(String::as_str),
            Some("discord-only")
        );
        assert!(!services.contains_key("all"));
        assert!(preferred_services(profile, "v2", 102).is_empty());
        assert!(preferred_services(profile, "v1", 99).is_empty());
        assert!(preferred_services(profile, "v1", 101 + PROFILE_TTL).is_empty());
        let stored = serde_json::to_vec(&store).unwrap();
        let reloaded: Store = serde_json::from_slice(&stored).unwrap();
        assert_eq!(
            preferred_services(&reloaded.profiles[0], "v1", 102),
            services
        );
        let legacy: Profile = serde_json::from_str(
            r#"{"id":"home","strategy":"legacy","signature":"v1","verified_at":100}"#,
        )
        .unwrap();
        let services = preferred_services(&legacy, "v1", 102);
        assert_eq!(services.len(), 3);
        assert!(services.values().all(|id| id == "legacy"));
        assert!(!record(
            &mut store,
            start(),
            Some(StrategySuccess {
                strategy: "failed".into(),
                youtube: false,
                discord: false,
            }),
            103
        ));
    }

    #[test]
    fn corrupt_storage_is_left_untouched_and_nested_modules_invalidate_trust() {
        let dir = std::env::temp_dir().join(format!("zapret-network-{}", std::process::id()));
        fs::create_dir_all(dir.join("nested")).unwrap();
        let path = dir.join("network_profiles.json");
        fs::write(&path, b"{broken").unwrap();
        assert!(load(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{broken");
        let module = dir.join("nested/module.lua");
        fs::write(&module, b"first").unwrap();
        fs::write(dir.join("list-auto.txt"), b"learned.example").unwrap();
        let mut files = Vec::new();
        collect_files(&dir, 4, &mut files).unwrap();
        assert_eq!(files, vec![module.clone()]);
        let mut before = Sha256::new();
        stamp(&mut before, &module);
        fs::write(&module, b"changed contents").unwrap();
        let mut after = Sha256::new();
        stamp(&mut after, &module);
        assert_ne!(before.finalize(), after.finalize());
        fs::remove_dir_all(dir).unwrap();
    }
}
