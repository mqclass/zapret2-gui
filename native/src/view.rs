use crate::{
    service::{Capture, Failure, State, Welcome},
    Signal, Snapshot,
};

#[cfg(windows)]
fn windows_version() -> Option<(u32, u32, u32)> {
    // RTL_OSVERSIONINFOW. Only the three numeric version fields leave this function.
    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        service_pack: [u16; 128],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
    }

    let mut info = OsVersionInfo {
        size: std::mem::size_of::<OsVersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform_id: 0,
        service_pack: [0; 128],
    };
    // SAFETY: info has the Windows C layout, advertises its size and is writable for the call.
    let status = unsafe { RtlGetVersion(&mut info) };
    (status == 0).then_some((info.major, info.minor, info.build))
}

#[cfg(not(windows))]
fn windows_version() -> Option<(u32, u32, u32)> {
    None
}

fn report_header(os: Option<(u32, u32, u32)>) -> String {
    // Windows 10 and 11 both report NT 10.0. Keep the build, without guessing a product name.
    let windows = match os {
        Some((major, minor, build)) if major != 0 && build != 0 => {
            format!("Windows NT {major}.{minor}.{build}")
        }
        _ => "Windows: версия неизвестна".into(),
    };
    format!(
        "Незапретка Labs {} ({}) · {windows}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    )
}

fn unavailable(failure: Failure, header: &str) -> Snapshot {
    let (title, detail) = match failure {
        Failure::Absent => (
            "Служба не найдена",
            "Движок может работать внутри основного приложения. Проверь его состояние там.",
        ),
        Failure::Denied => (
            "Нет доступа к службе",
            "Windows отклонила запрос. Проверь состояние в основном приложении.",
        ),
        Failure::Busy => (
            "Служба занята",
            "Попробуй обновить статус через несколько секунд.",
        ),
        Failure::Timeout => (
            "Служба не ответила",
            "За две секунды ответ не получен. Состояние движка неизвестно.",
        ),
        Failure::Protocol => (
            "Неизвестный ответ",
            "Не удалось прочитать ответ службы. Проверь совместимость версий.",
        ),
        Failure::Io => (
            "Связь прервалась",
            "Не удалось получить состояние движка. Попробуй обновить статус.",
        ),
    };
    Snapshot {
        title: title.into(),
        detail: detail.into(),
        received: false,
        signal: Signal::Warning,
        version: "—".into(),
        profile: "—".into(),
        uptime: "—".into(),
        capture: "—".into(),
        report: format!("{header}\nСтатус не получен: {title}\nСостояние движка неизвестно").into(),
    }
}

// Never copy untrusted text fields from the pipe into a public report.
fn version(raw: &str) -> String {
    let mut parts = raw.split('.');
    let mut next = || parts.next()?.parse::<u16>().ok();
    if let (Some(a), Some(b), Some(c), None) = (next(), next(), next(), parts.next()) {
        let canonical = format!("{a}.{b}.{c}");
        if canonical == raw {
            return canonical;
        }
    }
    "Не указана".into()
}

pub fn snapshot(result: Result<Welcome, Failure>) -> Snapshot {
    let header = report_header(windows_version());
    let reply = match result {
        Ok(reply) => reply,
        Err(err) => return unavailable(err, &header),
    };
    let status = reply.status;
    let exited = matches!(status.capture_state, Some(Capture::Exited));
    let running = matches!(status.state, State::Running) && !exited;
    let signal = match status.state {
        State::Running if exited => Signal::Warning,
        State::Running => Signal::Active,
        State::Error => Signal::Warning,
        _ => Signal::Neutral,
    };
    let (title, detail) = match status.state {
        State::Stopped => (
            "Движок остановлен",
            "Служба доступна. Для запуска открой основное приложение.",
        ),
        State::Starting => (
            "Движок запускается",
            "Через несколько секунд обнови статус, чтобы проверить результат.",
        ),
        State::Stopping => ("Движок выключается", "Дождись остановки и обнови статус."),
        State::Error => (
            "Ошибка движка",
            "Подробности есть в разделе «Диагностика и Логи» основного приложения.",
        ),
        State::Running if exited => (
            "Процесс завершён",
            "Служба ещё обновляет состояние. Повтори проверку через несколько секунд.",
        ),
        State::Running => (
            "Движок запущен",
            "Доступность сайтов, видео и звонков нужно проверить отдельно.",
        ),
    };
    let capture = match (matches!(status.state, State::Running), status.capture_state) {
        (false, _) => "—",
        (_, Some(Capture::Ready)) => "Подтверждён",
        (_, Some(Capture::Pending)) => "Ожидание",
        (_, Some(Capture::Exited)) => "Завершён",
        _ => "Нет данных",
    };
    let profile = if !running {
        "—"
    } else if status.active_custom_args {
        "Свой конфиг"
    } else {
        status
            .active_strategy
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .unwrap_or("Нет данных")
    };
    let t = status.uptime_secs;
    let uptime = if running {
        format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        "—".into()
    };
    let version = version(&reply.app_version);
    let report = format!(
        "{header}\nСтатус получен · Служба: {version}\nСостояние: {title}\nЗахват пакетов: {capture}"
    );
    Snapshot {
        title: title.into(),
        detail: detail.into(),
        received: true,
        signal,
        version: version.into(),
        profile: profile.into(),
        uptime: uptime.into(),
        capture: capture.into(),
        report: report.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Welcome {
        serde_json::from_str(include_str!("../fixtures/status-v1.json")).unwrap()
    }

    #[test]
    fn header_reports_client_arch_and_nt_build_or_explicit_uncertainty() {
        let client = format!(
            "Незапретка Labs {} ({})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::ARCH
        );
        assert_eq!(
            report_header(Some((10, 0, 26100))),
            format!("{client} · Windows NT 10.0.26100")
        );
        for missing in [None, Some((0, 0, 26100)), Some((10, 0, 0))] {
            assert_eq!(
                report_header(missing),
                format!("{client} · Windows: версия неизвестна")
            );
        }
    }

    #[test]
    fn read_result_is_independent_of_engine_health() {
        let header = report_header(windows_version());
        let mut reply = running();
        reply.status.state = State::Error;
        assert_eq!(
            snapshot(Ok(reply)).report,
            format!("{header}\nСтатус получен · Служба: 1.8.0\nСостояние: Ошибка движка\nЗахват пакетов: —")
        );
        assert_eq!(
            snapshot(Err(Failure::Timeout)).report,
            format!("{header}\nСтатус не получен: Служба не ответила\nСостояние движка неизвестно")
        );
    }

    #[test]
    fn private_pipe_fields_cannot_add_text_to_report() {
        let header = report_header(windows_version());
        let expected = format!(
            "{header}\nСтатус получен · Служба: Не указана\nСостояние: Движок запущен\nЗахват пакетов: Подтверждён"
        );
        for private in [
            "192.0.2.42",
            "2001:db8::1",
            "private.example",
            r"C:\Users\Ирина\config.txt",
            r"\\PRIVATE-PC\share\profile",
            "Профиль Ирины",
            "1.8.0\r\nAuthorization: Bearer secret-token",
            "1.8.0+token=private",
            "+123.45.67",
            "001.02.03",
            "1.8.65536",
        ] {
            let mut reply = running();
            reply.app_version = private.into();
            reply.status.active_strategy = Some(private.into());
            assert_eq!(snapshot(Ok(reply)).report, expected);
        }
    }
}
