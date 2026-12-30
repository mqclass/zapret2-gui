// Included only in the disposable Windows --uac fixture, before helper dispatch.
let dir = std::path::PathBuf::from(__LAB_DIR__);
let exe = std::env::current_exe().unwrap();
let install = dir.join("Тест обновления");
let work = dir.join("work");
let helper = exe == work.join("zapret2-updater-helper.exe");
let args: Vec<_> = std::env::args_os().skip(1).collect();
let elevated = is_elevated().unwrap();
let pid = std::process::id().to_string();
if helper {
    assert!(elevated);
    assert_eq!(args, [std::ffi::OsString::from("--apply-update"), work.join("plan.json").into_os_string()]);
    std::fs::write(dir.join("elevated-helper"), pid).unwrap();
} else {
    assert_eq!(exe, install.join("zapret2.exe"));
    assert!(install.join("configs").is_dir());
    if !elevated {
        assert!(args.is_empty() && !dir.join("requested").exists());
        std::fs::write(dir.join("requested"), pid).unwrap();
        if let Err(error) = crate::platform::privileges::relaunch_elevated() {
            std::fs::write(dir.join("uac-error.txt"), error.to_string()).unwrap();
        }
        std::process::exit(1);
    }
    assert!(dir.join("requested").is_file());
    let marker = if install.join("candidate").exists() {
        assert_eq!(args, [std::ffi::OsString::from("--update-resume=original")]);
        "elevated-candidate"
    } else {
        assert!(args.is_empty());
        "elevated-parent"
    };
    std::fs::write(dir.join(marker), pid).unwrap();
}
std::env::set_var("Z2_LAB_ROOT", &dir);
std::env::set_var("Z2_LAB_MODE", "success");
std::env::set_var("TMP", &dir);
std::env::set_var("TEMP", &dir);
