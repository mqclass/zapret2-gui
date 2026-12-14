//! Windows cannot directly start the requireAdministrator GUI from a standard
//! user's logon task. Request approval on the interactive desktop instead.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    // No caller-supplied paths or arguments. Only launch the packaged GUI
    // beside this helper. Cancelling UAC ends this attempt without retrying.
    let exe = std::env::current_exe()?.with_file_name("zapret2.exe");
    let dir = HSTRING::from(exe.parent().unwrap().as_os_str());
    let path = HSTRING::from(exe.as_os_str());
    let mut request = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(path.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        lpParameters: w!("--autostart --minimized"),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = ShellExecuteExW(&mut request);
        CoUninitialize();
        result
    }
}

#[cfg(not(windows))]
fn main() {}
