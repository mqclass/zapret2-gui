#![windows_subsystem = "windows"]

mod control;
mod guarded;
mod instance;
mod preferences;
mod service;
#[cfg(test)]
mod tests;
mod tray;
mod view;
mod windows;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    let demo_group = std::env::args_os().find_map(|arg| {
        arg.to_str()?
            .strip_prefix("--demo-session=")
            .map(str::to_owned)
    });
    let demo = demo_group.is_some() || std::env::args_os().any(|arg| arg == "--demo");
    let guard = match demo_group {
        Some(id) => {
            let id = u128::from_str_radix(&id, 16)
                .map_err(|_| slint::PlatformError::Other("Invalid demo session".into()))?;
            Some(instance::acquire_demo(id))
        }
        None if demo => None,
        None => Some(instance::acquire()),
    };
    let mut instance = match guard
        .transpose()
        .map_err(|e| slint::PlatformError::Other(e.to_string()))?
    {
        Some(None) => return Ok(()),
        guard => guard.flatten(),
    };
    let ui = Dashboard::new()?;
    ui.set_demo(demo);
    let control_mode = std::env::args_os().any(|arg| arg == "--control");
    let writer = if demo {
        if control_mode {
            install_control(&ui, demo_control);
        } else {
            install_demo(&ui);
        }
        None
    } else {
        if control_mode {
            install_control(&ui, guarded::query);
        } else {
            install_reader(&ui);
        }
        install_appearance(&ui)
    };
    let mini = windows::attach(&ui);
    tray::attach(&ui);
    ui.set_data(Snapshot {
        title: "Читаем состояние…".into(),
        ..Default::default()
    });
    if std::env::args_os().any(|arg| arg == "--mini") {
        ui.invoke_open_mini();
    }
    if !mini.get().is_some_and(|w| w.window().is_visible()) {
        ui.show()?;
    }
    if let Some(guard) = &mut instance {
        let main = ui.as_weak();
        guard
            .listen(move || {
                let _ = main.upgrade_in_event_loop(|ui| ui.invoke_reveal());
            })
            .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    }
    ui.invoke_refresh();
    let result = slint::run_event_loop_until_quit();
    ui.invoke_remove_tray();
    // Disconnect the writer and finish pending saves on normal close.
    ui.on_save_appearance(|| {});
    if let Some(thread) = writer {
        let _ = thread.join();
    }
    result
}

fn install_appearance(ui: &Dashboard) -> Option<std::thread::JoinHandle<()>> {
    use preferences::Preferences;
    let options = Preferences::load();
    ui.set_theme(options.theme);
    ui.set_collapsed(options.collapsed);
    let (send, receive) = std::sync::mpsc::channel::<Preferences>();
    let target = ui.as_weak();
    let writer = std::thread::Builder::new()
        .name("appearance".into())
        .spawn(move || {
            while let Ok(first) = receive.recv() {
                let latest = receive.try_iter().last().unwrap_or(first);
                let failed = latest.save().is_err();
                let _ = target.upgrade_in_event_loop(move |ui| ui.set_save_error(failed));
            }
        });
    let weak = ui.as_weak();
    ui.on_save_appearance(move || {
        let Some(ui) = weak.upgrade() else { return };
        let options = Preferences {
            theme: ui.get_theme(),
            collapsed: ui.get_collapsed(),
        };
        if send.send(options).is_err() {
            ui.set_save_error(true);
        }
    });
    writer.ok()
}

fn install_reader(ui: &Dashboard) {
    let weak = ui.as_weak();
    ui.on_refresh(move || {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_busy() {
            return;
        }
        ui.set_busy(true);
        ui.invoke_sync_mini();
        let target = weak.clone();
        // No service connection or background polling between explicit reads.
        let worker = std::thread::Builder::new().spawn(move || {
            let snapshot = view::snapshot(service::read());
            let _ = target.upgrade_in_event_loop(move |ui| finish(&ui, snapshot));
        });
        if worker.is_err() {
            finish(&ui, view::snapshot(Err(service::Failure::Io)));
        }
    });
}

type ControlReply = Result<control::Response<service::Welcome>, service::Failure>;

fn install_control(ui: &Dashboard, query: fn(control::Request) -> ControlReply) {
    use control::Request;
    ui.set_control_mode(true);
    let offer = std::sync::Arc::new(std::sync::Mutex::new(None));
    let weak = ui.as_weak();
    let dispatch = move |stop: bool| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_busy() {
            return;
        }
        let request = if stop {
            if !ui.get_confirm_stop()
                || !ui.get_can_stop()
                || ui.get_stale()
                || ui.get_page() != 0
                || !ui.window().is_visible()
            {
                return;
            }
            let Some(ticket) = offer.lock().unwrap().take() else {
                return;
            };
            Request::Stop { ticket }
        } else {
            *offer.lock().unwrap() = None;
            Request::Inspect {}
        };
        ui.set_can_stop(false);
        ui.set_confirm_stop(false);
        ui.set_busy(true);
        ui.invoke_sync_mini();
        let target = weak.clone();
        // Tickets stay in Rust and never enter the UI, history or report.
        let slot = offer.clone();
        let worker = std::thread::Builder::new().spawn(move || {
            let result = query(request);
            let _ = target.upgrade_in_event_loop(move |ui| {
                let ticket = result.as_ref().ok().and_then(|r| r.ticket);
                *slot.lock().unwrap() = ticket;
                ui.set_can_stop(ticket.is_some());
                finish_control(&ui, stop, result);
            });
        });
        if worker.is_err() {
            finish_control(&ui, stop, Err(service::Failure::Io));
        }
    };
    let refresh = dispatch.clone();
    ui.on_refresh(move || refresh(false));
    ui.on_stop_engine(move || dispatch(true));
}

fn finish_control(ui: &Dashboard, stop: bool, result: ControlReply) {
    use control::Outcome;
    let mut snapshot = match result {
        Ok(reply) => {
            let mut data = view::snapshot(Ok(reply.snapshot));
            match reply.outcome {
                Outcome::Changed => {
                    data.detail =
                        "Состояние изменилось или время вышло. Обнови статус перед остановкой."
                            .into()
                }
                Outcome::Failed => data.detail =
                    "Службе не удалось остановить движок. Проверь состояние в основном приложении."
                        .into(),
                Outcome::Snapshot | Outcome::Stopped => (),
            }
            data
        }
        Err(error) => view::snapshot(Err(error)),
    };
    if !snapshot.received {
        snapshot.detail = if stop {
            "Остановка не подтверждена. Обнови статус. Команда не будет отправлена повторно."
        } else {
            "Нужна совместимая служба с включённым управлением из той же папки."
        }
        .into();
    }
    if ui.get_demo() {
        snapshot.report = format!("ДЕМО · Тестовые данные\n{}", snapshot.report).into();
        snapshot.detail = if snapshot.signal == Signal::Active {
            "Попробуй остановку на примере. Соединение и настоящая служба не изменятся."
        } else {
            "Демо завершено. Нажми «Повторить пример», чтобы начать заново."
        }
        .into();
    }
    finish(ui, snapshot);
}

fn demo_control(request: control::Request) -> ControlReply {
    use control::{Outcome, Request, Response};
    let mut snapshot: service::Welcome =
        serde_json::from_str(include_str!("../fixtures/status-v1.json"))
            .expect("validated demo fixture");
    let (outcome, ticket) = match request {
        Request::Inspect {} => (Outcome::Snapshot, Some([0; 16])),
        Request::Stop { .. } => {
            snapshot.status.state = service::State::Stopped;
            snapshot.status.capture_state = None;
            snapshot.status.active_strategy = None;
            snapshot.status.uptime_secs = 0;
            (Outcome::Stopped, None)
        }
    };
    Ok(Response {
        outcome,
        ticket,
        snapshot,
    })
}

// Demo stays offline. Every page and copied report must identify sample data.
fn install_demo(ui: &Dashboard) {
    let index = std::cell::Cell::new(0);
    let weak = ui.as_weak();
    ui.on_refresh(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut sample: service::Welcome =
            serde_json::from_str(include_str!("../fixtures/status-v1.json"))
                .expect("validated demo fixture");
        let state = index.get();
        index.set((state + 1) % 4);
        let result = match state {
            1 => Err(service::Failure::Denied),
            2 => {
                sample.status.state = service::State::Stopped;
                Ok(sample)
            }
            3 => {
                sample.status.state = service::State::Starting;
                Ok(sample)
            }
            _ => Ok(sample),
        };
        let mut snapshot = view::snapshot(result);
        snapshot.report = format!("ДЕМО · Тестовые данные\n{}", snapshot.report).into();
        finish(&ui, snapshot);
    });
}

fn finish(ui: &Dashboard, snapshot: Snapshot) {
    let time = chrono::Local::now().format("%H:%M:%S").to_string().into();
    record(ui, snapshot, time);
}

fn record(ui: &Dashboard, snapshot: Snapshot, time: slint::SharedString) {
    use slint::Model;
    let check = Check {
        time: time.clone(),
        title: snapshot.title.clone(),
        signal: snapshot.signal,
    };
    let recent = std::iter::once(check)
        .chain(ui.get_history().iter().take(4))
        .collect::<Vec<_>>();
    ui.set_history(std::rc::Rc::new(slint::VecModel::from(recent)).into());
    ui.set_data(snapshot);
    ui.set_checked_at(time);
    ui.set_busy(false);
    ui.set_stale(false);
    ui.invoke_snapshot_updated();
    ui.invoke_sync_mini();
}
