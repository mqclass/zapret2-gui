use crate::{commands::{self, EngineSnapshot}, engine::{SupervisorState, SupervisorStatus}};
use parking_lot::Mutex;
use std::sync::Arc;
use tauri::{menu::MenuItem, AppHandle, Listener, Manager, Wry};
use tauri_plugin_dialog::DialogExt;

const BUSY: u8 = 0;
const START: u8 = 1;
const STOP: u8 = 2;
const REFRESH: u8 = 3;
const PENDING: u8 = 4;

pub fn operation(state: SupervisorState) -> Option<bool> {
    use SupervisorState::*;
    match state {
        Stopped | Error => Some(true),
        Running => Some(false),
        Starting | Stopping => None,
    }
}

fn readable(status: &SupervisorStatus) -> bool {
    use crate::engine::supervisor::CaptureState;
    status.state != SupervisorState::Running || (status.pid.is_some_and(|pid| pid > 0)
        && !matches!(status.capture_state, Some(CaptureState::Exited | CaptureState::Unknown)))
}

/// The click owns the process and manual revision that supplied its label.
/// A different running profile is not permission to stop the replacement.
pub fn verified_action(expected: &EngineSnapshot, revision: u32, status: &SupervisorStatus) -> Option<bool> {
    if !readable(status) || !expected.matches(revision, status) { return None; }
    operation(status.state)
}

fn display(status: Option<&SupervisorStatus>) -> (&'static str, u8) {
    use SupervisorState::*;
    match status.filter(|status| readable(status)).map(|status| status.state) {
        Some(Starting) => ("Запускаю обход…", BUSY),
        Some(Stopping) => ("Останавливаю обход…", BUSY),
        Some(Running) => ("Выключить обход", STOP),
        Some(Stopped | Error) => ("Включить обход", START),
        None => ("Обновить состояние обхода", REFRESH),
    }
}

enum Request {
    Toggle(EngineSnapshot),
    Refresh,
}

#[derive(Default)]
struct MenuState {
    action: u8,
    expected: Option<EngineSnapshot>,
}

impl MenuState {
    fn take_request(&mut self) -> Option<Request> {
        let request = match self.action {
            START | STOP => Request::Toggle(self.expected.take()?),
            REFRESH => Request::Refresh,
            _ => return None,
        };
        self.action = PENDING;
        Some(request)
    }

    fn begin_update(&mut self, from_click: bool) -> bool {
        // A click that arrived during the read owns the next menu update.
        if !from_click && self.action == PENDING { return false; }
        self.action = BUSY;
        self.expected = None;
        true
    }

    fn publish(&mut self, action: u8, expected: Option<EngineSnapshot>) {
        self.expected = expected;
        self.action = action;
    }
}

/// Coalesce state events. One worker owns all native menu writes. Never hold
/// the short model lock across IPC or native calls that may use the UI thread.
#[derive(Clone)]
pub struct Control {
    state: Arc<Mutex<MenuState>>,
    refresh: tokio::sync::mpsc::Sender<()>,
    click: tokio::sync::mpsc::Sender<Request>,
}

impl Control {
    pub fn install(app: AppHandle, item: MenuItem<Wry>) -> Self {
        let (refresh, mut events) = tokio::sync::mpsc::channel(1);
        let (click, mut clicks) = tokio::sync::mpsc::channel(1);
        let state = Arc::new(Mutex::new(MenuState::default()));
        let control = Self { state: state.clone(), refresh: refresh.clone(), click };
        app.listen("state-changed", move |_| { let _ = refresh.try_send(()); });
        tauri::async_runtime::spawn(async move {
            loop {
                let clicked = tokio::select! {
                    biased;
                    event = clicks.recv() => match event { Some(value) => Some(value), None => break },
                    event = events.recv() => if event.is_none() { break } else { None },
                };
                if let Some(Request::Toggle(expected)) = &clicked {
                    let _ = item.set_enabled(false);
                    let _ = item.set_text(if operation(expected.state) == Some(true) { "Запускаю обход…" } else { "Останавливаю обход…" });
                    if let Err(error) = commands::set_running_from_tray(&app, expected).await {
                        let message = match error.as_str() {
                            "ENGINE_DLL_INIT_FAILED" => "Windows не удалось инициализировать библиотеку движка (0xC0000142). Перезапусти программу.",
                            value if value.starts_with("SVC_UNREACHABLE") => "Нет связи со службой zapret2. Проверь состояние в главном окне.",
                            value => value,
                        };
                        app.dialog().message(message).title("Не удалось изменить состояние обхода").show(|_| {});
                    }
                }
                let response = commands::get_supervisor_status(app.state(), app.clone(), Some(true))
                    .await.ok().filter(|response| response.supervisor_fresh);
                let (label, next) = display(response.as_ref().map(|response| &response.supervisor));
                if !state.lock().begin_update(clicked.is_some()) { continue; }
                if item.set_text(label).is_err() { break; }
                let expected = response.filter(|_| next == START || next == STOP).map(|response| {
                    let status = response.supervisor;
                    EngineSnapshot {
                        engine_revision: response.engine_revision, state: status.state, pid: status.pid,
                        active_strategy: status.active_strategy, active_custom_args: status.active_custom_args,
                    }
                });
                state.lock().publish(next, expected);
                if item.set_enabled(next != BUSY).is_err() { break; }
            }
        });
        control.refresh();
        control
    }

    pub fn refresh(&self) { let _ = self.refresh.try_send(()); }

    pub fn click(&self) {
        let request = self.state.lock().take_request();
        if let Some(request) = request { let _ = self.click.try_send(request); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::supervisor::CaptureState;

    fn running() -> SupervisorStatus {
        serde_json::from_str(r#"{
            "state":"running", "active_strategy":"preset", "pid":52,
            "uptime_secs":1, "total_logs_buffered":0
        }"#).unwrap()
    }

    fn snapshot(status: &SupervisorStatus) -> EngineSnapshot {
        EngineSnapshot { engine_revision: 7, state: status.state, pid: status.pid,
            active_strategy: status.active_strategy.clone(), active_custom_args: status.active_custom_args }
    }

    #[test]
    fn tray_actions_match_the_confirmed_state() {
        use SupervisorState::*;
        let mut status = running();
        for (value, expected, action) in [(Stopped, Some(true), START), (Running, Some(false), STOP),
            (Starting, None, BUSY), (Stopping, None, BUSY), (Error, Some(true), START)] {
            status.state = value;
            assert_eq!(operation(value), expected);
            assert_eq!(display(Some(&status)).1, action);
        }
        assert_eq!(display(None).1, REFRESH);
    }

    #[test]
    fn a_delayed_tray_click_cannot_stop_a_replacement_or_override_a_manual_action() {
        let status = running();
        let expected = snapshot(&status);
        assert_eq!(verified_action(&expected, 7, &status), Some(false));
        assert_eq!(verified_action(&expected, 8, &status), None);
        for changed in [
            SupervisorStatus { pid: Some(53), ..status.clone() },
            SupervisorStatus { active_strategy: Some("other".into()), ..status.clone() },
            SupervisorStatus { active_custom_args: true, ..status.clone() },
            SupervisorStatus { state: SupervisorState::Stopped, ..status.clone() },
        ] { assert_eq!(verified_action(&expected, 7, &changed), None); }
        let stopped = SupervisorStatus { state: SupervisorState::Stopped, pid: None, active_strategy: None, ..status };
        let expected = snapshot(&stopped);
        assert_eq!(verified_action(&expected, 7, &stopped), Some(true));
        assert_eq!(verified_action(&expected, 8, &stopped), None);
        assert_eq!(verified_action(&expected, 7, &running()), None);
    }

    #[test]
    fn an_exited_or_unreadable_process_only_offers_refresh() {
        let status = running();
        let expected = snapshot(&status);
        for capture_state in [None, Some(CaptureState::Pending), Some(CaptureState::Ready)] {
            let current = SupervisorStatus { capture_state, ..status.clone() };
            assert_eq!(display(Some(&current)).1, STOP);
            assert_eq!(verified_action(&expected, 7, &current), Some(false));
        }
        for current in [
            SupervisorStatus { capture_state: Some(CaptureState::Exited), ..status.clone() },
            SupervisorStatus { capture_state: Some(CaptureState::Unknown), ..status.clone() },
            SupervisorStatus { pid: None, ..status.clone() },
            SupervisorStatus { pid: Some(0), ..status },
        ] {
            assert_eq!(display(Some(&current)).1, REFRESH);
            assert_eq!(verified_action(&snapshot(&current), 7, &current), None);
        }
    }

    #[test]
    fn a_click_during_a_status_read_keeps_its_own_snapshot_and_is_single_flight() {
        let mut state = MenuState::default();
        assert!(state.take_request().is_none());
        state.publish(STOP, Some(snapshot(&running())));
        let Some(Request::Toggle(expected)) = state.take_request() else { panic!("missing stop") };
        assert!(!state.begin_update(false));
        assert_eq!(expected.pid, Some(52));
        assert!(state.take_request().is_none());
        assert!(state.begin_update(true));
        assert!(state.take_request().is_none());
        state.publish(REFRESH, None);
        assert!(matches!(state.take_request(), Some(Request::Refresh)));
        assert!(state.take_request().is_none());
        assert!(state.begin_update(true));
        state.publish(STOP, Some(snapshot(&running())));
        assert!(state.begin_update(false));
        assert!(state.take_request().is_none());
    }
}
