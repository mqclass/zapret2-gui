# Windows installer

The Windows workflow builds an Inno Setup installer alongside the portable
package for stable releases. The `v1.7.0` release includes both the installer
and the portable ZIP.

The installer uses the same `release-pkg` directory as the portable archive. It
requires administrator rights, supports Windows 10/11 x64, and adds a Start Menu
shortcut and an optional desktop shortcut. It installs the Microsoft WebView2
Evergreen Runtime only when missing. That download needs internet access; the
included bootstrapper is checked for Microsoft's Authenticode signature during
the build.

To build from a complete staged package:

```powershell
node scripts/check-release-version.mjs
powershell -ExecutionPolicy Bypass -File scripts/build_portable_zip.ps1 -PackageDir release-pkg -OutputZip portable-output/zapret2-windows-x64.zip
powershell -ExecutionPolicy Bypass -File scripts/build_installer.ps1 -PackageDir release-pkg -OutputDir installer-output
```

The version check compares npm and Cargo manifests and lockfiles, the Tauri
configuration and all three translations. The installer builder also checks
the compiled setup EXE before writing its checksum. For `1.8.0-rc.1` both
numeric PE versions are `1.8.0.0`; the text fields retain the suffix within
Inno Setup's limits (20 characters for FileVersion, 50 for ProductVersion).
After building once, `./scripts/check-installer-version.ps1` uses the cached
compiler and Microsoft bootstrapper to test stable, prerelease and long version
strings, an invalid version and a deliberately mismatched ProductVersion.
It keeps the signature check enabled and never runs the generated installers.

The portable builder writes ZIP-standard `/` paths, preserves hidden files and
empty directories, rejects reparse points and never replaces an existing ZIP or
checksum. Do not substitute Windows PowerShell 5.1 `Compress-Archive`: it can
write backslash paths rejected by the hardened updater. The Windows workflow
tests migration and rollback against the exact packaged ZIP before uploading
it with its `.sha256`. Every build uses a synthetic starting tree. Manual runs
and `v1.8.0` / `v1.8.0-*` tags also test the official 1.7.0 portable ZIP after
checking its pinned SHA-256. To repeat locally, run
`./scripts/check-zip-migration.ps1 -CandidateZip portable-output/zapret2-windows-x64.zip -Baseline170 <path-to-1.7.0-zip>`.
Neither test starts the archived executables or exercises a UAC prompt.

The build script downloads Inno Setup 6.7.4 with a pinned SHA-256 and installs the
compiler for the current user in its tool cache. Pass `-Iscc` to use an existing
compiler. GNU Rust builds must also stage their `WebView2Loader.dll` next to the
GUI and service; `scripts/make_portable.ps1` copies it when present in the Cargo
release directory. The normal MSVC CI build links the loader statically.

Quit the running application through its tray menu before installing, upgrading
or removing it. Closing the window only hides it. Setup checks the GUI and
service mutexes and does not terminate an active connection.

Reinstalling keeps `configs/`, personal `*-user.txt` lists and the learned
`list-auto.txt`. Uninstalling leaves those files in the installation directory.
Before uninstalling, disable autostart and revert app-managed DNS/hosts changes
from the application. The uninstaller currently does not revert them itself.
The built-in ZIP updater preserves network profiles and the Inno uninstall
files. Product files introduced by later ZIP updates may remain after uninstall
because they were not recorded in the original Inno install log.

The revised ZIP updater retains the last installation in `<folder>.bak` and
moves an existing recognized backup to `<folder>.bak.previous-<id>`. It stops
if the slot contains an unrecognized item or a reparse point. Older backups
contain private data and consume disk space until removed manually. After a
failed update, check `%TEMP%\zapret2-update.log` before moving any folders.
When upgrading from 1.7.0, save a separate copy first: that version uses its
own updater to prepare the backup slot. See the [isolated Windows checks](windows-update-2026-12-29.md).

`scripts/test_installer.ps1` runs only on a disposable elevated GitHub-hosted Windows runner. It
checks fresh install, reinstall and uninstall with seeded personal data and a
path containing spaces. It never launches the GUI or engine. It refuses to run
outside CI or when an existing installer registration is present.

This automated lifecycle check does not cover an ordinary account's UAC flow,
first launch, an absent WebView2 Runtime, a reboot, or migration from an actively
running 1.6.0 copy. Those still require a separate Windows test environment.
