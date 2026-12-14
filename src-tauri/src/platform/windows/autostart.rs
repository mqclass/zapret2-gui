//! Per-account Windows logon task. Read and write the same Task Scheduler
//! definition without spawning a shell or passing XML through a temp file.

use super::webview_data_dir::{account_matches_sid, logon_accounts};
use crate::platform::AutostartStatus;
use std::path::PathBuf;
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
    TASK_RUNLEVEL_HIGHEST, TASK_RUNLEVEL_LUA, TASK_RUNLEVEL_TYPE, TASK_TRIGGER_LOGON, TASK_UPDATE,
};

const TASK_NAME: &str = "Zapret2GUI";

struct LogonTask {
    sid: String,
    name: String,
    exe: PathBuf,
    prompt: bool,
}

impl LogonTask {
    fn current() -> Result<Self, String> {
        let (session, process) = logon_accounts().ok_or("AUTOSTART_SESSION_UNKNOWN")?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Ok(Self::for_account(session, &process, exe))
    }

    fn for_account(sid: String, process: &str, exe: PathBuf) -> Self {
        // Preserve the existing administrator task. A different signed-in
        // user gets a separate, non-elevated task with their own trigger.
        // Never search parent directories for either executable.
        if sid == process {
            Self {
                sid,
                name: TASK_NAME.into(),
                exe,
                prompt: false,
            }
        } else {
            Self {
                name: format!("{TASK_NAME}-{sid}"),
                sid,
                exe: exe.with_file_name("zapret2-logon.exe"),
                prompt: true,
            }
        }
    }

    fn level(&self) -> TASK_RUNLEVEL_TYPE {
        if self.prompt {
            TASK_RUNLEVEL_LUA
        } else {
            TASK_RUNLEVEL_HIGHEST
        }
    }

    fn launcher_available(&self) -> bool {
        !self.prompt
            || (self.exe.is_file()
                && std::env::current_exe().is_ok_and(|path| {
                    path.to_string_lossy().eq_ignore_ascii_case(
                        &self.exe.with_file_name("zapret2.exe").to_string_lossy(),
                    )
                }))
    }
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

fn read_task(folder: &ITaskFolder, spec: &LogonTask) -> windows::core::Result<TaskState> {
    unsafe {
        let task = match folder.GetTask(&BSTR::from(spec.name.as_str())) {
            Ok(task) => task,
            Err(e) if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => {
                return Ok(TaskState::Missing);
            }
            Err(e) => return Err(e),
        };
        inspect_definition(&task.Definition()?, task.Enabled()?.as_bool(), spec)
    }
}

fn inspect_definition(
    definition: &ITaskDefinition,
    enabled: bool,
    spec: &LogonTask,
) -> windows::core::Result<TaskState> {
    unsafe {
        let principal = definition.Principal()?;
        let mut user = BSTR::default();
        principal.UserId(&mut user)?;
        if user.is_empty() || !account_matches_sid(&user.to_string(), &spec.sid) {
            return Ok(TaskState::OtherAccount);
        }
        let mut logon = Default::default();
        let mut level = Default::default();
        principal.LogonType(&mut logon)?;
        principal.RunLevel(&mut level)?;
        if !enabled || logon != TASK_LOGON_INTERACTIVE_TOKEN || level != spec.level() {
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
                && ((!spec.prompt && account.is_empty())
                    || account_matches_sid(&account.to_string(), &spec.sid))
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
            if matches_launch(&path.to_string(), &args.to_string(), spec) {
                TaskState::Enabled
            } else {
                TaskState::Inactive
            },
        )
    }
}

fn matches_launch(path: &str, args: &str, spec: &LogonTask) -> bool {
    path.trim()
        .trim_matches('"')
        .eq_ignore_ascii_case(&spec.exe.to_string_lossy())
        && if spec.prompt {
            args.trim().is_empty()
        } else {
            !args.trim().is_empty()
                && args
                    .split_whitespace()
                    .all(|arg| matches!(arg, "--autostart" | "--minimized"))
        }
}

fn logon_definition(
    scheduler: &ITaskService,
    spec: &LogonTask,
) -> windows::core::Result<ITaskDefinition> {
    unsafe {
        let definition = scheduler.NewTask(0)?;
        let account = BSTR::from(spec.sid.as_str());
        let info = definition.RegistrationInfo()?;
        info.SetAuthor(&BSTR::from("zapret2-supervisor"))?;
        info.SetDescription(&BSTR::from("Start zapret2 in the system tray at sign-in"))?;
        let principal = definition.Principal()?;
        principal.SetUserId(&account)?;
        principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
        principal.SetRunLevel(spec.level())?;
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
        action.SetPath(&BSTR::from(spec.exe.to_string_lossy().as_ref()))?;
        if !spec.prompt {
            action.SetArguments(&BSTR::from("--autostart --minimized"))?;
        }
        if let Some(dir) = spec.exe.parent() {
            action.SetWorkingDirectory(&BSTR::from(dir.to_string_lossy().as_ref()))?;
        }
        Ok(definition)
    }
}

fn task_state(spec: &LogonTask, change: Option<bool>) -> Result<TaskState, String> {
    if change == Some(true) && !spec.launcher_available() {
        return Err("AUTOSTART_LAUNCHER_MISSING".into());
    }
    with_scheduler(|scheduler| unsafe {
        let folder = scheduler.GetFolder(&BSTR::from(r"\"))?;
        let state = read_task(&folder, spec)?;
        let name = BSTR::from(spec.name.as_str());
        match (change, &state) {
            (None, _)
            | (_, TaskState::OtherAccount)
            | (Some(false), TaskState::Missing)
            | (Some(true), TaskState::Enabled) => return Ok(state),
            // Deleting the registration leaves the current instance running.
            (Some(false), _) => folder.DeleteTask(&name, 0)?,
            (Some(true), _) => {
                let definition = logon_definition(scheduler, spec)?;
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
                    &VARIANT::from(BSTR::from(spec.sid.as_str())),
                    &empty,
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &empty,
                )?;
            }
        }
        read_task(&folder, spec)
    })
    .map_err(|e| {
        eprintln!("Task Scheduler error for {TASK_NAME}: {e}");
        "AUTOSTART_NOT_VERIFIED".to_string()
    })
}

pub fn autostart_status() -> Result<AutostartStatus, String> {
    let spec = LogonTask::current()?;
    Ok(AutostartStatus {
        enabled: task_state(&spec, None)? == TaskState::Enabled,
        requires_confirmation: spec.prompt,
        launcher_available: spec.launcher_available(),
    })
}

pub fn set_autostart(enable: bool) -> Result<bool, String> {
    match task_state(&LogonTask::current()?, Some(enable))? {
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
            let sid = "S-1-5-21-123-234-345-1001";
            let spec = LogonTask::for_account(
                sid.into(),
                sid,
                PathBuf::from(r"C:\Программы & Tools\zapret2.exe"),
            );
            let built = logon_definition(scheduler, &spec)?;
            let mut xml = BSTR::default();
            built.XmlText(&mut xml)?;
            let definition = scheduler.NewTask(0)?;
            definition.SetXmlText(&xml)?;
            let principal = definition.Principal()?;
            let trigger = definition.Triggers()?.get_Item(1)?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::Enabled
            );
            assert_eq!(
                inspect_definition(&definition, false, &spec)?,
                TaskState::Inactive
            );
            trigger.SetEnabled(VARIANT_FALSE)?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::Inactive
            );
            trigger.SetEnabled(VARIANT_TRUE)?;
            let login = trigger.cast::<ILogonTrigger>()?;
            login.SetUserId(&BSTR::from("S-1-5-19"))?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::Inactive
            );
            login.SetUserId(&BSTR::from(sid))?;
            principal.SetUserId(&BSTR::from("S-1-5-19"))?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::OtherAccount
            );
            Ok(())
        })
    }

    #[test]
    fn standard_user_task_only_prompts_in_the_right_session() -> windows::core::Result<()> {
        with_scheduler(|scheduler| unsafe {
            let user = "S-1-5-21-123-234-345-1002";
            let admin = "S-1-5-21-123-234-345-1001";
            let exe = PathBuf::from(r"C:\Программы & Tools\zapret2.exe");
            let spec = LogonTask::for_account(user.into(), admin, exe.clone());
            let existing = LogonTask::for_account(admin.into(), admin, exe.clone());
            assert_ne!(spec.name, existing.name);
            assert!(spec.name.contains(user));
            assert_eq!(spec.exe, exe.with_file_name("zapret2-logon.exe"));
            let mut xml = BSTR::default();
            logon_definition(scheduler, &spec)?.XmlText(&mut xml)?;
            let definition = scheduler.NewTask(0)?;
            definition.SetXmlText(&xml)?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::Enabled
            );
            assert_eq!(
                inspect_definition(&definition, true, &existing)?,
                TaskState::OtherAccount
            );
            let principal = definition.Principal()?;
            principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST)?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::Inactive
            );
            principal.SetRunLevel(TASK_RUNLEVEL_LUA)?;
            let login = definition
                .Triggers()?
                .get_Item(1)?
                .cast::<ILogonTrigger>()?;
            login.SetUserId(&BSTR::from(admin))?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::Inactive
            );
            login.SetUserId(&BSTR::from(user))?;
            definition
                .Actions()?
                .get_Item(1)?
                .cast::<IExecAction>()?
                .SetPath(&BSTR::from(exe.to_string_lossy().as_ref()))?;
            assert_eq!(
                inspect_definition(&definition, true, &spec)?,
                TaskState::Inactive
            );
            Ok(())
        })
    }

    #[test]
    fn task_must_launch_this_installation_in_background() {
        let spec = LogonTask::for_account(
            "admin".into(),
            "admin",
            PathBuf::from(r"C:\Apps & Tools\zapret2.exe"),
        );
        assert!(matches_launch(
            r#""c:\Apps & Tools\Zapret2.exe""#,
            "--autostart --minimized",
            &spec
        ));
        assert!(!matches_launch(r"D:\old\zapret2.exe", "--autostart", &spec));
        assert!(!matches_launch(
            r"C:\Apps & Tools\zapret2.exe",
            "--autostart-disabled",
            &spec
        ));
        assert!(!matches_launch(
            r"C:\Apps & Tools\zapret2.exe",
            "--autostart --apply-update",
            &spec
        ));
    }
}
