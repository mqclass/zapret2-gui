//! Per-account Windows logon task. Read and write the same Task Scheduler
//! definition without spawning a shell or passing XML through a temp file.

use super::webview_data_dir::{
    account_is_process_user, current_account_sid, session_is_process_user,
};
use std::path::{Path, PathBuf};
use windows::core::{Interface, BSTR, HRESULT, VARIANT};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, RPC_E_CHANGED_MODE, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, ITaskDefinition, ITaskFolder, ITaskService, TaskScheduler,
    TASK_ACTION_EXEC, TASK_CREATE, TASK_INSTANCES_IGNORE_NEW, TASK_LOGON_INTERACTIVE_TOKEN,
    TASK_RUNLEVEL_HIGHEST, TASK_TRIGGER_LOGON, TASK_UPDATE,
};

const TASK_NAME: &str = "Zapret2GUI";

/// Determines the canonical production executable path for autostart.
///
/// SECURITY (M-3): this is exactly `current_exe()` — no search upward through
/// parent directories. The old "look up to 4 parents for zapret2.exe" logic
/// could have registered a planted executable in a writable parent dir as a
/// HighestAvailable logon task, i.e. persistent admin-level code execution.
fn resolve_autostart_exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum TaskState {
    Missing,
    OtherAccount,
    Inactive,
    Enabled,
}

// Release COM on the same thread, after dropping all scheduler interfaces.
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

// Read the scheduler directly. schtasks /query also succeeds for disabled
// tasks and ones owned by another account, and its output is localized.
fn with_scheduler<T>(
    f: impl FnOnce(&ITaskService) -> windows::core::Result<T>,
) -> windows::core::Result<T> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _apartment = if hr == RPC_E_CHANGED_MODE {
            None // The caller already initialized this thread in another mode.
        } else {
            hr.ok()?;
            Some(Apartment)
        };
        let scheduler: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        scheduler.Connect(&empty, &empty, &empty, &empty)?;
        f(&scheduler)
    }
}

fn read_task(folder: &ITaskFolder, exe: &Path) -> windows::core::Result<TaskState> {
    unsafe {
        let task = match folder.GetTask(&BSTR::from(TASK_NAME)) {
            Ok(task) => task,
            Err(e) if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => {
                return Ok(TaskState::Missing);
            }
            Err(e) => return Err(e),
        };
        inspect_definition(&task.Definition()?, task.Enabled()?.as_bool(), exe)
    }
}

fn inspect_definition(
    definition: &ITaskDefinition,
    enabled: bool,
    exe: &Path,
) -> windows::core::Result<TaskState> {
    unsafe {
        let principal = definition.Principal()?;
        let mut user = BSTR::default();
        principal.UserId(&mut user)?;
        if user.is_empty() || !account_is_process_user(&user.to_string()) {
            return Ok(TaskState::OtherAccount);
        }
        let mut logon = Default::default();
        let mut level = Default::default();
        principal.LogonType(&mut logon)?;
        principal.RunLevel(&mut level)?;
        if !enabled || logon != TASK_LOGON_INTERACTIVE_TOKEN || level != TASK_RUNLEVEL_HIGHEST {
            return Ok(TaskState::Inactive);
        }

        let triggers = definition.Triggers()?;
        let mut count = 0;
        triggers.Count(&mut count)?;
        let mut on_login = false;
        for index in 1..=count {
            let trigger = triggers.get_Item(index)?;
            let Ok(login) = trigger.cast::<ILogonTrigger>() else {
                continue;
            };
            let mut enabled = VARIANT_BOOL::default();
            trigger.Enabled(&mut enabled)?;
            let mut account = BSTR::default();
            login.UserId(&mut account)?;
            if enabled.as_bool()
                && (account.is_empty() || account_is_process_user(&account.to_string()))
            {
                on_login = true;
                break;
            }
        }
        let actions = definition.Actions()?;
        actions.Count(&mut count)?;
        if !on_login || count != 1 {
            return Ok(TaskState::Inactive);
        }
        let action = actions.get_Item(1)?.cast::<IExecAction>()?;
        let mut path = BSTR::default();
        let mut args = BSTR::default();
        action.Path(&mut path)?;
        action.Arguments(&mut args)?;
        Ok(
            if matches_launch(&path.to_string(), &args.to_string(), exe) {
                TaskState::Enabled
            } else {
                TaskState::Inactive
            },
        )
    }
}

fn matches_launch(path: &str, args: &str, exe: &Path) -> bool {
    path.trim()
        .trim_matches('"')
        .eq_ignore_ascii_case(&exe.to_string_lossy())
        && args
            .split_whitespace()
            .any(|arg| arg == "--autostart" || arg == "--minimized")
}

fn logon_definition(
    scheduler: &ITaskService,
    exe: &Path,
    sid: &str,
) -> windows::core::Result<ITaskDefinition> {
    unsafe {
        let definition = scheduler.NewTask(0)?;
        let account = BSTR::from(sid);
        let info = definition.RegistrationInfo()?;
        info.SetAuthor(&BSTR::from("zapret2-supervisor"))?;
        info.SetDescription(&BSTR::from("Start zapret2 in the system tray at sign-in"))?;
        let principal = definition.Principal()?;
        principal.SetUserId(&account)?;
        principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
        principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST)?;
        let settings = definition.Settings()?;
        settings.SetEnabled(VARIANT_TRUE)?;
        settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
        settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
        settings.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW)?;
        settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
        settings.SetPriority(7)?;
        settings.IdleSettings()?.SetStopOnIdleEnd(VARIANT_FALSE)?;

        let trigger = definition.Triggers()?.Create(TASK_TRIGGER_LOGON)?;
        trigger.SetEnabled(VARIANT_TRUE)?;
        let login = trigger.cast::<ILogonTrigger>()?;
        login.SetUserId(&account)?;
        login.SetDelay(&BSTR::from("PT2S"))?;
        let action = definition
            .Actions()?
            .Create(TASK_ACTION_EXEC)?
            .cast::<IExecAction>()?;
        action.SetPath(&BSTR::from(exe.to_string_lossy().as_ref()))?;
        action.SetArguments(&BSTR::from("--autostart --minimized"))?;
        if let Some(dir) = exe.parent() {
            action.SetWorkingDirectory(&BSTR::from(dir.to_string_lossy().as_ref()))?;
        }
        Ok(definition)
    }
}

fn task_state(change: Option<bool>) -> Result<TaskState, String> {
    match session_is_process_user() {
        Some(true) => {}
        Some(false) => return Ok(TaskState::OtherAccount),
        None => return Err("AUTOSTART_SESSION_UNKNOWN".into()),
    }
    let exe = resolve_autostart_exe_path()?;
    let sid = current_account_sid().ok_or("AUTOSTART_SESSION_UNKNOWN")?;
    with_scheduler(|scheduler| unsafe {
        let folder = scheduler.GetFolder(&BSTR::from(r"\"))?;
        let state = read_task(&folder, &exe)?;
        let name = BSTR::from(TASK_NAME);
        match (change, &state) {
            (None, _)
            | (_, TaskState::OtherAccount)
            | (Some(false), TaskState::Missing)
            | (Some(true), TaskState::Enabled) => return Ok(state),
            // Deleting the registration leaves the current instance running.
            (Some(false), _) => folder.DeleteTask(&name, 0)?,
            (Some(true), _) => {
                let definition = logon_definition(scheduler, &exe, &sid)?;
                let flag = if state == TaskState::Missing {
                    TASK_CREATE
                } else {
                    TASK_UPDATE
                };
                let empty = VARIANT::default();
                folder.RegisterTaskDefinition(
                    &name,
                    &definition,
                    flag.0,
                    &empty,
                    &empty,
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &empty,
                )?;
            }
        }
        read_task(&folder, &exe)
    })
    .map_err(|e| {
        eprintln!("Task Scheduler error for {TASK_NAME}: {e}");
        "AUTOSTART_NOT_VERIFIED".to_string()
    })
}

pub fn is_autostart_enabled() -> bool {
    matches!(task_state(None), Ok(TaskState::Enabled))
}

pub fn set_autostart(enable: bool) -> Result<bool, String> {
    match task_state(Some(enable))? {
        TaskState::Enabled if enable => Ok(true),
        TaskState::Missing if !enable => Ok(false),
        TaskState::OtherAccount => Err("AUTOSTART_OTHER_ACCOUNT".into()),
        _ => Err("AUTOSTART_NOT_VERIFIED".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logon_trigger_and_task_must_both_be_enabled() -> windows::core::Result<()> {
        // Build a definition entirely in memory. No task is ever registered.
        with_scheduler(|scheduler| unsafe {
            let exe = Path::new(r"C:\Программы & Tools\zapret2.exe");
            let sid = current_account_sid().unwrap();
            let built = logon_definition(scheduler, exe, &sid)?;
            let mut xml = BSTR::default();
            built.XmlText(&mut xml)?;
            let definition = scheduler.NewTask(0)?;
            definition.SetXmlText(&xml)?;
            let principal = definition.Principal()?;
            let trigger = definition.Triggers()?.get_Item(1)?;
            assert_eq!(
                inspect_definition(&definition, true, exe)?,
                TaskState::Enabled
            );
            assert_eq!(
                inspect_definition(&definition, false, exe)?,
                TaskState::Inactive
            );
            trigger.SetEnabled(VARIANT_FALSE)?;
            assert_eq!(
                inspect_definition(&definition, true, exe)?,
                TaskState::Inactive
            );
            trigger.SetEnabled(VARIANT_TRUE)?;
            let login = trigger.cast::<ILogonTrigger>()?;
            login.SetUserId(&BSTR::from("S-1-5-19"))?;
            assert_eq!(
                inspect_definition(&definition, true, exe)?,
                TaskState::Inactive
            );
            login.SetUserId(&BSTR::from(sid.as_str()))?;
            principal.SetUserId(&BSTR::from("S-1-5-19"))?;
            assert_eq!(
                inspect_definition(&definition, true, exe)?,
                TaskState::OtherAccount
            );
            Ok(())
        })
    }

    #[test]
    fn task_must_launch_this_installation_in_background() {
        let exe = std::path::Path::new(r"C:\Apps & Tools\zapret2.exe");
        assert!(matches_launch(
            r#""c:\Apps & Tools\Zapret2.exe""#,
            "--autostart --minimized",
            exe
        ));
        assert!(!matches_launch(r"D:\old\zapret2.exe", "--autostart", exe));
        assert!(!matches_launch(
            r"C:\Apps & Tools\zapret2.exe",
            "--autostart-disabled",
            exe
        ));
    }
}
