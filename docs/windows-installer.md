# Windows installer

The Windows workflow builds an experimental Inno Setup installer alongside the
portable package. Stable 1.6.0 remains a ZIP release. Check the workflow result
before using a development installer.

The installer uses the same `release-pkg` directory as the portable archive. It
requires administrator rights, supports Windows 10/11 x64, and adds a Start Menu
shortcut and an optional desktop shortcut. It installs the Microsoft WebView2
Evergreen Runtime only when missing. That download needs internet access; the
included bootstrapper is checked for Microsoft's Authenticode signature during
the build.

To build from a complete staged package:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build_installer.ps1 -PackageDir release-pkg -OutputDir installer-output
```

The build script downloads Inno Setup 6.7.4 with a pinned SHA-256 and installs the
compiler for the current user in its tool cache. Pass `-Iscc` to use an existing
compiler. GNU Rust builds must also stage their `WebView2Loader.dll` next to the
GUI and service; the normal MSVC CI build links the loader statically.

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

`scripts/test_installer.ps1` runs on a disposable elevated Windows CI runner. It
checks fresh install, reinstall and uninstall with seeded personal data and a
path containing spaces. It never launches the GUI or engine. It refuses to run
outside CI or when an existing installer registration is present.

This automated lifecycle check does not cover an ordinary account's UAC flow,
first launch, an absent WebView2 Runtime, a reboot, or migration from an actively
running 1.6.0 copy. Those still require a separate Windows test environment.
