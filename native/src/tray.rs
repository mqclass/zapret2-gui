//! Windows notification area. Only the explicit tray button hides a window.
use crate::Dashboard;
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

const ID: &str = "nezapretka.labs";
const SHOW: &str = "labs.show";
const EXIT: &str = "labs.exit";

fn icon(ui: &Dashboard) -> Option<Icon> {
    let pixels = ui.get_labs_icon().to_rgba8()?;
    Icon::from_rgba(pixels.as_bytes().to_vec(), pixels.width(), pixels.height()).ok()
}

fn install(ui: &Dashboard) -> Option<TrayIcon> {
    let title = if ui.get_demo() {
        "Незапретка Labs · Демо"
    } else {
        "Незапретка Labs"
    };
    let show = MenuItem::with_id(SHOW, "Показать окно", true, None);
    let exit = MenuItem::with_id(EXIT, "Выйти из Labs", true, None);
    let menu = Menu::with_items(&[&show, &exit]).ok()?;
    let tray = TrayIconBuilder::new()
        .with_id(ID)
        .with_tooltip(title)
        .with_icon(icon(ui)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()?;
    // Building the icon can succeed while Explorer is unavailable. Updating
    // the tooltip checks the result of Shell_NotifyIconW(NIM_MODIFY).
    tray.set_tooltip(Some(title)).ok()?;
    Some(tray)
}

pub fn attach(ui: &Dashboard) {
    // The handlers are process-wide. Queue all actions so removal never
    // destroys a tray window from inside its own Windows message handler.
    let target = ui.as_weak();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            id,
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            if id.as_ref() == ID {
                let _ = target.upgrade_in_event_loop(|ui| ui.invoke_reveal());
            }
        }
    }));
    let target = ui.as_weak();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id().as_ref() {
        SHOW => {
            let _ = target.upgrade_in_event_loop(|ui| ui.invoke_reveal());
        }
        EXIT => {
            let _ = slint::quit_event_loop();
        }
        _ => {}
    }));
    let current = Rc::new(RefCell::new(None));
    let slot = current.clone();
    let weak = ui.as_weak();
    ui.on_install_tray(move || {
        let Some(tray) = weak.upgrade().and_then(|ui| install(&ui)) else {
            return false;
        };
        slot.replace(Some(tray));
        true
    });
    ui.on_remove_tray(move || {
        current.take();
    });
}
