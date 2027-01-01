use super::{protocol, settings, strategy, HELPER_LABEL, SOCKET_PATH};
use protocol::{Command, EngineStatus, Reply, Request, PROTOCOL_VERSION};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{ActivationPolicy, AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tokio::net::UnixStream;
use tokio::time::timeout;

const IPC_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    helper_installed: bool,
    #[serde(flatten)]
    engine: EngineStatus,
    version: Option<String>,
}

async fn request(command: Command, limit: Duration) -> Result<Reply, String> {
    let reply = timeout(limit, async {
        let mut stream = UnixStream::connect(SOCKET_PATH).await?;
        if stream.peer_cred()?.uid() != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Untrusted macOS helper",
            ));
        }
        protocol::write(
            &mut stream,
            &Request {
                version: PROTOCOL_VERSION,
                command,
            },
        )
        .await?;
        protocol::read(&mut stream).await
    })
    .await
    .map_err(|_| "The macOS helper did not respond in time")?
    .map_err(|error| format!("Could not communicate with the macOS helper: {error}"))?;
    match reply {
        Reply::Error { error } => Err(error),
        reply => Ok(reply),
    }
}

async fn action(command: Command) -> Result<(), String> {
    match request(command, IPC_TIMEOUT).await? {
        Reply::Done => Ok(()),
        _ => Err("Unexpected reply from the macOS helper".into()),
    }
}

#[tauri::command]
async fn macos_status() -> Status {
    let reply = request(Command::Status, Duration::from_secs(3)).await;
    match reply {
        Ok(Reply::Status { status, version }) => Status {
            helper_installed: true,
            engine: status,
            version: Some(version),
        },
        result => {
            let helper_installed = PathBuf::from("/Library/LaunchDaemons")
                .join(format!("{HELPER_LABEL}.plist"))
                .is_file();
            let error = helper_installed.then(|| {
                result
                    .err()
                    .unwrap_or_else(|| "Unexpected reply from the macOS helper".into())
            });
            Status {
                helper_installed,
                engine: EngineStatus {
                    error,
                    ..EngineStatus::default()
                },
                version: None,
            }
        }
    }
}

#[tauri::command]
fn macos_strategies() -> Vec<strategy::StrategyInfo> {
    strategy::strategies()
}

#[tauri::command]
async fn macos_start(app: AppHandle, strategy: String) -> Result<(), String> {
    strategy::Strategy::parse(&strategy)?;
    let contents = settings::load_list(&home(&app)?)?;
    strategy::parse_domains(&contents)?;
    action(Command::Start { strategy, contents }).await
}

#[tauri::command]
async fn macos_stop() -> Result<(), String> {
    action(Command::Stop).await
}

#[tauri::command]
async fn macos_logs() -> Result<Vec<String>, String> {
    match request(Command::Logs, Duration::from_secs(3)).await? {
        Reply::Logs { lines } => Ok(lines),
        _ => Err("Unexpected reply from the macOS helper".into()),
    }
}

#[tauri::command]
async fn macos_install_helper(app: AppHandle) -> Result<(), String> {
    open_package(&app, "Install Helper.pkg").await
}

#[tauri::command]
async fn macos_uninstall_helper(app: AppHandle) -> Result<(), String> {
    open_package(&app, "Remove Helper.pkg").await
}

async fn open_package(app: &AppHandle, file: &str) -> Result<(), String> {
    let package = app
        .path()
        .resource_dir()
        .map_err(|error| error.to_string())?
        .join("macos-packages")
        .join(file);
    if !package.is_file() {
        return Err("Helper package missing. Open zapret2.app from the macOS disk image".into());
    }
    let output = tokio::process::Command::new("/usr/bin/open")
        .arg("--")
        .arg(package)
        .output()
        .await
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "Could not open macOS Installer: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn home(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().home_dir().map_err(|error| error.to_string())
}

#[tauri::command]
fn macos_get_list(app: AppHandle) -> Result<String, String> {
    settings::load_list(&home(&app)?)
}

#[tauri::command]
fn macos_save_list(app: AppHandle, contents: String) -> Result<(), String> {
    settings::save_list(&home(&app)?, &contents)
}

#[tauri::command]
fn macos_reset_list(app: AppHandle) -> Result<String, String> {
    let contents = settings::default_list();
    settings::save_list(&home(&app)?, &contents)?;
    Ok(contents)
}

#[tauri::command]
async fn macos_update_list(app: AppHandle) -> Result<String, String> {
    let contents = settings::download_list().await?;
    settings::save_list(&home(&app)?, &contents)?;
    Ok(contents)
}

#[tauri::command]
fn macos_get_autostart(app: AppHandle) -> Result<bool, String> {
    Ok(settings::autostart_enabled(&home(&app)?))
}

#[tauri::command]
fn macos_set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    settings::set_autostart(&home(&app)?, enabled)
}

fn tray_image() -> Image<'static> {
    // Alpha mask for a Z, tinted by the system to match the menu bar.
    let side = 18;
    let mut pixels = vec![0; side * side * 4];
    for y in 3usize..15 {
        for x in 3..15 {
            if !(5..13).contains(&y) || (x + y).abs_diff(17) <= 1 {
                pixels[(y * side + x) * 4 + 3] = 255;
            }
        }
    }
    Image::new_owned(pixels, side as u32, side as u32)
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = app.set_activation_policy(ActivationPolicy::Regular);
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[derive(Default)]
struct Exiting(AtomicBool);

fn quit(app: &AppHandle) {
    if app.state::<Exiting>().0.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = request(Command::Stop, IPC_TIMEOUT).await {
            if std::path::Path::new(SOCKET_PATH).exists() {
                eprintln!("Could not stop the macOS helper before quitting: {error}");
            }
        }
        app.exit(0);
    });
}

pub(crate) fn run() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("Open zapret2.app from a regular macOS user session");
        return;
    }
    let background = std::env::args().any(|argument| argument == "--background");
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(Exiting::default())
        .invoke_handler(tauri::generate_handler![
            macos_status,
            macos_strategies,
            macos_start,
            macos_stop,
            macos_logs,
            macos_install_helper,
            macos_uninstall_helper,
            macos_get_list,
            macos_save_list,
            macos_reset_list,
            macos_update_list,
            macos_get_autostart,
            macos_set_autostart,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                let _ = window
                    .app_handle()
                    .set_activation_policy(ActivationPolicy::Accessory);
            }
        })
        .setup(move |app| {
            app.set_activation_policy(if background {
                ActivationPolicy::Accessory
            } else {
                ActivationPolicy::Regular
            });
            let open = MenuItem::with_id(app, "show", "Open zapret2", true, None::<&str>)?;
            let exit = MenuItem::with_id(app, "quit", "Quit zapret2", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &exit])?;
            TrayIconBuilder::with_id("zapret2")
                .icon(tray_image())
                .icon_as_template(true)
                .tooltip("zapret2")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => show_window(app),
                    "quit" => quit(app),
                    _ => {}
                })
                .build(app)?;
            WebviewWindowBuilder::new(
                app,
                "main",
                WebviewUrl::App("index.html?platform=macos".into()),
            )
            .title("zapret2")
            .visible(!background)
            .inner_size(940., 740.)
            .min_inner_size(540., 550.)
            .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build zapret2 for macOS")
        .run(|app, event| match event {
            RunEvent::Reopen { .. } => show_window(app),
            RunEvent::ExitRequested {
                api, code: None, ..
            } => {
                api.prevent_exit();
                quit(app);
            }
            _ => {}
        });
}
