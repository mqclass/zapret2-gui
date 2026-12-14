//! A second desktop launch only activates the current window (issue #28).
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{plugin::TauriPlugin, Manager, WebviewWindow, Wry};

pub fn background_launch(mut args: impl Iterator<Item = String>) -> bool {
    args.any(|a| a == "--minimized" || a == "--autostart")
}

// WebView2 keeps the target until explicitly changed. Let the hidden renderer
// trim memory while the watchdog and in-flight work can still run scripts.
#[cfg(windows)]
pub fn set_view_visible(view: &tauri::Webview, visible: bool) -> tauri::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW as LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL as NORMAL,
    };
    use windows_core::Interface;

    if visible {
        view.show()?;
    } else {
        view.hide()?;
    }
    // SAFETY: Tauri runs this callback on the WebView's owning thread. Read
    // current visibility there so a late callback cannot undo a quick restore.
    // Older runtimes may lack _19. Visibility must still work in that case.
    let _ = view.with_webview(|platform| unsafe {
        let controller = platform.controller();
        let mut shown = windows_core::BOOL::default();
        if controller.IsVisible(&mut shown).is_err() {
            return;
        }
        if let Ok(core) = controller
            .CoreWebView2()
            .and_then(|v| v.cast::<ICoreWebView2_19>())
        {
            let _ = core.SetMemoryUsageTargetLevel(if shown.as_bool() { NORMAL } else { LOW });
        }
    });
    Ok(())
}

pub fn show(window: &WebviewWindow) {
    let _ = window.show();
    let _ = window.unminimize();
    #[cfg(windows)]
    let _ = set_view_visible(window.as_ref(), true);
    let _ = window.set_focus();
}

// WebviewWindow::hide only hides the parent HWND. WebView2 needs its own
// visibility change for document.hidden, timer throttling and cache trimming.
pub fn hide(window: &WebviewWindow) -> tauri::Result<()> {
    window.hide()?;
    #[cfg(windows)]
    set_view_visible(window.as_ref(), false)?;
    Ok(())
}

pub fn toggle(window: &WebviewWindow) {
    if window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false) {
        let _ = hide(window);
    } else {
        show(window);
    }
}

#[cfg(windows)]
pub fn track_minimize(window: &WebviewWindow) {
    let view = window.as_ref().clone();
    let minimized = AtomicBool::new(false);
    window.on_window_event(move |event| {
        if !matches!(event, tauri::WindowEvent::Resized(_)) {
            return;
        }
        let parent = view.window();
        let Ok(now) = parent.is_minimized() else {
            return;
        };
        if minimized.swap(now, Ordering::Relaxed) == now {
            return;
        }
        if now {
            let _ = set_view_visible(&view, false);
        } else if parent.is_visible().unwrap_or(false) {
            let _ = set_view_visible(&view, true);
        }
    });
}

// A user may double-click the shortcut while the login instance is still
// creating its WebView. Remember that request until the window is registered.
#[derive(Default, Clone)]
pub struct Activation(Arc<AtomicBool>);

impl Activation {
    pub fn plugin(&self) -> TauriPlugin<Wry> {
        let activation = self.clone();
        tauri_plugin_single_instance::init(move |app, args, _| {
            if background_launch(args.into_iter().skip(1)) {
                return;
            }
            activation.0.store(true, Ordering::Release);
            if let Some(window) = app.get_webview_window("main") {
                activation.ready(&window);
            }
        })
    }

    pub fn ready(&self, window: &WebviewWindow) {
        if self.0.swap(false, Ordering::AcqRel) {
            show(window);
        }
    }
}
