//! One dashboard owns the data and history. Both windows use the same refresh
//! handler, including when the user switches windows during an outstanding read.
use crate::{Dashboard, Mini};
use slint::{ComponentHandle, PlatformError, Timer, TimerMode};
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
    time::Duration,
};

fn sync(ui: &Dashboard, mini: &Mini) {
    mini.set_data(ui.get_data());
    mini.set_theme(ui.get_theme());
    mini.set_busy(ui.get_busy());
    mini.set_demo(ui.get_demo());
    mini.set_control_mode(ui.get_control_mode());
    mini.set_stale(ui.get_stale());
    mini.set_checked_at(ui.get_checked_at());
    mini.set_tray_error(ui.get_tray_error());
}

fn exit_on_close(window: &slint::Window) {
    window.on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
}

fn with_hwnd<T>(
    window: &slint::Window,
    action: impl FnOnce(windows_sys::Win32::Foundation::HWND) -> T,
) -> Option<T> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let provider = window.window_handle();
    let handle = provider.window_handle().ok()?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return None;
    };
    Some(action(win32.hwnd.get() as _))
}

fn reveal(window: &slint::Window) {
    if window.is_minimized() {
        window.set_minimized(false);
    }
    // Windows can decline focus; leave that decision to the foreground policy.
    with_hwnd(window, |hwnd| unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd)
    });
}

fn set_topmost(window: &slint::Window, pinned: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowPos, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, WS_EX_TOPMOST,
    };
    // SAFETY: borrow the mini window on its UI thread, never cache the HWND.
    with_hwnd(window, |hwnd| unsafe {
        let apply = |level| {
            SetWindowPos(
                hwnd,
                level,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            ) != 0
        };
        let is_topmost = || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
        if !pinned {
            return apply(HWND_NOTOPMOST) && !is_topmost();
        }
        // On a newly shown Winit window Windows can accept HWND_TOPMOST
        // without setting the bit. Reset the level before a single retry.
        apply(HWND_TOPMOST)
            && (is_topmost() || (apply(HWND_NOTOPMOST) && apply(HWND_TOPMOST) && is_topmost()))
    })
    .unwrap_or(false)
}

fn create(ui: &Dashboard) -> Result<Mini, PlatformError> {
    let mini = Mini::new()?;
    exit_on_close(mini.window());
    let main = ui.as_weak();
    mini.on_hide_to_tray(move || {
        if let Some(ui) = main.upgrade() {
            ui.invoke_hide_to_tray();
        }
    });
    let small = mini.as_weak();
    mini.on_toggle_pin(move || {
        let Some(mini) = small.upgrade() else { return };
        let pinned = !mini.get_pinned();
        let applied = set_topmost(mini.window(), pinned);
        mini.set_pin_error(!applied);
        if applied {
            mini.set_pinned(pinned);
        }
    });
    let main = ui.as_weak();
    mini.on_refresh(move || {
        if let Some(ui) = main.upgrade() {
            ui.invoke_refresh();
        }
    });
    let main = ui.as_weak();
    let small = mini.as_weak();
    mini.on_expand(move || {
        let (Some(ui), Some(mini)) = (main.upgrade(), small.upgrade()) else {
            return;
        };
        if ui.show().is_err() {
            mini.set_restore_error(true);
            return;
        }
        if mini.get_pinned() {
            mini.invoke_toggle_pin();
        }
        if mini.hide().is_err() {
            mini.set_restore_error(true);
        }
    });
    Ok(mini)
}

fn open(ui: &Dashboard, slot: &OnceCell<Mini>) -> Result<(), PlatformError> {
    if slot.get().is_none() {
        let _ = slot.set(create(ui)?);
    }
    let mini = slot.get().expect("initialized above");
    mini.set_restore_error(false);
    mini.set_pin_error(false);
    sync(ui, mini);
    // Keep a visible window throughout the switch.
    mini.show()?;
    if mini.get_pinned() {
        mini.invoke_toggle_pin();
    }
    if ui.window().is_visible() {
        if let Err(error) = ui.hide() {
            let _ = mini.hide();
            return Err(error);
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Hidden {
    Dashboard,
    Mini,
}

fn attach_visibility(ui: &Dashboard, slot: &Rc<OnceCell<Mini>>) {
    exit_on_close(ui.window());
    let hidden = Rc::new(Cell::new(None));
    let parked = hidden.clone();
    let small = slot.clone();
    let weak = ui.as_weak();
    let warning = Timer::default();
    ui.on_hide_to_tray(move || {
        let Some(ui) = weak.upgrade() else { return };
        if parked.get().is_some() {
            return;
        }
        warning.stop();
        ui.set_confirm_stop(false);
        ui.set_tray_error(false);
        ui.invoke_sync_mini();
        if ui.invoke_install_tray() {
            let result = if let Some(mini) = small.get().filter(|m| m.window().is_visible()) {
                mini.hide().map(|_| Hidden::Mini)
            } else {
                ui.hide().map(|_| Hidden::Dashboard)
            };
            if let Ok(mode) = result {
                parked.set(Some(mode));
                return;
            }
            ui.invoke_remove_tray();
        }
        ui.set_tray_error(true);
        ui.invoke_sync_mini();
        let target = ui.as_weak();
        warning.start(TimerMode::SingleShot, Duration::from_secs(4), move || {
            if let Some(ui) = target.upgrade() {
                ui.set_tray_error(false);
                ui.invoke_sync_mini();
            }
        });
    });
    let small = slot.clone();
    let weak = ui.as_weak();
    ui.on_reveal(move || {
        let Some(ui) = weak.upgrade() else { return };
        if let Some(mode) = hidden.get() {
            let restored_mini = matches!(mode, Hidden::Mini)
                && small.get().is_some_and(|mini| {
                    sync(&ui, mini);
                    if mini.show().is_err() {
                        return false;
                    }
                    if mini.get_pinned() && !set_topmost(mini.window(), true) {
                        mini.set_pinned(false);
                        mini.set_pin_error(true);
                    }
                    true
                });
            if !restored_mini && ui.show().is_err() {
                // Keep the tray entry available for retry or exit.
                return;
            }
            hidden.set(None);
            ui.invoke_remove_tray();
        }
        if let Some(mini) = small.get().filter(|m| m.window().is_visible()) {
            reveal(mini.window());
        } else {
            reveal(ui.window());
        }
    });
}

pub fn attach(ui: &Dashboard) -> Rc<OnceCell<Mini>> {
    let slot = Rc::new(OnceCell::<Mini>::new());
    attach_visibility(ui, &slot);
    let small = slot.clone();
    let weak = ui.as_weak();
    ui.on_open_mini(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_confirm_stop(false);
            ui.set_mini_error(open(&ui, &small).is_err());
        }
    });
    let small = slot.clone();
    let weak = ui.as_weak();
    ui.on_sync_mini(move || {
        if let (Some(ui), Some(mini)) = (weak.upgrade(), small.get()) {
            if mini.window().is_visible() {
                sync(&ui, mini);
            }
        }
    });
    let expiry = Timer::default();
    let weak = ui.as_weak();
    ui.on_snapshot_updated(move || {
        let Some(ui) = weak.upgrade() else { return };
        expiry.stop();
        if (!ui.get_demo() || ui.get_control_mode()) && ui.get_data().received {
            let weak = ui.as_weak();
            expiry.start(TimerMode::SingleShot, Duration::from_secs(30), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_stale(true);
                    ui.set_can_stop(false);
                    ui.set_confirm_stop(false);
                    ui.invoke_sync_mini();
                }
            });
        }
    });
    slot
}
