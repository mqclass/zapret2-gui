//! One regular native client per interactive Windows session.
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, WAIT_OBJECT_0},
    System::Threading::{
        CreateEventExW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE,
        SYNCHRONIZATION_SYNCHRONIZE,
    },
};

const NAME: &str = r"Local\Nezapretka.Native.Slint.Show";

/// Keep this alive through shutdown. Windows removes the named object when
/// the last handle closes, including on process exit.
pub struct Guard {
    signal: Arc<OwnedHandle>,
    stopping: Arc<AtomicBool>,
    listener: Option<std::thread::JoinHandle<()>>,
}

impl Guard {
    // A second launch can only request that the existing window be shown.
    // An auto-reset event retains the request even during the first launch.
    pub fn listen(&mut self, show: impl Fn() + Send + 'static) -> io::Result<()> {
        if self.listener.is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let signal = self.signal.clone();
        let stopping = self.stopping.clone();
        self.listener = Some(
            std::thread::Builder::new()
                .name("show-window".into())
                .spawn(move || {
                    // SAFETY: signal retains the event until this thread exits.
                    while unsafe { WaitForSingleObject(signal.as_raw_handle(), INFINITE) }
                        == WAIT_OBJECT_0
                    {
                        if stopping.load(Ordering::Acquire) {
                            break;
                        }
                        show();
                    }
                })?,
        );
        Ok(())
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(thread) = self.listener.take() {
            self.stopping.store(true, Ordering::Release);
            // SAFETY: the guard still owns its event during shutdown.
            if unsafe { SetEvent(self.signal.as_raw_handle()) } != 0 {
                let _ = thread.join();
            }
        }
    }
}

/// Returns `None` after notifying the previous instance in this session.
pub fn acquire() -> io::Result<Option<Guard>> {
    acquire_named(NAME)
}

// Keep grouped demo launches isolated from both the live window and other
// desktop tests. A plain --demo still opens an independent window.
pub fn acquire_demo(id: u128) -> io::Result<Option<Guard>> {
    acquire_named(&format!(r"Local\Nezapretka.Native.Slint.Demo.{id:032x}"))
}

fn acquire_named(name: &str) -> io::Result<Option<Guard>> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: The terminated name lives through the call. Default security
    // makes the handle non-inheritable. No global or elevated access.
    let raw = unsafe {
        CreateEventExW(
            std::ptr::null(),
            name.as_ptr(),
            0,
            SYNCHRONIZATION_SYNCHRONIZE | EVENT_MODIFY_STATE,
        )
    };
    // Win32 reports an existing event via last error even on success.
    let status = io::Error::last_os_error();
    if raw.is_null() {
        return Err(status);
    }
    // SAFETY: Both creation and opening return a new, owned, non-null handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    if status.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
        // SAFETY: handle is an event opened with EVENT_MODIFY_STATE.
        if unsafe { SetEvent(handle.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        return Ok(None);
    }
    Ok(Some(Guard {
        signal: Arc::new(handle),
        stopping: Arc::default(),
        listener: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_name(label: &str) -> String {
        format!(
            r"Local\Nezapretka.Native.Test.{}.{label}",
            std::process::id()
        )
    }

    #[test]
    fn rejects_duplicates_until_drop() -> io::Result<()> {
        let name = test_name("lifetime");
        let guard = acquire_named(&name)?.unwrap();
        assert!(acquire_named(&name)?.is_none());
        assert!(acquire_named(&test_name("independent"))?.is_some());
        drop(guard);
        assert!(acquire_named(&name)?.is_some());
        Ok(())
    }

    #[test]
    fn another_process_can_only_request_show() {
        const CHILD: &str = "NEZAPRETKA_TEST_INSTANCE_PARENT";
        if let Ok(pid) = std::env::var(CHILD) {
            let pid = pid.parse::<u32>().unwrap();
            let name = format!(r"Local\Nezapretka.Native.Test.{pid}.process");
            assert!(acquire_named(&name).unwrap().is_none());
            return;
        }
        let name = test_name("process");
        let mut guard = acquire_named(&name).unwrap().unwrap();
        let launch = || {
            assert!(std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "instance::tests::another_process_can_only_request_show",
                    "--quiet"
                ])
                .env(CHILD, std::process::id().to_string())
                .output()
                .unwrap()
                .status
                .success());
        };
        launch();
        let (send, receive) = std::sync::mpsc::channel();
        guard.listen(move || send.send(()).unwrap()).unwrap();
        receive
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        launch();
        receive
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        drop(guard);
        assert!(acquire_named(&name).unwrap().is_some());
    }

    #[test]
    fn simultaneous_starts_have_one_winner() {
        let name = test_name("race");
        let start = std::sync::Barrier::new(2);
        let attempt = || {
            start.wait();
            acquire_named(&name).unwrap()
        };
        std::thread::scope(|scope| {
            let other = scope.spawn(attempt);
            let first = attempt();
            let second = other.join().unwrap();
            assert_ne!(first.is_some(), second.is_some());
        });
    }

    #[test]
    fn invalid_name_is_an_error() {
        // Backslashes are reserved for the namespace prefix.
        assert!(acquire_named(&test_name(r"invalid\name")).is_err());
    }
}
