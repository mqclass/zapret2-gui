mod commands;
mod warp;
mod engine;
mod svc_client;
mod svc_ipc;
mod platform;

use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

use commands::AppState;
use commands::CachedBinaries;
use engine::supervisor::Supervisor;
use crate::platform::privileges::{ensure_elevated, is_elevated};

/// Extra Chromium flags for the main window, mirroring the old
/// tauri.conf.json value (the window is built in code now, issue #8).
const ADDITIONAL_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";

#[tokio::main]
async fn main() {
    // Update helper mode: the staged binary performs the install swap
    // after the GUI that handed off has exited (see
    // platform::windows::updater::run_update_helper). Must run before
    // any UI, WebView2 or elevation work — the helper just moves files
    // and relaunches, inheriting the handing-off process's token.
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(pos) = args.iter().position(|a| a == "--apply-update") {
            match args.get(pos + 1) {
                Some(plan) => std::process::exit(
                    crate::platform::updater::run_update_helper(std::path::Path::new(plan)),
                ),
                None => std::process::exit(1),
            }
        }
    }

    // 0. WebView2 pre-flight: the UI cannot render without the system WebView2
    //    runtime. Show a plain-language dialog instead of a raw framework error.
    crate::platform::webview_check::ensure_webview2();

    // 1. Enforce Administrator elevation for WinDivert driver registration.
    //    If the user declines the UAC prompt, the app still starts but the UI shows
    //    an admin gate and engine start is refused until elevated (see start_supervisor).
    let elevated = is_elevated().unwrap_or(false);
    if !elevated {
        // Attempt automatic UAC elevation
        if let Err(e) = ensure_elevated() {
            eprintln!("Warning: Failed to auto-elevate: {}", e);
        }
    }

    // 2. Initialize supervisor engine with Windows Job Object isolation
    let supervisor = Arc::new(
        Supervisor::new().expect("Failed to initialize Windows Job Object and supervisor"),
    );
    let diagnostics = Arc::new(engine::DiagnosticsService::new());

    let supervisor_clone = supervisor.clone();
    let diagnostics_clone = diagnostics.clone();

    // 2b. Initialize the native Telegram bridge manager. The MTProto→WebSocket
    // bridge runs as a Tokio task (no external executable), sharing the
    // supervisor only as a funnel into the common log buffer. It starts
    // in-process, but migrates into zapret2-svc.exe as soon as we attach
    // to the svc — so a GUI crash never kills the bridge either.
    let tgproxy = Arc::new(engine::tgproxy::TgProxyManager::new(supervisor.clone()));
    let tgproxy_backend =
        Arc::new(parking_lot::RwLock::new(crate::svc_client::TgproxyBackend::Local(
            tgproxy.clone(),
        )));

    // 3. Build Tauri v2 application
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // Intercept close button and hide to system tray instead of terminating
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .manage(AppState {
            exit_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            start_gate: Arc::new(tokio::sync::RwLock::new(())),
            backend: Arc::new(parking_lot::RwLock::new(
                crate::svc_client::SupervisorBackend::Local(supervisor_clone),
            )),
            diagnostics: diagnostics_clone,
            cached_binaries: Arc::new(parking_lot::RwLock::new(CachedBinaries {
                resolved: None,
                resolved_at: None,
            })),
            // No external sidecars: the Telegram bridge runs in-process,
            // so there is nothing holding files for install_update to gate on.
            sidecars: Vec::new(),
            tgproxy: tgproxy_backend,
            classifier_lock: Arc::new(tokio::sync::Mutex::new(())),
            classifier_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            classifier_restored: Arc::new(parking_lot::Mutex::new(None)),
        })
        .setup(move |app| {
            // The main window is built here, not from tauri.conf.json:
            // on Windows the WebView2 data folder must follow the
            // interactive session user when the process token belongs
            // to another account (run-as-admin, issue #8). The values
            // below mirror the old tauri.conf.json window one-to-one.
            let window_builder = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .title("zapret2")
            .inner_size(1050.0, 760.0)
            .min_inner_size(850.0, 620.0)
            .resizable(true)
            .center()
            .decorations(false)
            .additional_browser_args(ADDITIONAL_BROWSER_ARGS);
            #[cfg(windows)]
            let window_builder =
                match crate::platform::webview_data_dir::session_user_data_dir() {
                    Some(dir) => {
                        if let crate::svc_client::SupervisorBackend::Local(s) = &*app
                            .state::<crate::commands::AppState>()
                            .backend
                            .read()
                        {
                            s.log(
                                "info",
                                &format!(
                                    "Папка данных WebView2 перенаправлена на пользователя сессии: {}",
                                    dir.display()
                                ),
                            );
                        }
                        window_builder.data_directory(dir)
                    }
                    None => window_builder,
                };
            window_builder.build()?;

            // One-shot repair for the 1.2.1 -> 1.3.0 transition: that
            // upgrade ran under the old app's defective restore, which
            // never carried the live *-user.txt files into the new
            // bin/lists. Rescue them from the backup slot (the old tree,
            // still on disk) before anything reads or writes the lists
            // — the supervisor resolves its hostlist paths from the
            // working lists directory on first engine use. Synchronous
            // and best-effort:
            // a couple of directory reads, errors only logged.
            crate::platform::updater::rescue_user_lists_at_startup();

            let handle = app.handle().clone();
            // If a svc instance is already running (e.g. the GUI was restarted
            // while the bypass stayed up), attach to it instead of the local
            // engine. The Telegram bridge follows: it runs inside the svc.
            // A stale running svc (older binary, e.g. after a manual zip
            // upgrade) is restarted once inside the attach; no svc is ever
            // spawned here — that is the Start button's job.
            {
                let app_state = handle.state::<crate::commands::AppState>();
                let backend = app_state.backend.clone();
                let tgproxy_backend = app_state.tgproxy.clone();
                let restored = app_state.classifier_restored.clone();
                let exit_started = app_state.exit_started.clone();
                let start_gate = app_state.start_gate.clone();
                let handle_clone = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let _start_guard = start_gate.read().await;
                    if exit_started.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    match crate::svc_client::attach_to_running_svc(
                        std::time::Duration::from_secs(10),
                    )
                    .await
                    {
                        Ok(Some(client)) => {
                            if exit_started.load(std::sync::atomic::Ordering::SeqCst) {
                                return;
                            }
                            *backend.write() =
                                crate::svc_client::SupervisorBackend::Remote(client.clone());
                            // The bridge follows into the svc; stop any
                            // in-process copy first so two never coexist.
                            let old_tgproxy = tgproxy_backend.read().clone();
                            old_tgproxy.stop_local_for_migration().await;
                            *tgproxy_backend.write() =
                                crate::svc_client::TgproxyBackend::Remote(client);
                            // Re-check the local copy: the 3s bridge
                            // autostart may have fired while a svc restart
                            // was in flight.
                            old_tgproxy.stop_local_for_migration().await;
                            // A slow restart may have let the 3s bridge
                            // autostart take the port locally; the fresh
                            // svc's one-shot autostart then either takes
                            // a fallback port or fails outright. If the
                            // bridge is enabled but not running in the
                            // svc, start it there (best-effort; a
                            // running bridge is left alone).
                            if crate::platform::settings::settings_snapshot().tgproxy_enabled {
                                let tgproxy = tgproxy_backend.read().clone();
                                let running = matches!(
                                    tgproxy.get_status().await.state,
                                    crate::engine::SupervisorState::Running
                                        | crate::engine::SupervisorState::Starting
                                );
                                if !running {
                                    if let Err(e) = tgproxy.start().await {
                                        eprintln!(
                                            "svc attach: failed to start Telegram bridge in svc: {e}"
                                        );
                                    }
                                }
                            }
                            tauri::async_runtime::spawn(
                                crate::svc_client::SvcClient::forward_events(handle_clone),
                            );
                        }
                        Ok(None) => {}
                        Err(e) => {
                            eprintln!("svc attach at startup failed: {e}");
                            // Persist to the GUI log as well: on a desktop
                            // launch stderr is invisible, and this is the
                            // only trace of a failed attach (issue #9: the
                            // failure used to be fully silent).
                            if let crate::svc_client::SupervisorBackend::Local(s) =
                                &*backend.read()
                            {
                                s.log(
                                    "error",
                                    &format!(
                                        "Не удалось подключиться к службе zapret2-svc: {e}"
                                    ),
                                );
                            }
                        }
                    }
                    // Block classifier dead-man (§4.3): if the previous GUI
                    // died mid-classification, the engine may still be
                    // stopped. Runs here, AFTER the attach probe above, in
                    // the same task — never on a timer. A stale-svc restart
                    // takes 1-3 s (up to ~50 s worst case), so a fixed
                    // delay could fire mid-restart: restore would snapshot
                    // the still-Local backend and start the engine locally,
                    // and the later flip to Remote would orphan it (no
                    // Drop, no stop-on-migration for the engine). After the
                    // probe the backend is final with respect to this
                    // probe, whichever way it went — Remote, still
                    // Local, or errored.
                    crate::commands::restore_classifier_session_at_startup(backend, restored)
                        .await;
                });
            }
            let sink: Arc<dyn crate::engine::EventSink> =
                Arc::new(crate::engine::TauriSink::new(handle.clone()));
            supervisor.set_event_sink(sink.clone());
            tgproxy.set_event_sink(sink.clone());
            diagnostics.start_polling_loop(move |report| sink.emit_probe_update(&report));

            // If the Telegram proxy was left enabled, restore it (best-effort).
            // Runs after the attach probe above, so it lands in the svc when
            // one is running.
            let tgproxy_auto = handle
                .state::<crate::commands::AppState>()
                .tgproxy
                .clone();
            let start_gate = handle
                .state::<crate::commands::AppState>()
                .start_gate
                .clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let _start_guard = start_gate.read().await;
                if handle
                    .state::<crate::commands::AppState>()
                    .exit_started
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return;
                }
                let enabled = crate::platform::settings::settings_snapshot().tgproxy_enabled;
                if enabled {
                    // Drop the parking_lot guard before .await: the guard is
                    // not Send, and spawn requires a Send future.
                    let tgproxy = tgproxy_auto.read().clone();
                    if let Err(e) = tgproxy.start().await {
                        eprintln!("Warning: Failed to auto-start Telegram proxy: {}", e);
                    }
                }
            });

            // If started via Windows autostart with --minimized or --autostart
            let is_autostart = std::env::args().any(|a| a == "--minimized" || a == "--autostart");
            if is_autostart {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }

                // Automatically start bypass engine on Windows logon
                let backend_auto = app.state::<crate::commands::AppState>().backend.clone();
                let tgproxy_auto =
                    app.state::<crate::commands::AppState>().tgproxy.clone();
                let app_auto = app.handle().clone();
                let start_gate = app_auto
                    .state::<crate::commands::AppState>()
                    .start_gate
                    .clone();
                tauri::async_runtime::spawn(async move {
                    // Small delay to allow Windows network adapters to finish DHCP/gateway connection
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    let _start_guard = start_gate.read().await;
                    if app_auto
                        .state::<crate::commands::AppState>()
                        .exit_started
                        .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        return;
                    }

                    // Migrate to the detached svc when its binary is present.
                    // Bind the clone first: parking_lot guard is not Send.
                    // A locally running bridge is stopped first (transiently):
                    // the svc autostarts its own copy and must find the port
                    // free; the local copy is re-checked after the swap too,
                    // in case the 3s bridge autostart fired mid-attach.
                    let backend_snapshot = backend_auto.read().clone();
                    if crate::svc_client::backend_needs_attach(&backend_snapshot).await
                    {
                        let old_tgproxy = tgproxy_auto.read().clone();
                        let bridge_was_running =
                            old_tgproxy.stop_local_for_migration().await;
                        if let Ok(client) = crate::svc_client::ensure_svc_attached(
                            std::time::Duration::from_secs(10),
                        )
                        .await
                        {
                            *backend_auto.write() =
                                crate::svc_client::SupervisorBackend::Remote(client.clone());
                            // The bridge follows the engine into the svc.
                            *tgproxy_auto.write() =
                                crate::svc_client::TgproxyBackend::Remote(client);
                            old_tgproxy.stop_local_for_migration().await;
                            let h = app_auto.clone();
                            tokio::spawn(async move {
                                crate::svc_client::SvcClient::forward_events(h).await;
                            });
                        } else if bridge_was_running {
                            old_tgproxy.restart_local().await;
                        }
                    }
                    if app_auto
                        .state::<crate::commands::AppState>()
                        .exit_started
                        .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        return;
                    }
                    let b = backend_auto.read().clone();
                    if let Err(e) = b.start(None, None).await {
                        eprintln!("Warning: Failed to auto-start bypass on boot: {}", e);
                    }
                });
            }

            // Build System Tray Menu
            let toggle_item = MenuItem::with_id(app, "toggle", "Открыть окно zapret2", true, None::<&str>)?;
            let start_item = MenuItem::with_id(app, "start", "Включить обход", true, None::<&str>)?;
            let stop_item = MenuItem::with_id(app, "stop", "Выключить обход", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Выход из программы", true, None::<&str>)?;

            let tray_menu = Menu::with_items(
                app,
                &[
                    &toggle_item,
                    &start_item,
                    &stop_item,
                    &quit_item,
                ],
            )?;

            let icon = match app.default_window_icon().cloned() {
                Some(i) => i,
                None => tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png")).expect("Failed to load embedded tray icon"),
            };

            let _tray = TrayIconBuilder::new()
                .menu(&tray_menu)
                .icon(icon)
                .tooltip("zapret2")
                .show_menu_on_left_click(false)
                .on_menu_event(move |app_h, event| {
                    match event.id.as_ref() {
                        "toggle" => {
                            if let Some(window) = app_h.get_webview_window("main") {
                                if window.is_visible().unwrap_or(false) {
                                    let _ = window.hide();
                                } else {
                                    let _ = window.show();
                                    let _ = window.unminimize();
                                    let _ = window.set_focus();
                                }
                            }
                        }
                        "start" => {
                            let backend = app_h.state::<crate::commands::AppState>().backend.clone();
                            let tgproxy_backend =
                                app_h.state::<crate::commands::AppState>().tgproxy.clone();
                            let start_gate = app_h
                                .state::<crate::commands::AppState>()
                                .start_gate
                                .clone();
                            let h = app_h.clone();
                            tokio::spawn(async move {
                                let _start_guard = start_gate.read().await;
                                if h.state::<crate::commands::AppState>()
                                    .exit_started
                                    .load(std::sync::atomic::Ordering::SeqCst)
                                {
                                    return;
                                }
                                // Same svc-migration policy as the Start button.
                                let backend_snapshot = backend.read().clone();
                                if crate::svc_client::backend_needs_attach(&backend_snapshot).await
                                {
                                    let old_tgproxy = tgproxy_backend.read().clone();
                                    let bridge_was_running =
                                        old_tgproxy.stop_local_for_migration().await;
                                    if let Ok(client) =
                                        crate::svc_client::ensure_svc_attached(
                                            std::time::Duration::from_secs(10),
                                        )
                                        .await
                                    {
                                        *backend.write() =
                                            crate::svc_client::SupervisorBackend::Remote(client.clone());
                                        // The bridge follows the engine into the svc.
                                        *tgproxy_backend.write() =
                                            crate::svc_client::TgproxyBackend::Remote(client);
                                        old_tgproxy.stop_local_for_migration().await;
                                        tokio::spawn(
                                            crate::svc_client::SvcClient::forward_events(h),
                                        );
                                    } else if bridge_was_running {
                                        old_tgproxy.restart_local().await;
                                    }
                                }
                                let b = backend.read().clone();
                                let _ = b.start(None, None).await;
                            });
                        }
                        "stop" => {
                            let backend = app_h.state::<crate::commands::AppState>().backend.clone();
                            tokio::spawn(async move {
                                let b = backend.read().clone();
                                let _ = b.stop().await;
                            });
                        }
                        "quit" => {
                            let h = app_h.clone();
                            tokio::spawn(async move {
                                // Explicit Quit fully stops everything: in-process
                                // components, then the svc (which owns the engine +
                                // bridge once attached) stops both and terminates
                                // itself. The X button only hides to tray.
                                if let Err(e) = commands::graceful_exit(&h).await {
                                    eprintln!("Quit teardown failed: {e}");
                                    if let Some(window) = h.get_webview_window("main") {
                                        let _ = window.show();
                                    }
                                    h.dialog()
                                        .message(format!(
                                            "Движок или драйвер не удалось остановить полностью.\n\n{e}"
                                        ))
                                        .title("Не удалось завершить программу")
                                        .show(|_| {});
                                }
                            });
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    match event {
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                        | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        } => {
                            let app = tray.app_handle();
                            if let Some(window) = app.get_webview_window("main") {
                                if window.is_visible().unwrap_or(false) {
                                    let _ = window.hide();
                                } else {
                                    let _ = window.show();
                                    let _ = window.unminimize();
                                    let _ = window.set_focus();
                                }
                            }
                        }
                        _ => {}
                    }
                })
                .build(app)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_system_status,
            commands::get_supervisor_status,
            commands::list_strategies,
            commands::start_supervisor,
            commands::stop_supervisor,
            commands::get_probe_metrics,
            commands::refresh_probes,
            commands::get_logs,
            commands::clear_logs,
            commands::relaunch_elevated,
            commands::kill_stray_processes,
            commands::scan_conflicts,
            commands::resolve_conflicts,
            commands::check_windivert_driver,
            commands::repair_windivert_driver,
            commands::save_custom_profile,
            commands::delete_custom_profile,
            commands::parse_args_string,
            commands::get_autostart_status,
            commands::set_autostart_status,
            commands::exit_app,
            commands::list_domain_files,
            commands::read_domain_list,
            commands::add_domain_to_list,
            commands::remove_domain_from_list,
            commands::remove_auto_domain,
            commands::flush_dns_cache,
            commands::open_lists_folder,
            commands::reveal_lists_folder,
            commands::open_logs_folder,
            commands::get_log_file_path,
            commands::ping_custom_target,
            commands::probe_strategy,
            commands::probe_strategy_screen,
            commands::classify_target,
            commands::cancel_classify_target,
            commands::take_classifier_restored,
            commands::set_last_strategy,
            commands::get_app_settings,
            commands::save_app_settings,
            commands::set_notifications_enabled,
            commands::set_watchdog_enabled,
            commands::set_auto_hostlist_enabled,
            commands::set_engine_debug,
            commands::set_monkey_driver_enabled,
            commands::set_quic_to_tcp_enabled,
            commands::set_watchdog_interval,
            commands::set_accent_color,
            commands::list_transports,
            commands::get_active_transport,
            commands::set_active_transport,
            commands::set_transport_config,
            commands::validate_transport_config,
            commands::export_diagnostics_bundle,
            commands::set_split_tunnel_mode,
            commands::run_auto_doctor,
            commands::get_dns_status,
            warp::warp_client,
            commands::set_system_dns,
            commands::add_custom_dns,
            commands::remove_custom_dns,
            commands::list_running_apps,
            commands::get_app_split_config,
            commands::set_app_split_config,
            commands::get_split_dns_domains,
            commands::add_split_dns_domain,
            commands::remove_split_dns_domain,
            commands::get_smart_hosts_status,
            commands::enable_smart_hosts,
            commands::disable_smart_hosts,
            commands::refresh_smart_hosts,
            commands::set_smart_hosts_sources,
            commands::set_smart_hosts_adblock,
            commands::maybe_refresh_smart_hosts,
            commands::set_youtube_throttle_enabled,
            commands::run_youtube_throttle_check,
            commands::set_youtube_asset_healing_enabled,
            commands::run_youtube_asset_check,
            commands::get_tgproxy_status,
            commands::start_tgproxy,
            commands::stop_tgproxy,
            commands::set_tgproxy_config,
            commands::regenerate_tgproxy_secret,
            commands::set_tgproxy_mode,
            commands::set_tgproxy_routes,
            commands::test_tgproxy_connection,
            commands::set_tgproxy_lan,
            commands::benchmark_youtube_speed,
            commands::sync_remote_lists,
            commands::check_for_updates,
            commands::download_update,
            commands::cancel_update_download,
            commands::install_update,
            commands::get_sidecar_statuses,
            commands::get_update_prefs,
            commands::set_auto_update_enabled,
            commands::window_minimize,
            commands::window_toggle_maximize,
            commands::window_start_dragging,
            commands::window_close,
        ])
        .run(tauri::generate_context!())
        .expect("Error while running zapret2 Tauri supervisor application");
}
