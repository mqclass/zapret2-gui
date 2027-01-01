//! Windows Process Supervisor and WinDivert Life-Cycle Management for zapret2
//!
//! # Responsibilities
//! 1. Dynamic binary resolution (`winws2.exe`, `winws.exe`, `WinDivert.dll`, `WinDivert64.sys`, `lists/`).
//! 2. Hybrid strategy discovery: Flowseal presets + zapret2 Lua strategies.
//! 3. Process execution in an isolated process group (`CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`).
//! 4. Immediate binding to Windows Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
//! 5. Direct process termination (`kill` + `wait`) with Job Object teardown as safety net.
//! 6. Native fallback driver cleanup via Service Control Manager.

use std::fs;
use std::io;
use std::os::windows::io::RawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::time::timeout;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_ACCESS_RIGHTS, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::core::PWSTR;

use crate::platform::conflicts::{service_state, stop_service_native, ServiceState};
use crate::platform::job_object::{JobObject, JobObjectError};

/// Creation flags for spawning detached Windows background process groups
const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
const CREATE_NO_WINDOW: u32 = 0x08000000;
const SYNCHRONIZE: PROCESS_ACCESS_RIGHTS = PROCESS_ACCESS_RIGHTS(0x00100000);

/// Errors arising during binary discovery, process lifecycle, or WinDivert manipulation.
#[allow(dead_code)]
#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("Failed to locate zapret2 binaries (winws2.exe, WinDivert.dll, WinDivert64.sys). Searched paths:\n{}", .searched.join("\n"))]
    BinariesNotFound { searched: Vec<String> },

    #[error("Failed to locate Lua strategy directory. Searched paths:\n{}", .searched.join("\n"))]
    StrategiesNotFound { searched: Vec<String> },

    #[error("Failed to spawn process: {0}")]
    SpawnFailed(#[source] io::Error),

    #[error("ENGINE_DLL_INIT_FAILED")]
    DllInitFailed,

    #[error("ENGINE_CHANGED")]
    LaunchSuperseded,

    #[error("Spawned process has no raw handle")]
    MissingRawHandle,

    #[error("Spawned process has no process ID")]
    MissingProcessId,

    #[error("Job Object error during process supervision: {0}")]
    JobError(#[from] JobObjectError),

    #[error("Failed to wait for child process: {0}")]
    WaitFailed(#[source] io::Error),

    #[error("ADMIN_REQUIRED: для запуска движка нужны права администратора. Перезапустите приложение с правами администратора.")]
    NotElevated,

    #[error("Некорректная стратегия: {0}")]
    InvalidStrategy(String),

    #[error("Транспорт: {0}")]
    Transport(String),

    #[error("I/O error during process management: {0}")]
    Io(#[from] io::Error),
}

/// Resolved filesystem paths for zapret components.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ZapretBinaries {
    pub bin_dir: PathBuf,
    pub winws2_exe: PathBuf,
    pub winws_exe: Option<PathBuf>,
    /// Split-enforcing winws2 build from our fork (mqclass/zapret2).
    /// Optional: the fork has not shipped its first build yet, so absence
    /// is a normal state, not an error — the supervisor falls back to
    /// plain winws2.exe and reports `binary_missing` in its status.
    /// Resolved from the SAME candidate directory as winws2.exe, so a
    /// partial planting cannot mix binaries from different directories.
    #[serde(default)]
    pub winws2_split_exe: Option<PathBuf>,
    pub windivert_dll: PathBuf,
    pub windivert_sys: PathBuf,
    pub lists_dir: Option<PathBuf>,
    /// True when the binaries came from bin/monkey/ (hidden driver mode).
    /// The supervisor uses it to stop the other driver's service before
    /// spawning: both drivers share the `\\.\WinDivert` device name, so
    /// the idle one must not stay loaded.
    #[serde(default)]
    pub monkey_mode: bool,
}

/// Strategy or Preset metadata.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LuaStrategy {
    pub id: String,
    pub name: String,
    pub filename: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub description: String,
    pub engine: String, // "winws" or "winws2"
    pub category: String, // "flowseal" | "zapret2" | "custom"
    pub custom_args: Option<Vec<String>>,
}

/// Active supervised process instance containing asynchronous log streams.
#[allow(dead_code)]
pub struct SupervisedProcess {
    pub child: Child,
    pub pid: u32,
    pub job: Arc<JobObject>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

/// Resolves `winws2.exe`, `winws.exe`, `WinDivert.dll`, and `lists/`.
///
/// SECURITY (M-3): binaries are resolved strictly relative to the directory
/// containing the current executable. We deliberately do NOT consult the
/// current working directory, parent directories, or environment variables:
/// this application runs elevated, and executing a `winws2.exe` planted by a
/// local attacker in a writable CWD (or pointed to via env) would be a
/// privilege-escalation vector.
/// The `ZAPRET2_BIN_DIR` override is honored only when the `--dev` flag is
/// passed explicitly (developer workflows), never in production.
///
/// The driver mode comes from settings (`monkey_driver`): in Monkey mode
/// the engine runs from `bin/monkey/` (a full copy of `bin/` with the
/// renamed driver pair) and there is NO fallback to the stock directory —
/// silently running the stock driver when the user asked for the hidden
/// one would defeat the point and confuse the driver check.
pub fn resolve_binaries() -> Result<ZapretBinaries, ProcessError> {
    let monkey_mode = crate::platform::settings::load_settings()
        .monkey_driver;
    resolve_binaries_with_mode(monkey_mode)
}

/// Mode-explicit form of [`resolve_binaries`]: `true` resolves the
/// Monkey engine directory, `false` the stock one.
pub fn resolve_binaries_with_mode(monkey_mode: bool) -> Result<ZapretBinaries, ProcessError> {
    let mut candidates = Vec::new();
    let mut searched = Vec::new();

    // Anchor: the directory containing the current executable.
    let exe_dir: Option<PathBuf> = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()));

    // Developer override: only behind an explicit --dev flag. In production
    // the process environment is untrusted, so the env var alone is ignored.
    let dev_mode = std::env::args().any(|a| a == "--dev");
    if dev_mode {
        if let Ok(env_dir) = std::env::var("ZAPRET2_BIN_DIR") {
            candidates.push(PathBuf::from(env_dir));
        }
    }

    // Production candidates: strictly anchored at the executable location.
    // Monkey mode has exactly one: bin/monkey/. Stock mode keeps the
    // historical three (bin/, bin/windows-x86_64/, exe dir).
    if let Some(ref dir) = exe_dir {
        if monkey_mode {
            candidates.push(dir.join("bin").join("monkey"));
        } else {
            candidates.push(dir.join("bin"));
            candidates.push(dir.join("bin/windows-x86_64"));
            candidates.push(dir.clone());
        }
    }

    // Legacy repo-checkout layout, dev mode only (local development convenience).
    if dev_mode {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        if monkey_mode {
            candidates.push(cwd.join("bin").join("monkey"));
        } else {
            candidates.push(cwd.join("bin"));
            candidates.push(cwd.join("bin/windows-x86_64"));
        }
    }

    // The driver file name differs by mode; the DLL name does not (the
    // patched DLL is still called WinDivert.dll).
    let sys_file = crate::platform::windivert_common::driver_sys_file_name(monkey_mode);

    for candidate in candidates {
        let display_path = candidate.to_string_lossy().to_string();
        searched.push(display_path);

        let winws2 = candidate.join("winws2.exe");
        let winws1 = candidate.join("winws.exe");
        let windivert_dll = candidate.join("WinDivert.dll");
        let windivert_sys = candidate.join(sys_file);

        // All-or-nothing per candidate directory: the engine and the kernel
        // driver components must come from the SAME directory, so a partial
        // planting cannot mix attacker-controlled files into a legit install.
        // winws2.exe is mandatory (primary engine); winws.exe is optional.
        if !(winws2.is_file() && windivert_dll.is_file() && windivert_sys.is_file()) {
            continue;
        }

        let winws1_path = winws1.is_file().then(|| winws1.clone());
        // Optional split build: same directory, same all-or-nothing rule
        // for the directory itself (checked above); only its presence is
        // optional, never its location.
        let winws2_split_path = candidate
            .join("winws2-split.exe")
            .is_file()
            .then(|| candidate.join("winws2-split.exe"));

        // Resolve lists directory relative to the install location.
        // Both modes share the STOCK bin/lists/: in monkey mode the
        // candidate is bin/monkey/, and resolving lists from it would
        // fork learned domains and user edits into bin/monkey/lists/,
        // which the updater never backs up (it only scans bin/lists/
        // and the root lists/). The setup script does not mirror
        // lists/ into bin/monkey/ for the same reason.
        let mut list_candidates: Vec<PathBuf> = Vec::new();
        if monkey_mode {
            if let Some(ref dir) = exe_dir {
                list_candidates.push(dir.join("bin").join("lists"));
            }
            if dev_mode {
                let cwd =
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                list_candidates.push(cwd.join("bin").join("lists"));
            }
        } else {
            list_candidates.push(candidate.join("lists"));
        }
        if let Some(ref dir) = exe_dir {
            list_candidates.push(dir.join("lists"));
        }
        let lists_dir = list_candidates.into_iter().find(|p| p.is_dir());

        return Ok(ZapretBinaries {
            bin_dir: candidate,
            winws2_exe: winws2,
            winws_exe: winws1_path,
            winws2_split_exe: winws2_split_path,
            windivert_dll,
            windivert_sys,
            lists_dir,
            monkey_mode,
        });
    }

    Err(ProcessError::BinariesNotFound { searched })
}

/// Discovers Flowseal battle-tested presets, genuine zapret2 Lua strategies, and user custom profiles.
pub fn discover_strategies() -> Result<Vec<LuaStrategy>, ProcessError> {
    let mut list = Vec::new();

    // 1. Flowseal battle-tested presets (primary for Russian ISP / TSPU)
    list.push(LuaStrategy {
        id: "flowseal-alt".into(),
        name: "Flowseal ALT (Fakedsplit) — Рекомендован для РФ".into(),
        filename: "general (ALT).bat (winws)".into(),
        path: PathBuf::from("presets/flowseal-alt"),
        size_bytes: 3877,
        description: "Основной рабочий режим для всех провайдеров РФ (Ростелеком, МТС, Дом.ру, Билайн, ТСПУ)".into(),
        engine: "winws".into(),
        category: "flowseal".into(),
        custom_args: None,
    });

    list.push(LuaStrategy {
        id: "flowseal-alt11".into(),
        name: "Flowseal ALT11 (Усиленный 4K)".into(),
        filename: "general (ALT11).bat (winws)".into(),
        path: PathBuf::from("presets/flowseal-alt11"),
        size_bytes: 4297,
        description: "YouTube 4K 60FPS (seqovl=681, repeats=11) + Discord Голос".into(),
        engine: "winws".into(),
        category: "flowseal".into(),
        custom_args: None,
    });

    list.push(LuaStrategy {
        id: "flowseal-general".into(),
        name: "Flowseal General (Multisplit)".into(),
        filename: "general.bat (winws)".into(),
        path: PathBuf::from("presets/flowseal-general"),
        size_bytes: 3351,
        description: "YouTube + Discord + Сайты (мягкий режим без поддельных пакетов)".into(),
        engine: "winws".into(),
        category: "flowseal".into(),
        custom_args: None,
    });

    list.push(LuaStrategy {
        id: "flowseal-fake-tls-auto".into(),
        name: "Flowseal FAKE TLS AUTO".into(),
        filename: "general (FAKE TLS AUTO).bat (winws)".into(),
        path: PathBuf::from("presets/flowseal-fake-tls-auto"),
        size_bytes: 4017,
        description: "Discord Voice · GAME MODE включается отдельно".into(),
        engine: "winws".into(),
        category: "flowseal".into(),
        custom_args: None,
    });

    list.push(LuaStrategy {
        id: "flowseal-simple-fake".into(),
        name: "Flowseal Simple Fake".into(),
        filename: "general (SIMPLE FAKE).bat (winws)".into(),
        path: PathBuf::from("presets/flowseal-simple-fake"),
        size_bytes: 3497,
        description: "Простой режим для мобильных раздач и Wi-Fi роутеров".into(),
        engine: "winws".into(),
        category: "flowseal".into(),
        custom_args: None,
    });

    // 2. zapret2 (winws2) Ultimate configuration for Russia
    list.push(LuaStrategy {
        id: "zapret2-ru-ultimate".into(),
        name: "zapret2 РФ Ultimate (YouTube 4K + Discord)".into(),
        filename: "zapret2-ru-ultimate.lua (winws2)".into(),
        path: PathBuf::from("strategies/zapret-antidpi.lua"),
        size_bytes: 4096,
        description: "Флагманский профиль на ядре winws2 v2: Flowseal payload + Lua desync + seqovl=681 + conntrack 4K".into(),
        engine: "winws2".into(),
        category: "zapret2".into(),
        custom_args: None,
    });

    // 2b. Imported community strategies (kinlay0 collection, pinned
    // commit): argument-vector strategies for winws2, registered from
    // the shared registry in engine::imported_strategies; the
    // supervisor builds their arguments from the vendored .bat
    // templates (see resolve_strategy_args, branch 2b).
    for meta in crate::engine::imported_strategies::all() {
        list.push(LuaStrategy {
            id: meta.id.into(),
            name: meta.name.into(),
            filename: format!("{} (winws2)", meta.filename),
            path: PathBuf::from(format!(
                "strategies/imported/kinlay0/{}",
                meta.filename
            )),
            size_bytes: meta.size_bytes,
            description: meta.description.into(),
            engine: "winws2".into(),
            category: "zapret2".into(),
            custom_args: None,
        });
    }

    // 3. Discover local Lua scripts for zapret2 engine (filtering out internal helper/test modules)
    const INTERNAL_LUA_SCRIPTS: &[&str] = &[
        // zapret-auto.lua is upstream's orchestrator library, not a
        // preset: it never defines fake/multisplit itself. Before
        // the builder loaded zapret-antidpi.lua, offering it as a
        // strategy failed the engine with "desync function 'fake'
        // does not exist" (issue #4); now it would silently run
        // stock antidpi desync instead of a preset. Still excluded.
        "zapret-auto.lua",
        "zapret-lib.lua",
        "zapret-obfs.lua",
        "zapret-pcap.lua",
        "zapret-tests.lua",
        "auto.lua",
        "lib.lua",
        "obfs.lua",
        "pcap.lua",
        "tests.lua",
    ];

    let mut search_dirs = Vec::new();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    search_dirs.push(cwd.join("strategies"));
    search_dirs.push(cwd.join("vendor/zapret2-master/lua"));
    search_dirs.push(cwd.join("zapret2-master/lua"));
    search_dirs.push(cwd.join("lua"));

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            search_dirs.push(exe_dir.join("strategies"));
            search_dirs.push(exe_dir.join("lua"));
            // Portable builds may ship the Lua modules only alongside winws2.
            search_dirs.push(exe_dir.join("bin"));
        }
    }
    search_dirs.push(cwd.join("bin"));

    let mut visited = std::collections::HashSet::new();
    for dir in search_dirs {
        if !visited.insert(dir.clone()) { continue; }
        if dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lua")) {
                        if let Some(filename_str) = path.file_name().and_then(|f| f.to_str()) {
                            // Skip internal zapret2 helper, test, and capture scripts
                            if INTERNAL_LUA_SCRIPTS.iter().any(|&s| s.eq_ignore_ascii_case(filename_str)) {
                                continue;
                            }

                            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(filename_str);
                            let id = stem.replace("zapret-", "");
                            if list.iter().any(|s| s.id == id || s.filename == filename_str) {
                                continue;
                            }

                            let Ok(metadata) = entry.metadata() else { continue };
                            if !metadata.is_file() { continue; }
                            let size_bytes = metadata.len();

                            let (name, description) = match id.as_str() {
                                "antidpi" => (
                                    "zapret2 Универсальный Lua".into(),
                                    "Официальный Lua скрипт zapret-antidpi.lua (winws2)".into(),
                                ),
                                "yt4k" => (
                                    "zapret2 YouTube 4K".into(),
                                    "Агрессивный desync для YouTube 4K: тройные фейки и многоточечная резка по TCP, плюс фейк QUIC по UDP.".into(),
                                ),
                                "discord-light" => (
                                    "zapret2 Discord Лёгкий".into(),
                                    "Лёгкий desync для Discord с минимальными задержками: TCP плюс голос по UDP.".into(),
                                ),
                                "sites-light" => (
                                    "zapret2 Только сайты".into(),
                                    "Минимальное вмешательство для слабых машин и мобильных раздач: одна резка без фейков.".into(),
                                ),
                                "tspu-max" => (
                                    "zapret2 ТСПУ Макс".into(),
                                    "Жёсткий desync для сурового ТСПУ ценой скорости: переупорядочивание сегментов и тройные фейки.".into(),
                                ),
                                "extsplit" => (
                                    "zapret2 SNI-граница".into(),
                                    "Резка TLS по границе SNI-расширения: расширение с именем сайта уходит отдельным сегментом, плюс стандартный фейк.".into(),
                                ),
                                "prism" => (
                                    "zapret2 Prism".into(),
                                    "Разделяет запрос после первого байта и внутри домена. Без перекрытий и дополнительных TCP-фейков. Голос и QUIC используют стандартный профиль.".into(),
                                ),
                                "orbit" => (
                                    "zapret2 Orbit".into(),
                                    "Отправляет части запроса в обратном порядке. Если имя домена не найдено, разделяет только после первого байта.".into(),
                                ),
                                "firstbyte" => (
                                    "zapret2 Первый байт".into(),
                                    "Первый байт ClientHello уходит отдельным сегментом, остальное целиком: минимальная резка при полном фейке.".into(),
                                ),
                                "syndata" => (
                                    "zapret2 SYN-данные".into(),
                                    "Фейковый ClientHello уезжает прямо в SYN-пакете, до основного трафика: DPI теряет начало потока.".into(),
                                ),
                                "clone" => (
                                    "zapret2 Клон ClientHello".into(),
                                    "Фейк собирается из настоящего ClientHello этого соединения: сохраняются шифры, расширения и отпечаток JA3/JA4, меняются только random и SNI. Статичный дамп DPI выучивает, клон - нет.".into(),
                                ),
                                "ipfrag" => (
                                    "zapret2 IP-фрагменты".into(),
                                    "Все пакеты обхода режутся на IP-фрагменты: fallback против жёсткого DPI, но часть сетей фрагменты не пропускает.".into(),
                                ),
                                "wssize" => (
                                    "zapret2 YouTube видео (WS)".into(),
                                    "Против замедления загрузки видео: первое соединение с googlevideo разрывается, повторное идёт с урезанным окном, чтобы сервер слал ответы мелкими сегментами и DPI не собрал из них сертификат. Режет скорость по своей природе, включается только для видео.".into(),
                                ),
                                _ => (
                                    format!("zapret2 Lua: {}", id),
                                    format!("Скрипт {}", filename_str),
                                ),
                            };

                            list.push(LuaStrategy {
                                id,
                                name,
                                filename: filename_str.to_string(),
                                path: path.clone(),
                                size_bytes,
                                description,
                                engine: "winws2".into(),
                                category: "zapret2".into(),
                                custom_args: None,
                            });
                        }
                    }
                }
            }
        }
    }

    // Compose shipped modules only when both presets are available.
    if list.iter().any(|s| s.id == "wssize") && !list.iter().any(|s| s.id == "prism-ws") {
        if let Some(mut hybrid) = list.iter().find(|s| s.id == "prism").cloned() {
            hybrid.id = "prism-ws".into();
            hybrid.name = "zapret2 Prism + YouTube WS".into();
            hybrid.description = "Prism для сайтов и отдельный режим WS для googlevideo.com. Попробуйте, если YouTube открывается, а видео зависают. Скорость загрузки может снизиться.".into();
            list.push(hybrid);
        }
    }

    // 3. Load user-defined custom profiles
    let custom_profiles = crate::platform::custom_profiles::load_custom_profiles();
    for custom in custom_profiles {
        if !list.iter().any(|s| s.id == custom.id) {
            list.push(custom);
        }
    }

    Ok(list)
}

/// Spawns the target process (either winws.exe or winws2.exe) in an isolated process group.
pub fn spawn_process(
    exe_path: &Path,
    bin_dir: &Path,
    args: &[String],
    job: Arc<JobObject>,
) -> Result<SupervisedProcess, ProcessError> {
    let mut cmd = Command::new(exe_path);
    cmd.args(args);
    cmd.current_dir(bin_dir);
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    // An interrupted launch (including the DLL initialization check) must
    // not leave a child running outside the supervisor's active slot.
    cmd.kill_on_drop(true);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().map_err(ProcessError::SpawnFailed)?;

    let raw_handle: RawHandle = child
        .raw_handle()
        .ok_or(ProcessError::MissingRawHandle)?;

    let pid = child.id().ok_or(ProcessError::MissingProcessId)?;

    // Immediately bind child process handle to Job Object
    job.assign_raw_handle(raw_handle)?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    Ok(SupervisedProcess {
        child,
        pid,
        job,
        stdout,
        stderr,
    })
}

/// Helper wrapper preserving backward compatibility.
#[allow(dead_code)]
pub fn spawn_winws2(
    binaries: &ZapretBinaries,
    args: &[String],
    job: Arc<JobObject>,
) -> Result<SupervisedProcess, ProcessError> {
    spawn_process(&binaries.winws2_exe, &binaries.bin_dir, args, job)
}

/// Terminates a supervised winws process.
///
/// NOTE: a graceful `CTRL_BREAK_EVENT` shutdown is impossible here by design:
/// the child is spawned with `CREATE_NO_WINDOW`, so it has no console and
/// `AttachConsole` could never succeed for it. Termination is therefore direct:
/// `kill` the child, wait briefly for it to exit, then terminate the Job Object
/// as a safety net so no stray winws instance survives.
pub async fn stop_winws2_gracefully(
    child: &mut Child,
    job: &JobObject,
) -> Result<(), ProcessError> {
    child.kill().await.map_err(ProcessError::Io)?;
    // The driver must not be stopped until the engine has actually exited and
    // released its WinDivert handles.
    match timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return Err(ProcessError::Io(e)),
        Err(_) => {
            let _ = job.terminate(1);
            return Err(ProcessError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "winws did not exit within 5 seconds",
            )));
        }
    }
    job.terminate(1)?;
    Ok(())
}

/// Stops every WinDivert service variant and confirms the final SCM state.
pub async fn cleanup_windivert_driver() -> Result<(), String> {
    // "Monkey" is the hidden driver's service name: a stale Monkey
    // registration from a previous mode must be stopped the same way,
    // or it keeps the device object and the stock driver cannot load.
    let service_names = ["WinDivert", "WinDivert14", "WinDivert64", "Monkey"];
    let mut errors = Vec::new();

    for name in service_names {
        if let Err(e) = stop_windivert_service(name).await {
            errors.push(format!("{name}: {e}"));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

async fn run_service_command(exe: &str, args: &[&str]) {
    let mut cmd = Command::new(crate::platform::system32(exe));
    cmd.args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true);
    let _ = timeout(Duration::from_secs(2), cmd.output()).await;
}

async fn wait_for_service_stop(name: &str, deadline: std::time::Instant) -> ServiceState {
    loop {
        let state = service_state(name);
        if matches!(
            state,
            ServiceState::Stopped
                | ServiceState::NotFound
                | ServiceState::AccessDenied
                | ServiceState::Unknown
        ) || std::time::Instant::now() >= deadline
        {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn stop_windivert_service(name: &str) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let first_wait_deadline = (std::time::Instant::now() + Duration::from_secs(4)).min(deadline);

    match service_state(name) {
        ServiceState::Stopped | ServiceState::NotFound => return Ok(()),
        ServiceState::AccessDenied => return Err("access denied while querying SCM".into()),
        ServiceState::StopPending => {}
        ServiceState::Running | ServiceState::StartPending => {
            if !stop_service_native(name) {
                run_service_command("sc.exe", &["stop", name]).await;
            }
        }
        ServiceState::Unknown => return Err("could not query SCM state".into()),
    }

    let mut state = wait_for_service_stop(name, first_wait_deadline).await;
    if matches!(
        state,
        ServiceState::Running | ServiceState::StartPending | ServiceState::StopPending
    ) && std::time::Instant::now() < deadline
    {
        run_service_command("net.exe", &["stop", name, "/y"]).await;
        state = wait_for_service_stop(name, deadline).await;
    }

    match state {
        ServiceState::Stopped | ServiceState::NotFound => Ok(()),
        ServiceState::AccessDenied => Err("access denied while stopping service".into()),
        ServiceState::StopPending => Err("service is still STOP_PENDING".into()),
        ServiceState::Running | ServiceState::StartPending => {
            Err("service is still running after stop retries".into())
        }
        ServiceState::Unknown => Err("could not verify final SCM state".into()),
    }
}

/// Verifies through an open process handle that the process image file name still
/// matches the expected executable name.
///
/// SECURITY (L-6, TOCTOU guard): the PID may have been reused between the
/// ToolHelp32 snapshot and `OpenProcess` — never terminate based on the stale
/// snapshot name alone. Querying the image path from the handle closes the race.
pub fn process_image_matches(handle: HANDLE, expected_exe_name: &str) -> bool {
    unsafe {
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        if QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_err()
        {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .map_or(false, |n| n.eq_ignore_ascii_case(expected_exe_name))
    }
}

fn process_image_path(handle: HANDLE) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .ok()?;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..size as usize])))
}

fn process_matches_paths(handle: HANDLE, expected: &[String]) -> bool {
    process_image_path(handle)
        .and_then(|p| fs::canonicalize(p).ok())
        .map(|p| p.to_string_lossy().to_lowercase())
        .is_some_and(|p| expected.contains(&p))
}

fn process_id_exists(pid: u32) -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID == pid {
                    found = true;
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

/// Terminates only processes whose canonical image path belongs to this install,
/// then waits on the same process handles so WinDivert handles are released.
pub fn terminate_processes_at_paths(
    paths: &[PathBuf],
    wait_timeout: Duration,
) -> Result<usize, String> {
    let expected: Vec<String> = paths
        .iter()
        .filter_map(|p| fs::canonicalize(p).ok())
        .map(|p| p.to_string_lossy().to_lowercase())
        .collect();
    if expected.is_empty() {
        return Ok(0);
    }

    let expected_names: Vec<String> = paths
        .iter()
        .filter_map(|p| p.file_name())
        .filter_map(|n| n.to_str())
        .map(|n| n.to_lowercase())
        .collect();
    let mut terminated = 0usize;
    let mut errors = Vec::new();
    let wait_ms = wait_timeout.as_millis().min(u32::MAX as u128) as u32;

    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Err("could not enumerate processes".into());
        };

        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                let pid = entry.th32ProcessID;

                if pid != std::process::id() && expected_names.contains(&exe_name) {
                    match OpenProcess(
                        PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
                        false,
                        pid,
                    ) {
                        Ok(handle) => {
                            if process_matches_paths(handle, &expected) {
                                if TerminateProcess(handle, 1).is_ok() {
                                    match WaitForSingleObject(handle, wait_ms) {
                                        WAIT_OBJECT_0 => terminated += 1,
                                        WAIT_TIMEOUT => {
                                            errors.push(format!("PID {pid} did not exit in time"));
                                        }
                                        _ => errors.push(format!("could not wait for PID {pid}")),
                                    }
                                } else {
                                    let terminate_error = std::io::Error::last_os_error();
                                    if WaitForSingleObject(handle, 1000) == WAIT_OBJECT_0 {
                                        terminated += 1;
                                    } else {
                                        errors.push(format!(
                                            "could not terminate PID {pid}: {terminate_error}"
                                        ));
                                    }
                                }
                            }
                            let _ = CloseHandle(handle);
                        }
                        Err(e) => {
                            let owned_and_alive = OpenProcess(
                                PROCESS_QUERY_LIMITED_INFORMATION,
                                false,
                                pid,
                            )
                            .map(|handle| {
                                let matches = process_matches_paths(handle, &expected);
                                let _ = CloseHandle(handle);
                                matches
                            })
                            .unwrap_or(false)
                                && process_id_exists(pid);
                            if owned_and_alive {
                                errors.push(format!("could not open PID {pid}: {}", e));
                            }
                        }
                    }
                }

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }

    if errors.is_empty() {
        Ok(terminated)
    } else {
        Err(errors.join("; "))
    }
}

/// Discovers and terminates any orphaned `winws2.exe` or `winws.exe` processes,
/// protecting any actively running supervised process ID.
pub fn kill_stray_winws2_processes(exclude_pid: Option<u32>) -> usize {
    let mut terminated_count = 0;
    // winws2-split.exe is a winws2 build under another name: a stray split
    // engine left behind by a crash must die with the rest, or it would
    // keep holding WinDivert while the UI reports "stopped".
    let targets = ["winws2.exe", "winws.exe", "winws2-split.exe"];

    unsafe {
        if let Ok(handle) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

            if Process32FirstW(handle, &mut entry).is_ok() {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);

                    if targets.iter().any(|&t| exe_name.eq_ignore_ascii_case(t)) {
                        let pid = entry.th32ProcessID;
                        if Some(pid) != exclude_pid {
                            // Open with query rights too so we can re-verify the
                            // image name from the handle (L-6 TOCTOU guard).
                            if let Ok(proc_handle) = OpenProcess(
                                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                                false,
                                pid,
                            ) {
                                // Re-verify: the PID may have been reused since the snapshot.
                                let confirmed = targets
                                    .iter()
                                    .any(|&t| process_image_matches(proc_handle, t));
                                if confirmed && TerminateProcess(proc_handle, 1).is_ok() {
                                    terminated_count += 1;
                                }
                                let _ = CloseHandle(proc_handle);
                            }
                        }
                    }

                    if Process32NextW(handle, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(handle);
        }
    }

    terminated_count
}

/// Discovers and terminates any orphaned `zapret2-svc.exe` supervisor processes.
///
/// Quit's force-kill fallback: a storm-starved svc runtime stops accepting pipe
/// connections, so the graceful shutdown command can never land and the svc
/// would keep filtering traffic with no GUI behind. Killing the svc closes its
/// Job Object (`KILL_ON_JOB_CLOSE`), which takes the supervised winws with it.
pub fn kill_stray_svc_processes(exclude_pid: Option<u32>) -> usize {
    let mut terminated_count = 0;
    let target = "zapret2-svc.exe";

    unsafe {
        if let Ok(handle) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

            if Process32FirstW(handle, &mut entry).is_ok() {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);

                    if exe_name.eq_ignore_ascii_case(target) {
                        let pid = entry.th32ProcessID;
                        if Some(pid) != exclude_pid {
                            if let Ok(proc_handle) = OpenProcess(
                                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                                false,
                                pid,
                            ) {
                                // L-6 TOCTOU guard: re-verify the image from the handle.
                                if process_image_matches(proc_handle, target)
                                    && TerminateProcess(proc_handle, 1).is_ok()
                                {
                                    terminated_count += 1;
                                }
                                let _ = CloseHandle(proc_handle);
                            }
                        }
                    }

                    if Process32NextW(handle, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(handle);
        }
    }

    terminated_count
}
