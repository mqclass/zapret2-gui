<h1 align="center">zapret2-gui</h1>

<p align="center">
  A free Windows app that helps you access YouTube, Discord, Telegram and other services<br />
  when your provider uses deep packet inspection (DPI) to restrict access. No config files to edit.
</p>

<p align="center">
  <a href="https://github.com/mqclass/zapret2-gui/releases/latest"><img src="assets/badges/windows.svg" alt="Stable Windows x64 release" /></a>
  <a href="https://github.com/mqclass/zapret2-gui/releases"><img src="assets/badges/downloads-en.svg" alt="Windows downloads" title="All Windows installer and ZIP downloads from GitHub, including updates and repeat downloads. Scheduled to refresh every 6 hours." /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-475569?style=flat-square" alt="MIT license" /></a>
</p>

<p align="center">
  <strong><a href="https://github.com/mqclass/zapret2-gui/releases/latest">Download for Windows</a></strong> ·
  <a href="#first-launch">First launch</a> ·
  <a href="https://t.me/zapret2_gui">Telegram</a> ·
  <a href="https://github.com/mqclass/zapret2-gui/blob/main/labs/README.md">nezapretka Labs (RU)</a> ·
  <a href="https://github.com/mqclass/zapret2-gui/blob/main/SUPPORT.md">Support</a> ·
  <a href="README.md">Русский</a>
</p>

<p align="center">
  <img src="assets/screenshot-en.png" width="900" alt="Home in the Dawn theme with a sun-shaped start button, service shortcuts and response times" />
  <br />
  <sub>Version 1.7.0 · Dawn theme · Simulated connection data</sub>
</p>

I wanted zapret2-gui to be easy to use from the first launch. Choose a service on the home screen and press the start button. The app loads a preset for that service.

The [zapret2](https://github.com/bol-van/zapret2) engine runs on your computer. The main mode works without a VPN and keeps your public IP address and location unchanged. Results depend on your provider and the type of restriction.

## Windows requirements

- **Windows 10 or 11, x64.** Both installed and portable versions need [Microsoft Edge WebView2 Runtime (Evergreen x64)](https://developer.microsoft.com/microsoft-edge/webview2/#download) to display the interface. Setup includes a bootstrapper that needs internet access if the runtime is missing. The ZIP does not install it.
- **Administrator privileges.** This version requests elevation at launch. The engine uses the bundled WinDivert driver to intercept and modify selected network packets. Incorrect rules may interrupt connectivity. Only approve elevation for a verified build.
- **Compatibility.** Another copy of zapret or GoodbyeDPI may process the same packets. A VPN or system proxy can change the route and test results.

## What it does

- **Service presets.** Choose YouTube, Discord & games, or Everything at once on the home screen.
- **Automatic selection.** The app compares presets using network checks. Try a video or a voice call yourself to confirm the result.
- **Telegram.** A built-in bridge for the desktop client and for your phone over the local network.
- **Per-app routing.** Apply settings only to selected programs, or exclude them instead.
- **DNS.** Provider presets, your own IPv4 addresses, and split DNS for specific domains only.
- **Strategy watchdog.** Checks the connection periodically and can run automatic selection and switch presets when quality drops.
- **Diagnostics.** Check response times and view logs. You can also prepare a test report in the app.
- **Themes and languages.** Eight themes are included. The interface supports English, Russian and Ukrainian.

## First launch

Download the [latest stable release](https://github.com/mqclass/zapret2-gui/releases/latest) for **Windows 10 or 11, x64**.

1. Under **Assets**, download the installer ending in `-windows-x64-setup.exe` or the archive ending in `-windows-x64.zip`. The version in its name must match the selected release. Skip the **Source code** archives.
2. Run the installer and approve the Windows prompt, or extract the archive into its own folder and run `zapret2.exe`. The WinDivert network driver requires administrator privileges.
3. On **Home**, choose **YouTube**, **Discord & games** or **Everything at once**. If you already have a preset selected, press the round start button.
4. Click **Check now**, then try the feature you need. Play a YouTube video and skip ahead, or join a Discord voice channel and check that you can hear each other.

To **stop the bypass**, press the round button again. Closing the window hides it in the system tray and the app keeps running. To quit completely, right-click the tray icon and choose **Выход из программы** (Exit).

> Download official builds from [GitHub Releases](https://github.com/mqclass/zapret2-gui/releases). The project has no file-sharing mirrors. I post project news on [Telegram](https://t.me/zapret2_gui).

## Troubleshooting

**“Could not find the WebView2 Runtime.”** Install or repair [WebView2 Evergreen x64 from Microsoft](https://developer.microsoft.com/microsoft-edge/webview2/#download), then reopen the app. The Tauri interface still requires WebView2. The [native prototype](https://github.com/mqclass/zapret2-gui/blob/main/native/README.md) is developed separately and does not replace the regular Windows version.

**Antivirus blocks the download.** Network drivers and packet interception may trigger alerts. Keep protection on and do not add exclusions. Check the exact file name and SHA-256 against the [selected official release](https://github.com/mqclass/zapret2-gui/releases). For example, for the 1.7.0 ZIP in PowerShell, from the download folder:

```powershell
Get-FileHash .\zapret2-v1.7.0-windows-x64.zip -Algorithm SHA256
```

The 1.7.0 ZIP digest is `754095e894857ef78e17b707b37068a3fdcba64308738181b06ec4ac39fc0e8e`. For the installer, substitute its file name and compare with `.exe.sha256`. A match confirms file integrity. If the hash differs or the warning persists, do not run the file. Report the antivirus name, app version and detection message without personal paths.

**High GPU usage.** The 1.8.0 test build has a low GPU usage option in Settings. Exit from the tray and reopen the app to apply `--disable-gpu` to WebView2. CPU usage may rise. Compare usage with the window open and in the tray. The app does not add `--disable-gpu-vsync`.

| Symptom | What to try |
| --- | --- |
| Results vary with a VPN or system proxy | Mention which was active in your report. Keep any required connection active. Avoid running a second packet interceptor for comparison. |
| YouTube responds but a video won't load | The card checks whether a particular address responds, not the video itself. Click **Pick automatically**, then replay the same video and skip ahead. |
| Discord text chat works but voice fails | Test audio in both directions in the same channel. Note the step where the connection fails. |
| The app reports a conflict or fails to start a preset | Open **Diagnostics & Logs** and save the first startup error. Check whether another copy of zapret or GoodbyeDPI is running. |
| A preset that worked yesterday stopped working | Repeat the check on the same network. Run automatic selection and compare the results before and after switching presets. |
| I can't find the Telegram tab | In 1.7.0, open **Telegram** or press `Ctrl+4`. |

If the issue persists, [file a report](https://github.com/mqclass/zapret2-gui/issues/new/choose). Please include your app and Windows versions, provider, built-in preset name and what happened after a restart. “YouTube thumbnails load and playback starts, but skipping ahead leaves the player buffering” gives me much more to work with than “nothing works.”

Expand a service card and click **Prepare feedback**. Add your own test result, review the text and copy it into the issue. The app never submits feedback automatically. The template excludes IP addresses, personal profile names and logs. Keep full logs, secrets and proxy links out of public reports.

## Customize your setup

Most of what you need is on **Home**. Turn on **Expert** at the bottom of the sidebar for advanced settings. Press `Ctrl+K` to search commands, screens and strategies.

| Goal | Where to look |
| --- | --- |
| Choose a preset or add a domain | Open **Presets & Hosts**. See the [configuration guide](CONFIG_GUIDE.md) for custom profiles. |
| Apply settings only to a browser and Discord | Configure per-app routing on **Home**. You can include or exclude specific programs. |
| Change DNS | In **Speed & DNS**, select a provider or enter custom IPv4 addresses. Split DNS applies the chosen servers only to the listed domains. |
| Check the connection periodically | Enable the strategy watchdog in **Settings**. If quality drops repeatedly, it can run automatic selection and change the preset. |
| Start at Windows sign-in | Enable **Autostart**. Windows requests administrator approval when a standard user signs in. |

<details>
<summary><strong>Full, strict and gaming modes</strong></summary>

- **Full** applies the strategy to traffic covered by the selected preset.
- **Strict** limits processing to the YouTube and Discord domain list.
- **Gaming** adds ports for games and voice chat.

The switch applies to compatible Flowseal and Lua presets. `zapret2 RU Ultimate` and custom profiles use their own settings.

</details>

<details>
<summary><strong>Connect Telegram on a computer or phone</strong></summary>

Choose **Telegram** in the sidebar. Enable the bridge, click **Open in Telegram** and confirm the connection in the client. Send a message and open a photo to check both functions.

To connect a phone, enable LAN access and scan the QR code. The phone needs network access to your computer. Keep the computer and bridge running while your phone uses them. Keep the QR code and link private because they contain connection details.

In **1.7.0**, you can add up to eight of your own Workers compatible with tg-ws-proxy. Stop the bridge and enter one domain per line without a path or port. Select a media route, click **Save routes** and restart the bridge. Direct mode ignores saved Workers.

</details>

## What's new in 1.8.0

- Compare up to four profiles, cancel a run and restore the original state.
- Separate results for the YouTube website, video and Discord services.
- Safer repeated actions in the window and tray, improved settings migration and update rollback.

See the [release notes (RU)](docs/release-notes-1.8.0.md). Automated checks do not guarantee video playback or voice calls on every network.

## Previous release: 1.7.0

The sun doubles as the start button. In Expert mode, you can reorder or hide dashboard sections and choose which services to plot. Telegram has a dedicated tab, and each service card lets you prepare feedback.

Before automatic selection on Home or Diagnostics, choose YouTube, Discord or both. This controls candidate selection, recommendations and when quick mode stops. Partial results are marked separately. Discord checks cover Gateway and CDN; test voice calls in Discord itself.

Open **Expert → Speed & DNS → Test your DNS server** to compare response times with your system DNS and save a profile locally. You can test UDP, TCP, DoH, DoT or DoQ. Custom ports work with `dns.example.com:5353` and `[2001:db8::1]:5353`. For DoH, enter a full URL such as `https://dns.example.com:8443/dns-query`. Testing and saving a profile leave network settings intact. On Windows you can transfer IPv4 addresses tested over UDP on port 53 to the system DNS list.

Open **Settings → Theme** to choose from six dark themes and two light ones, Mist and Daylight. You can also preview the experimental Slate design and adjust the accent color independently.

On Windows, **Settings → Network and data savings** remembers successful checks for YouTube, Discord and both services separately for each network. Automatic selection checks the saved strategy for the selected goal first. Results stay current for seven days until settings or engine files change. You can name the current network or forget its profile. Enable data savings manually or let Windows' metered connection setting control it: response checks run less often, while automatic list downloads and the watchdog pause. Manual checks remain available. This reduces the app's background requests; it does not change video quality or your provider's billing rules.

<p align="center">
  <img src="assets/themes-en.png" width="820" alt="Themes including Dawn, Dusk, Aurora, Deep, Sakura, Graphite, Mist and Daylight" />
</p>

Download official builds from [GitHub Releases](https://github.com/mqclass/zapret2-gui/releases). Quit the running version from the tray before installing an update. If you find a bug, please [report it in Issues](https://github.com/mqclass/zapret2-gui/issues/new/choose).

## Other platforms

Windows is the primary platform. Linux and macOS builds currently support a smaller set of features.

**Linux** is in development. The `dev` branch includes a GUI and service using `nfqws2` and `nftables`. Changing system DNS and applying split DNS are currently unavailable. There is no stable Linux package yet.

**Android 8.0+**: a separate [closed alpha](docs/android-preview-2026-12-29.md) is in development. Its local VPN uses ByeDPI and HEV rather than the Windows zapret2 engine. No public stable APK is available yet; it is not included in the Windows package.

**macOS 12+** has a separate interface with three `tpws` profiles and a domain list editor. It handles IPv4 TCP on ports 80 and 443. UDP, QUIC, Lua and per-app routing are unavailable.

<details>
<summary><strong>Install or remove a macOS test build</strong></summary>

In [macOS Build](https://github.com/mqclass/zapret2-gui/actions/workflows/macos.yml), look for an available `arm64` build for Apple Silicon or `x86_64` for Intel. Move `zapret2.app` from the `.dmg` to Applications, open it and choose **Install helper**. Approve the macOS Installer prompt, choose a profile and press **Start**.

Closing the window hides it in the menu bar. Launch at login opens the interface. Start traffic handling separately from the app.

To uninstall, disable launch at login and choose **Remove helper**. Wait for Installer to finish, then remove the app. The domain list is stored separately in `~/Library/Application Support/zapret2/lists/domains.txt`.

[Build and test the port](docs/macos-port.md) · [Signing and opening development builds](docs/macos-signing.md)

</details>

## For developers

The UI uses React and TypeScript. Tauri 2 and Rust handle desktop integration and system commands. On Windows, `zapret2.exe` opens the UI, `zapret2-svc.exe` runs the background service and `zapret2-logon.exe` handles startup from a standard account.

<details>
<summary><strong>Preview the UI or build the Windows app</strong></summary>

For the browser demo, install Git and Node.js 22 LTS with npm. The demo uses simulated data and leaves system network settings alone.

```powershell
git clone --branch dev https://github.com/mqclass/zapret2-gui.git
cd zapret2-gui
npm ci
npm run demo
```

For a desktop build, install stable Rust and the [Tauri prerequisites for Windows](https://v2.tauri.app/start/prerequisites/). Stop the demo server and run these commands from the repository root.

```powershell
npm run lint
npm run build
node scripts/check-lua.mjs
cargo test --locked --manifest-path src-tauri/Cargo.toml
powershell -ExecutionPolicy Bypass -File scripts/setup_binaries.ps1
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --bin zapret2-svc
cargo build --release --locked --manifest-path src-tauri/Cargo.toml
```

The desktop frontend builds into `dist/` and the demo into `dist-demo/`. Executables appear in `src-tauri/target/release/`. The [Windows packaging workflow](https://github.com/mqclass/zapret2-gui/blob/dev/.github/workflows/build.yml) renames `zapret2-supervisor.exe` to `zapret2.exe` and includes the engine, lists and runtime files needed to run the app.

For a clean build, the [setup script](https://github.com/mqclass/zapret2-gui/blob/dev/scripts/setup_binaries.ps1) verifies SHA-256 hashes for [zapret2 v1.0.9](https://github.com/bol-van/zapret2/releases/tag/v1.0.9) and [Flowseal 1.10.4](https://github.com/Flowseal/zapret-discord-youtube/releases/tag/1.10.4). Per-app routing uses [our zapret2 fork](https://github.com/mqclass/zapret2). Existing local binaries are not upgraded automatically.

</details>

## Help the project

I maintain zapret2-gui on my own, in my free time. Reports comparing two versions on the same network are particularly useful. [Report a bug](https://github.com/mqclass/zapret2-gui/issues/new/choose) · [Suggest an idea](https://github.com/mqclass/zapret2-gui/discussions/categories/ideas)

All features are free and will stay free. You can [contribute in rubles via CloudTips](https://pay.cloudtips.ru/p/b567c604) (SBP, T-Pay or bank card) to help cover development and server costs. [Other ways to help](SUPPORT.md) include crypto and non-financial contributions.

> **xRocket addresses have changed.** Use the [current addresses](https://github.com/mqclass/zapret2-gui/blob/main/SUPPORT.md) for TRON, Ethereum and Solana. The addresses and QR codes for these networks in version 1.7.0 are outdated.

Thanks to [bol-van](https://github.com/bol-van/zapret2) for the engine, [Flowseal](https://github.com/Flowseal/zapret-discord-youtube) and [kinlay0](https://github.com/kinlay0/zapret2-discord-youtube-strats) for strategies and lists, [valnesfjord](https://github.com/valnesfjord/tg-ws-proxy-rs) for the Telegram bridge and [medvedeff-true](https://github.com/medvedeff-true/Zapret-Gui) for UI ideas.

[MIT license](LICENSE) · [Third-party components and licenses](docs/THIRD_PARTY_NOTICES.md)
