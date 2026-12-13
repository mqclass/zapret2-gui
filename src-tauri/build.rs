fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // TaskDialogIndirect needs Common Controls v6 even in the test harness.
        // Only release binaries should request elevation at load time.
        let profile = if std::env::var("PROFILE").as_deref() == Ok("release") {
            "app"
        } else {
            "debug"
        };
        println!("cargo:rerun-if-changed={profile}.manifest");
        println!("cargo:rerun-if-changed={profile}.rc");
        embed_resource::compile(format!("{profile}.rc"), embed_resource::NONE);
    }

    let windows_attrs = tauri_build::WindowsAttributes::new_without_app_manifest();
    let attrs = tauri_build::Attributes::new().windows_attributes(windows_attrs);
    tauri_build::try_build(attrs).expect("failed to run tauri-build");
}
