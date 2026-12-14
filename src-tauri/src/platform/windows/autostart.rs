//! Windows Autostart Manager via Task Scheduler
//!
//! Provides seamless, UAC-safe autostart on Windows user logon.
//! Uses Windows Task Scheduler (`schtasks.exe`) with `RL HIGHEST` so that
//! the supervisor starts with Administrator rights without prompting UAC every time.

use super::webview_data_dir::{account_is_process_user, session_is_process_user};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use windows::core::{Interface, BSTR, HRESULT, VARIANT};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, RPC_E_CHANGED_MODE, VARIANT_BOOL};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, ITaskDefinition, ITaskService, TaskScheduler,
    TASK_LOGON_INTERACTIVE_TOKEN, TASK_RUNLEVEL_HIGHEST,
};

const CREATE_NO_WINDOW: u32 = 0x08000000;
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

/// Escapes a string for inclusion in the Task Scheduler XML (M-4).
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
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

fn read_task(exe: &std::path::Path) -> windows::core::Result<TaskState> {
    with_scheduler(|scheduler| unsafe {
        let folder = scheduler.GetFolder(&BSTR::from(r"\"))?;
        let task = match folder.GetTask(&BSTR::from(TASK_NAME)) {
            Ok(task) => task,
            Err(e) if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => {
                return Ok(TaskState::Missing);
            }
            Err(e) => return Err(e),
        };
        inspect_definition(&task.Definition()?, task.Enabled()?.as_bool(), exe)
    })
}

fn inspect_definition(
    definition: &ITaskDefinition,
    enabled: bool,
    exe: &std::path::Path,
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

fn matches_launch(path: &str, args: &str, exe: &std::path::Path) -> bool {
    path.trim()
        .trim_matches('"')
        .eq_ignore_ascii_case(&exe.to_string_lossy())
        && args
            .split_whitespace()
            .any(|arg| arg == "--autostart" || arg == "--minimized")
}

fn task_state() -> Result<TaskState, String> {
    match session_is_process_user() {
        Some(true) => read_task(&resolve_autostart_exe_path()?).map_err(|e| {
            eprintln!("Could not inspect Zapret2GUI: {e}");
            "AUTOSTART_NOT_VERIFIED".to_string()
        }),
        Some(false) => Ok(TaskState::OtherAccount),
        None => Err("AUTOSTART_SESSION_UNKNOWN".into()),
    }
}

pub fn is_autostart_enabled() -> bool {
    matches!(task_state(), Ok(TaskState::Enabled))
}

/// Enables or disables autostart with Windows.
pub fn set_autostart(enable: bool) -> Result<bool, String> {
    // Never /end here. The task can be the GUI handling this command.
    match task_state()? {
        TaskState::OtherAccount => return Err("AUTOSTART_OTHER_ACCOUNT".into()),
        TaskState::Missing if !enable => return Ok(false),
        TaskState::Enabled if enable => return Ok(true),
        _ => {}
    }

    if enable {
        let exe_path = resolve_autostart_exe_path()?;
        let work_dir = exe_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));

        // Generate robust Task Scheduler XML with InteractiveToken so the app starts in
        // the user's interactive desktop session (with tray icon and window), NOT in Session 0!
        // SECURITY (M-4): exe/workdir are XML-escaped and the command is quoted so
        // install paths containing &, <, > etc. cannot break or inject into the task XML.
        let xml_content = format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>zapret2-supervisor</Author>
    <Description>zapret2 Windows High-Performance Bypass Supervisor Autostart</Description>
    <URI>\{}</URI>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <Delay>PT2S</Delay>
    </LogonTrigger>
  </Triggers>
  <Actions Context="Author">
    <Exec>
      <Command>"{}"</Command>
      <Arguments>--autostart --minimized</Arguments>
      <WorkingDirectory>{}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>"#,
            TASK_NAME,
            xml_escape(&exe_path.to_string_lossy()),
            xml_escape(&work_dir.to_string_lossy())
        );

        let temp_xml = std::env::temp_dir().join("zapret2_autostart_task.xml");

        // Write as UTF-16LE with Byte Order Mark (BOM) [0xFF, 0xFE] as required by schtasks
        let mut bytes = vec![0xFF, 0xFE];
        for u in xml_content.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }

        std::fs::write(&temp_xml, &bytes)
            .map_err(|e| format!("Failed to create temporary task XML: {}", e))?;

        let output = Command::new(crate::platform::system32("schtasks.exe"))
            .args([
                "/create",
                "/tn",
                TASK_NAME,
                "/xml",
                &temp_xml.to_string_lossy(),
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        let _ = std::fs::remove_file(&temp_xml);

        match output {
            Ok(out) if out.status.success() => verify_enabled(),
            Ok(out) => {
                // Fallback to interactive CLI command with /IT flag (never /NP)
                let exe_str = exe_path.to_string_lossy().to_string();
                let task_run_arg = format!("\"{}\" --autostart --minimized", exe_str);
                let fallback = Command::new(crate::platform::system32("schtasks.exe"))
                    .args([
                        "/create",
                        "/tn",
                        TASK_NAME,
                        "/tr",
                        &task_run_arg,
                        "/sc",
                        "onlogon",
                        "/rl",
                        "highest",
                        "/it",
                        "/f",
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                    .map_err(|e| format!("Failed to invoke schtasks.exe fallback: {}", e))?;

                if fallback.status.success() {
                    verify_enabled()
                } else {
                    let err = String::from_utf8_lossy(&out.stderr);
                    Err(format!("Failed to register scheduled task: {}", err.trim()))
                }
            }
            Err(e) => Err(format!("Failed to execute schtasks.exe: {}", e)),
        }
    } else {
        let output = Command::new(crate::platform::system32("schtasks.exe"))
            .args(["/delete", "/tn", TASK_NAME, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to invoke schtasks.exe: {}", e))?;

        if output.status.success() || task_state()? == TaskState::Missing {
            Ok(false)
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!(
                "Failed to delete autostart task: {}",
                stderr.trim()
            ))
        }
    }
}

fn verify_enabled() -> Result<bool, String> {
    match task_state()? {
        TaskState::Enabled => Ok(true),
        TaskState::OtherAccount => Err("AUTOSTART_OTHER_ACCOUNT".into()),
        _ => Err("AUTOSTART_NOT_VERIFIED".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logon_trigger_and_task_must_both_be_enabled() -> windows::core::Result<()> {
        use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
        use windows::Win32::System::TaskScheduler::{TASK_ACTION_EXEC, TASK_TRIGGER_LOGON};
        // Build a definition entirely in memory. No task is ever registered.
        with_scheduler(|scheduler| unsafe {
            let definition = scheduler.NewTask(0)?;
            let exe = std::env::current_exe().unwrap();
            let principal = definition.Principal()?;
            let user = super::super::webview_data_dir::current_account_sid().unwrap();
            principal.SetUserId(&BSTR::from(user.as_str()))?;
            principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST)?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            let action = definition
                .Actions()?
                .Create(TASK_ACTION_EXEC)?
                .cast::<IExecAction>()?;
            action.SetPath(&BSTR::from(exe.to_str().unwrap()))?;
            action.SetArguments(&BSTR::from("--autostart --minimized"))?;
            let trigger = definition.Triggers()?.Create(TASK_TRIGGER_LOGON)?;
            trigger.SetEnabled(VARIANT_TRUE)?;
            assert_eq!(
                inspect_definition(&definition, true, &exe)?,
                TaskState::Enabled
            );
            assert_eq!(
                inspect_definition(&definition, false, &exe)?,
                TaskState::Inactive
            );
            trigger.SetEnabled(VARIANT_FALSE)?;
            assert_eq!(
                inspect_definition(&definition, true, &exe)?,
                TaskState::Inactive
            );
            trigger.SetEnabled(VARIANT_TRUE)?;
            principal.SetUserId(&BSTR::from("S-1-5-19"))?;
            assert_eq!(
                inspect_definition(&definition, true, &exe)?,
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
