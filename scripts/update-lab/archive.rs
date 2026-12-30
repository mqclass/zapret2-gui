// Appended to the temporary crate's updater module. Only the download is
// substituted: install_update will independently hash and extract this ZIP.
pub async fn download_update(_: AppHandle, confirmed: UpdateInfo) -> Result<PathBuf, String> {
    assert_eq!(confirmed.asset_name, "fixture.zip");
    assert_eq!(confirmed.current_version, env!("CARGO_PKG_VERSION"));
    let tag = format!("v{}", confirmed.latest_version);
    assert!(newer_stable_release(env!("CARGO_PKG_VERSION"), &tag));
    let root = std::path::PathBuf::from(std::env::var_os("Z2_LAB_ROOT").unwrap());
    let mode = std::env::var("Z2_LAB_MODE").unwrap();
    let work_dir = root.join("work");
    fs::create_dir(&work_dir).unwrap();
    let zip_path = work_dir.join("archive.zip");
    let mut writer = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let install = std::env::current_exe().unwrap().parent().unwrap().to_owned();
    let success = mode.starts_with("success");
    if success {
        writer.start_file("candidate", options).unwrap();
        writer.write_all(b"new").unwrap();
        if install.join("WebView2Loader.dll").is_file() {
            writer.start_file("WebView2Loader.dll", options).unwrap();
            writer.write_all(&fs::read(install.join("WebView2Loader.dll")).unwrap()).unwrap();
        }
    }
    for name in ["zapret2.exe", "zapret2-svc.exe", "zapret2-logon.exe", "bin/winws2.exe"] {
        writer.start_file(name, options).unwrap();
        if success && matches!(name, "zapret2.exe" | "zapret2-svc.exe") {
            std::io::copy(&mut fs::File::open(install.join(name)).unwrap(), &mut writer).unwrap();
        } else if name == "zapret2.exe" {
            writer.write_all(&fs::read(root.join("marker.exe")).unwrap()).unwrap();
        } else {
            writer.write_all(b"MZ-fixture").unwrap();
        }
    }
    writer.finish().unwrap();
    let expected_sha256 = sha256_file(&zip_path)?;
    let staging = work_dir.join("preview");
    extract_zip(&zip_path, &staging)?;
    validate_package(&staging)?;
    if mode == "tamper" { fs::write(&zip_path, b"incomplete").unwrap(); }
    *STAGED_UPDATE.write() = Some(StagedRecord {
        zip_path, work_dir, expected_sha256, tag,
    });
    Ok(staging)
}
