//! WebView2 runtime pre-flight check.
//!
//! The UI is rendered by the system WebView2 (Edge/Chromium) engine. If it is
//! missing or ancient, Tauri cannot create the window and the user gets a raw
//! framework error. This module runs before the Tauri builder and shows a
//! plain-language message instead:
//!
//! - WebView2 missing entirely -> error dialog, offers to open the Microsoft
//!   download page, then exits (there is no UI to fall back to).
//! - WebView2 present but older than MIN_WEBVIEW2_VERSION -> warning dialog
//!   with a choice to continue anyway or quit and update.
//!
//! Ask the WebView2 loader used by Tauri. An EdgeUpdate registry entry may
//! outlive the runtime or refer to a different Windows account.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONWARNING, MB_OKCANCEL, MB_YESNO, IDOK, IDYES,
    MESSAGEBOX_STYLE, SW_SHOWNORMAL,
};

/// Recommended floor: 120.x. Not a documented hard requirement of wry/Tauri v2
/// (the runtime itself works from ~92), just a sane recency line: anything older
/// is years behind evergreen and deserves a nudge. The warning is soft — the
/// user may always continue.
const MIN_WEBVIEW2_VERSION: (u32, u32, u32, u32) = (120, 0, 0, 0);
const DOWNLOAD_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";
/// Process exit code when WebView2 is missing entirely.
const EXIT_NO_WEBVIEW2: i32 = 3;
/// Process exit code when the user declines to continue with an outdated WebView2.
const EXIT_WEBVIEW2_DECLINED: i32 = 4;

fn available_version(version: Option<&str>) -> Option<&str> {
    // The loader can append a channel name, for example "128.0.0.1 beta".
    let version = version?.split_whitespace().next()?;
    (version != "0.0.0.0").then_some(version)
}

pub fn installed_webview2_version() -> Option<String> {
    let version = tauri::webview_version().ok();
    available_version(version.as_deref()).map(str::to_owned)
}

fn parse_version(s: &str) -> Option<(u32, u32, u32, u32)> {
    let mut parts = s.split('.');
    let get = |p: Option<&str>| p?.trim().parse::<u32>().ok();
    Some((
        get(parts.next())?,
        get(parts.next())?,
        get(parts.next())?,
        get(parts.next())?,
    ))
}

fn msg_box(title: &HSTRING, text: &HSTRING, style: MESSAGEBOX_STYLE) -> i32 {
    unsafe {
        MessageBoxW(
            HWND(std::ptr::null_mut()),
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
        )
        .0
    }
}

fn open_download_page() {
    unsafe {
        let url = HSTRING::from(DOWNLOAD_URL);
        let _ = ShellExecuteW(
            HWND(std::ptr::null_mut()),
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Pre-flight WebView2 check. Returns only when the app may continue;
/// otherwise shows a user-facing dialog and terminates the process.
pub fn ensure_webview2() {
    match installed_webview2_version() {
        None => {
            let title = HSTRING::from("zapret2-gui — нужен WebView2");
            let text = HSTRING::from(
                "Для работы интерфейса нужен Microsoft Edge WebView2 Runtime, \
                 но он недоступен программе в текущей учётной записи Windows.\n\n\
                 Если вы хотите использовать интерфейс, установите или восстановите \
                 WebView2 Runtime (Evergreen x64) и запустите программу снова.\n\n\
                 ОК откроет страницу Microsoft. Отмена закроет программу без загрузки.",
            );
            if msg_box(&title, &text, MB_OKCANCEL | MB_ICONERROR) == IDOK.0 {
                open_download_page();
            }
            std::process::exit(EXIT_NO_WEBVIEW2);
        }
        Some(ver) => {
            let too_old = parse_version(&ver)
                .map(|v| v < MIN_WEBVIEW2_VERSION)
                .unwrap_or(true);
            if too_old {
                let title = HSTRING::from("zapret2-gui — устаревший WebView2");
                let text = HSTRING::from(format!(
                    "Найден WebView2 версии {}, но для стабильной работы интерфейса \
                     рекомендуется {}.0 или новее.\n\n\
                     Продолжить всё равно?",
                    ver, MIN_WEBVIEW2_VERSION.0
                ));
                if msg_box(&title, &text, MB_YESNO | MB_ICONWARNING) != IDYES.0 {
                    std::process::exit(EXIT_WEBVIEW2_DECLINED);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_loader_never_returns_a_usable_version() {
        for value in [None, Some(""), Some(" \t"), Some(" 0.0.0.0 ")] {
            assert_eq!(available_version(value), None);
        }
    }

    #[test]
    fn loader_channel_suffix_does_not_trigger_an_outdated_warning() {
        let version = available_version(Some(" 128.0.0.1 beta ")).unwrap();
        assert_eq!(parse_version(version), Some((128, 0, 0, 1)));
    }

    #[test]
    #[ignore = "requires a Windows desktop with an installed WebView2 runtime"]
    fn local_webview_loader_reports_version() {
        let version = installed_webview2_version().expect("WebView2 unavailable");
        assert!(parse_version(&version).is_some());
        println!("WebView2 available: {version}");
    }

    #[test]
    fn version_parses() {
        assert_eq!(parse_version("128.0.2739.42"), Some((128, 0, 2739, 42)));
        assert_eq!(parse_version(" 120.0.0.0 "), Some((120, 0, 0, 0)));
        assert!(parse_version("abc").is_none());
        assert!(parse_version("120.0").is_none());
    }

    #[test]
    fn version_compares() {
        assert!((128, 0, 2739, 42) >= MIN_WEBVIEW2_VERSION);
        assert!((119, 9, 9, 9) < MIN_WEBVIEW2_VERSION);
    }
}
