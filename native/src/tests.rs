use super::*;
use service::{Failure, Welcome};
use slint::platform::{
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    Platform, WindowAdapter, WindowEvent,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

fn running() -> Welcome {
    serde_json::from_str(include_str!("../fixtures/status-v1.json")).unwrap()
}

#[test]
fn service_reply_does_not_imply_active_engine() {
    for (state, expected) in [
        (service::State::Running, Signal::Active),
        (service::State::Starting, Signal::Neutral),
        (service::State::Stopping, Signal::Neutral),
        (service::State::Stopped, Signal::Neutral),
        (service::State::Error, Signal::Warning),
    ] {
        let mut message = running();
        message.status.state = state;
        let data = view::snapshot(Ok(message));
        assert!(data.received);
        assert_eq!(data.signal, expected);
    }
    assert_eq!(view::snapshot(Err(Failure::Denied)).signal, Signal::Warning);
}

#[test]
fn running_and_capture_are_separate() {
    let mut message = running();
    message.status.capture_state = None;
    message.status.active_custom_args = true;
    let data = view::snapshot(Ok(message));
    assert_eq!(data.title, "Движок запущен");
    assert_eq!(data.capture, "Нет данных");
    assert_eq!(data.uptime, "02:03:09");
    assert_eq!(data.profile, "Свой конфиг");
}

#[test]
fn exit_signal_overrides_stale_running_state() {
    let mut message = running();
    message.status.capture_state = Some(service::Capture::Exited);
    let data = view::snapshot(Ok(message));
    assert_eq!(data.title, "Процесс завершён");
    assert_eq!(data.signal, Signal::Warning);
    assert_eq!(data.profile, "—");
    assert_eq!(data.uptime, "—");
}

#[test]
fn report_contains_only_expected_fields() {
    let mut message = running();
    message.app_version = "1.7.0\n10.2.3.4".into();
    message.status.active_strategy = Some("private.example".into());
    let data = view::snapshot(Ok(message));
    let (header, result) = data.report.split_once('\n').unwrap();
    let prefix = format!(
        "Незапретка Labs {} ({}) · Windows NT ",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    );
    let version = header.strip_prefix(&prefix).expect("Windows NT build");
    assert_eq!(version.split('.').count(), 3);
    assert!(version.split('.').all(|part| part.parse::<u32>().is_ok()));
    assert_eq!(result, "Статус получен · Служба: Не указана\nСостояние: Движок запущен\nЗахват пакетов: Подтверждён");
}

#[test]
fn stale_details_are_hidden() {
    for state in [
        service::State::Stopped,
        service::State::Stopping,
        service::State::Starting,
        service::State::Error,
    ] {
        let mut message = running();
        message.status.state = state;
        let data = view::snapshot(Ok(message));
        assert!(data.received);
        for field in [data.profile, data.uptime, data.capture] {
            assert_eq!(field, "—");
        }
    }
}

#[test]
fn unavailable_is_never_reported_as_stopped() {
    for failure in [
        Failure::Absent,
        Failure::Denied,
        Failure::Busy,
        Failure::Timeout,
        Failure::Protocol,
        Failure::Io,
    ] {
        let data = view::snapshot(Err(failure));
        assert!(!data.received);
        assert!(data.report.contains("неизвестно"));
        assert_eq!(data.profile, "—");
    }
}

struct Headless(Rc<RefCell<String>>, Rc<Cell<u64>>);
impl Platform for Headless {
    fn duration_since_start(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.1.get())
    }

    fn set_clipboard_text(&self, text: &str, _: slint::platform::Clipboard) {
        *self.0.borrow_mut() = text.to_owned();
    }

    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn screenshot(name: &str, image: &slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
    if let Some(dir) = std::env::var_os("NATIVE_SCREENSHOTS") {
        let path = std::path::PathBuf::from(dir).join(format!("native-{name}.png"));
        let mut encoder = png::Encoder::new(
            std::fs::File::create(path).unwrap(),
            image.width(),
            image.height(),
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(image.as_bytes())
            .unwrap();
    }
}

fn tap(window: &slint::Window, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    let button = slint::platform::PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn appearance_survives_restart() {
    // Isolate LOCALAPPDATA in child processes; never change environment
    // variables underneath concurrent tests or open the real service.
    const PHASE: &str = "NEZAPRETKA_APPEARANCE_TEST";
    if let Ok(phase) = std::env::var(PHASE) {
        let root = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        assert!(root.starts_with(std::env::temp_dir()));
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("labs-appearance-"));
        slint::platform::set_platform(Box::new(Headless(Default::default(), Default::default())))
            .unwrap();
        let ui = Dashboard::new().unwrap();
        let writer = install_appearance(&ui).unwrap();
        match phase.as_str() {
            "write" => {
                assert_eq!((ui.get_theme(), ui.get_collapsed()), (0, false));
                for theme in [1, 0, 2] {
                    ui.set_theme(theme);
                    ui.set_collapsed(theme == 2);
                    ui.invoke_save_appearance();
                }
            }
            "read" => assert_eq!((ui.get_theme(), ui.get_collapsed()), (2, true)),
            _ => panic!("unknown test phase"),
        }
        ui.on_save_appearance(|| {});
        writer.join().unwrap();
        return;
    }
    let root = std::env::temp_dir().join(format!("labs-appearance-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    for phase in ["write", "read"] {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::appearance_survives_restart"])
            .env("LOCALAPPDATA", &root)
            .env(PHASE, phase)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn render_native_pages() {
    let clipboard = Rc::new(RefCell::new(String::new()));
    let clock = Rc::new(Cell::new(0));
    slint::platform::set_platform(Box::new(Headless(clipboard.clone(), clock.clone()))).unwrap();
    let ui = Dashboard::new().unwrap();
    let slot = windows::attach(&ui);
    let requests = Rc::new(Cell::new(0));
    let count = requests.clone();
    ui.on_refresh(move || count.set(count.get() + 1));
    for i in 0..7 {
        let mut message = running();
        let sample = match i {
            2 => Err(Failure::Timeout),
            3 | 4 => {
                message.status.state = service::State::Stopped;
                Ok(message)
            }
            5 => {
                message.status.state = service::State::Starting;
                Ok(message)
            }
            _ => Ok(message),
        };
        record(&ui, view::snapshot(sample), format!("12:34:5{i}").into());
    }
    use slint::Model;
    assert_eq!(ui.get_history().row_count(), 5);
    assert_eq!(ui.get_history().row_data(0).unwrap().time, "12:34:56");
    assert_eq!(ui.get_history().row_data(4).unwrap().time, "12:34:52");
    assert_eq!(
        ui.get_history().row_data(4).unwrap().signal,
        Signal::Warning
    );
    ui.show().unwrap();
    let click = |x, y| tap(ui.window(), x, y);
    for (page, scale, width, height, data) in [
        (0, 1., 990, 620, view::snapshot(Ok(running()))),
        (0, 1.25, 700, 440, view::snapshot(Err(Failure::Denied))),
        (1, 1., 700, 490, view::snapshot(Ok(running()))),
        (2, 1.5, 700, 490, view::snapshot(Ok(running()))),
        (3, 1., 700, 490, view::snapshot(Ok(running()))),
        (4, 2., 700, 490, view::snapshot(Err(Failure::Denied))),
        (0, 1.5, 850, 540, view::snapshot(Ok(running()))),
    ] {
        ui.set_data(data);
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window()
            .set_size(slint::LogicalSize::new(width as f32, height as f32));
        ui.window().take_snapshot().unwrap();
        match page {
            1 => click(33., 138.),
            2 => click(33., 184.),
            3 => click(33., 413.),
            4 => click(33., 459.),
            0 if width == 850 => click(75., 112.),
            _ => {}
        }
        assert_eq!(ui.get_page(), page);
        slint::platform::update_timers_and_animations();
        let image = ui.window().take_snapshot().unwrap();
        assert_eq!(image.width(), (width as f32 * scale) as u32);
        assert!(
            image
                .as_slice()
                .iter()
                .filter(|p| p.r > 200 && p.g > 200)
                .count()
                > 300
        );
        if width == 990 {
            click(90., 587.);
            assert!(ui.get_collapsed());
            click(34., 587.);
            assert!(!ui.get_collapsed());
        }
        if page == 2 {
            click(180., 370.);
            assert_eq!(clipboard.borrow().as_str(), ui.get_data().report.as_str());
            ui.set_data(view::snapshot(Err(Failure::Denied)));
            click(180., 370.);
            assert_eq!(clipboard.borrow().as_str(), ui.get_data().report.as_str());
        }
        if page == 3 {
            click(380., 160.);
            assert_eq!(ui.get_theme(), 1);
            click(590., 160.);
            assert_eq!(ui.get_theme(), 2);
            click(570., 445.);
            assert_eq!(requests.get(), 1);
            ui.set_busy(true);
            click(570., 445.);
            assert_eq!(requests.get(), 1);
            ui.set_busy(false);
        }
        screenshot(&format!("{page}-{scale}"), &image);
    }
    assert!(slot.get().is_none());
    ui.set_page(1);
    ui.set_busy(true);
    click(804., 42.);
    let mini = slot.get().expect("header opens compact view");
    assert!(!ui.window().is_visible() && mini.window().is_visible());
    assert_eq!(mini.get_theme(), 2);
    assert!(mini.get_busy());
    assert!(!mini.get_pinned());
    mini.window().set_size(slint::LogicalSize::new(396., 208.));
    mini.window().take_snapshot().unwrap();
    tap(mini.window(), 322., 178.);
    assert_eq!(requests.get(), 1);
    record(&ui, view::snapshot(Ok(running())), "12:35:00".into());
    assert!(!mini.get_busy());
    assert_eq!(mini.get_checked_at(), "12:35:00");
    assert_eq!(mini.get_data().profile, "flowseal-alt");
    tap(mini.window(), 278., 178.);
    // The software-only test adapter has no HWND. A click must never show
    // success without Windows confirmation. The desktop test covers success.
    assert!(mini.get_pin_error());
    assert!(!mini.get_pinned());
    tap(mini.window(), 322., 178.);
    assert_eq!(requests.get(), 2);
    clock.set(25);
    slint::platform::update_timers_and_animations();
    assert!(!ui.get_stale());
    record(&ui, view::snapshot(Ok(running())), "12:35:25".into());
    clock.set(31);
    slint::platform::update_timers_and_animations();
    assert!(!mini.get_stale());
    clock.set(56);
    slint::platform::update_timers_and_animations();
    assert!(ui.get_stale() && mini.get_stale());
    assert_eq!(requests.get(), 2, "expiry must not poll the service");
    record(&ui, view::snapshot(Err(Failure::Denied)), "12:35:56".into());
    assert!(!mini.get_stale());
    assert_eq!(mini.get_data().profile, "—");
    tap(mini.window(), 366., 178.);
    assert!(ui.window().is_visible() && !mini.window().is_visible());
    assert!(!mini.get_pinned());
    assert_eq!(ui.get_page(), 1);
    assert_eq!(ui.get_history().row_data(0).unwrap().time, "12:35:56");
    ui.set_demo(true);
    install_demo(&ui);
    ui.invoke_open_mini();
    assert!(mini.get_demo());
    for title in [
        "Движок запущен",
        "Нет доступа к службе",
        "Движок остановлен",
        "Движок запускается",
        "Движок запущен",
    ] {
        mini.invoke_refresh();
        assert_eq!(mini.get_data().title, title);
        assert!(ui.get_data().report.starts_with("ДЕМО"));
    }
    mini.set_checked_at("12:34:56".into());
    for scale_factor in [1., 1.25, 1.5, 2.] {
        mini.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        mini.window().set_size(slint::LogicalSize::new(396., 208.));
        let image = mini.window().take_snapshot().unwrap();
        assert_eq!(image.width(), (396. * scale_factor) as u32);
        screenshot(&format!("mini-{scale_factor}"), &image);
    }
    // The compact buttons use Control. Count keyboard activations without
    // depending on which one has initial focus on a specific platform.
    use slint::platform::Key;
    let activations = Rc::new(Cell::new(0));
    let activate = || {
        let count = activations.clone();
        move || count.set(count.get() + 1)
    };
    mini.on_hide_to_tray(activate());
    mini.on_toggle_pin(activate());
    mini.on_refresh(activate());
    let key = |k: Key| {
        mini.window()
            .dispatch_event(WindowEvent::KeyPressed { text: k.into() });
        mini.window()
            .dispatch_event(WindowEvent::KeyReleased { text: k.into() });
    };
    mini.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    key(Key::Tab);
    key(Key::Return);
    assert_eq!(activations.get(), 1);
    mini.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    mini.window().dispatch_event(WindowEvent::KeyPressRepeated {
        text: Key::Space.into(),
    });
    mini.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    assert_eq!(activations.get(), 2);
    mini.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    key(Key::Return);
    mini.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    assert_eq!(activations.get(), 2);
    mini.invoke_expand();
    ui.hide().unwrap();
}

#[test]
fn stop_requires_a_separate_confirmation_and_fresh_data() {
    let clock = Rc::new(Cell::new(0));
    slint::platform::set_platform(Box::new(Headless(Default::default(), clock.clone()))).unwrap();
    let ui = Dashboard::new().unwrap();
    let _slot = windows::attach(&ui);
    let attempts = Rc::new(Cell::new(0));
    let calls = attempts.clone();
    ui.on_stop_engine(move || calls.set(calls.get() + 1));
    ui.set_control_mode(true);
    ui.show().unwrap();
    for (w, h) in [(990, 620), (700, 440)] {
        ui.window()
            .set_size(slint::LogicalSize::new(w as f32, h as f32));
        ui.set_can_stop(true);
        record(&ui, view::snapshot(Ok(running())), "12:35:00".into());
        let click = |offset: i32| {
            ui.window().take_snapshot().unwrap();
            tap(
                ui.window(),
                (w - offset) as f32,
                (h - if w == 990 { 60 } else { 43 }) as f32,
            );
        };
        let n = attempts.get();
        click(315);
        assert!(ui.get_confirm_stop());
        let image = ui.window().take_snapshot().unwrap();
        screenshot(&format!("confirm-{w}"), &image);
        click(315);
        assert_eq!(attempts.get(), n, "double click must not confirm");
        assert!(!ui.get_confirm_stop());
        click(315);
        ui.set_page(1);
        slint::platform::update_timers_and_animations();
        assert!(!ui.get_confirm_stop());
        ui.set_page(0);
        slint::platform::update_timers_and_animations();
        click(315);
        clock.set(clock.get() + 31);
        slint::platform::update_timers_and_animations();
        assert!(ui.get_stale() && !ui.get_confirm_stop() && !ui.get_can_stop());
        click(110);
        assert_eq!(attempts.get(), n);
        ui.set_can_stop(true);
        record(&ui, view::snapshot(Ok(running())), "12:36:00".into());
        click(315);
        click(110);
        assert_eq!(attempts.get(), n + 1);
        ui.set_confirm_stop(false);
    }
    finish_control(&ui, true, Err(Failure::Timeout));
    assert!(!ui.get_data().received);
    assert!(ui.get_data().detail.contains("не подтверждена"));
    ui.hide().unwrap();
}

#[test]
fn tray_requires_confirmation_and_restores_the_last_window() {
    use slint::Model;
    let clock = Rc::new(Cell::new(0));
    slint::platform::set_platform(Box::new(Headless(Default::default(), clock.clone()))).unwrap();
    let ui = Dashboard::new().unwrap();
    let slot = windows::attach(&ui);
    assert!(ui.get_labs_icon().to_rgba8().is_some());
    ui.show().unwrap();
    ui.set_page(1);
    ui.window().set_size(slint::LogicalSize::new(990., 620.));
    ui.window().take_snapshot().unwrap();
    ui.on_refresh(|| panic!("restoring a window must not query the service"));
    let available = Rc::new(Cell::new(false));
    let ready = available.clone();
    let installs = Rc::new(Cell::new(0));
    let calls = installs.clone();
    ui.on_install_tray(move || {
        calls.set(calls.get() + 1);
        ready.get()
    });
    let removed = Rc::new(Cell::new(0));
    let calls = removed.clone();
    ui.on_remove_tray(move || calls.set(calls.get() + 1));
    tap(ui.window(), 901., 42.);
    assert!(ui.get_tray_error() && ui.window().is_visible());
    clock.set(5);
    slint::platform::update_timers_and_animations();
    assert!(!ui.get_tray_error());
    available.set(true);
    ui.invoke_hide_to_tray();
    ui.invoke_hide_to_tray();
    assert_eq!(installs.get(), 2);
    assert!(!ui.window().is_visible());
    ui.invoke_reveal();
    ui.invoke_reveal();
    assert!(ui.window().is_visible());
    assert_eq!(ui.get_page(), 1);
    assert_eq!(removed.get(), 1);
    ui.invoke_open_mini();
    let mini = slot.get().unwrap();
    mini.window().set_size(slint::LogicalSize::new(396., 208.));
    mini.window().take_snapshot().unwrap();
    available.set(false);
    tap(mini.window(), 234., 178.);
    assert!(mini.get_tray_error() && mini.window().is_visible());
    available.set(true);
    ui.set_busy(true);
    mini.invoke_hide_to_tray();
    assert!(!mini.window().is_visible() && !ui.window().is_visible());
    record(&ui, view::snapshot(Ok(running())), "13:00:00".into());
    clock.set(36);
    slint::platform::update_timers_and_animations();
    ui.invoke_reveal();
    assert!(mini.window().is_visible() && !ui.window().is_visible());
    assert!(!mini.get_busy() && !mini.get_tray_error() && mini.get_stale());
    assert_eq!(mini.get_checked_at(), "13:00:00");
    assert_eq!(mini.get_data().profile, "flowseal-alt");
    assert_eq!(ui.get_history().row_count(), 1);
    assert_eq!(removed.get(), 2);
    mini.hide().unwrap();
}

#[test]
#[ignore = "briefly registers an offline demo icon in the current Windows notification area"]
fn explorer_accepts_demo_icon() {
    use slint::platform::EventLoopProxy;
    use std::sync::mpsc;
    use windows_sys::Win32::{
        Foundation::HWND,
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{EnumThreadWindows, GetClassNameW, SendMessageW, WM_LBUTTONUP},
    };

    // A real shell icon and menu with an in-memory Slint window. Never move
    // the cursor or bring any HWND to the front on the interactive desktop.
    #[derive(Clone)]
    struct Queue(mpsc::Sender<Box<dyn FnOnce() + Send>>);
    impl Platform for Queue {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            Some(Box::new(self.clone()))
        }
    }
    impl EventLoopProxy for Queue {
        fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
            Ok(())
        }
        fn invoke_from_event_loop(
            &self,
            event: Box<dyn FnOnce() + Send>,
        ) -> Result<(), slint::EventLoopError> {
            self.0
                .send(event)
                .map_err(|_| slint::EventLoopError::EventLoopTerminated)
        }
    }
    unsafe extern "system" fn find_icon(hwnd: HWND, output: isize) -> i32 {
        let mut class = [0u16; 64];
        let count = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
        if class[..count as usize]
            .iter()
            .copied()
            .eq("tray_icon_app".encode_utf16())
        {
            // SAFETY: output belongs to the synchronous EnumThreadWindows caller.
            unsafe {
                *(output as *mut HWND) = hwnd;
            }
            return 0;
        }
        1
    }

    let (send, receive) = mpsc::channel();
    slint::platform::set_platform(Box::new(Queue(send))).unwrap();
    let ui = Dashboard::new().unwrap();
    ui.set_demo(true);
    let _slot = windows::attach(&ui);
    tray::attach(&ui);
    ui.show().unwrap();
    ui.invoke_hide_to_tray();
    assert!(!ui.window().is_visible());
    let mut hwnd: HWND = std::ptr::null_mut();
    // Test only: tray-icon 0.25.1 receives Shell callbacks as message 6002.
    // Limit the simulated left release to our own thread's tray window.
    unsafe {
        EnumThreadWindows(
            GetCurrentThreadId(),
            Some(find_icon),
            (&mut hwnd as *mut HWND) as isize,
        );
    }
    assert!(!hwnd.is_null());
    unsafe {
        SendMessageW(hwnd, 6002, 0, WM_LBUTTONUP as isize);
    }
    let event = receive
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("tray callback");
    event();
    assert!(ui.window().is_visible());
    ui.hide().unwrap();
}
