// Additional commands compiled only into the isolated test window.
fn lab_root() -> std::path::PathBuf {
    std::env::var_os("Z2_LAB_ROOT").unwrap().into()
}

fn lab_attached() -> std::path::PathBuf {
    lab_root().join(format!("attached-{}", std::process::id()))
}

#[tauri::command]
async fn lab_ready(actions_done: Option<bool>) -> Result<String, String> {
    let mode = std::env::var("Z2_LAB_MODE").unwrap();
    if mode.starts_with("resume-") {
        if !actions_done.unwrap_or(false) { return Ok(mode); }
        std::fs::write(lab_root().join("ready-for-grant"), "yes").unwrap();
    }
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !lab_attached().exists() {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    }).await.map_err(|e| e.to_string())?;
    if lab_root().join("entered").exists() { return Ok("relaunch".into()); }
    std::fs::write(lab_root().join("entered"), "yes").unwrap();
    Ok(mode)
}

#[tauri::command]
fn lab_finish(app: tauri::AppHandle, report: serde_json::Value) {
    let root = lab_root();
    std::fs::write(root.join("result.tmp"), report.to_string()).unwrap();
    std::fs::rename(root.join("result.tmp"), root.join("result.json")).unwrap();
    // Let Tauri destroy the WebView and its browser environment. An immediate
    // process exit leaves Chromium writing to the disposable data directory.
    app.exit(0);
}
