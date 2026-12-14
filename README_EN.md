<p align="center">
  <img src="assets/logo.png" width="96" height="96" alt="zapret2" />
</p>

# zapret2-gui

<p align="center">
  <a href="https://github.com/mqclass/zapret2-gui/releases/latest"><img src="https://img.shields.io/github/v/release/mqclass/zapret2-gui?style=flat&color=brightgreen&label=Latest%20Release" alt="Latest Release" /></a>
  <a href="https://github.com/mqclass/zapret2-gui/releases"><img src="https://img.shields.io/github/downloads/mqclass/zapret2-gui/total?style=flat&color=blue&label=Downloads" alt="Downloads" /></a>
  <a href="https://github.com/mqclass/zapret2-gui/stargazers"><img src="https://img.shields.io/github/stars/mqclass/zapret2-gui?style=flat&color=yellow&label=Stars" alt="Stars" /></a>
</p>

A program for a free internet: no blocks, no throttling, and nobody else deciding what you may watch or read. YouTube, Discord and blocked sites open again, and the whole internet works the way it should. No VPN and no servers abroad: the bypass runs entirely on your own computer.

It exists out of plain frustration. The free internet was quietly turning into a list of approved sites, and there were no decent tools against that: some look like an airplane cockpit, others die the moment the provider tightens the blocks, and the rest make you dig through forums just to turn on YouTube. Here, instead, you get a window with a single "Enable bypass" button and human words instead of technical jargon. If you don't know what DPI is, you don't need to: the program is built so that anyone can figure it out.

Under the hood is the [zapret2](https://github.com/bol-van/zapret2) engine by bol-van, which fools DPI, the provider's system that inspects traffic and cuts connections to banned sites. The program archive weighs 17 megabytes, small enough to forward to a friend right in a messenger.

[Download the stable release](https://github.com/mqclass/zapret2-gui/releases/latest) · [First launch and connection check](#how-to-use-it) · [Русский](README.md)

<p align="center">
  <img src="assets/screenshot.png" width="860" alt="zapret2-gui main window" />
</p>

> **A word about fakes.** The program is distributed only here, on GitHub, and project news is published only in the official Telegram channel [«Незапретка»](https://t.me/zapret2_gui). The project has no YouTube pages and no mirrors on file-sharing sites. If zapret2-gui is offered to you anywhere else, that is not us, and anything could be inside.

## Features

Everything on this list is already in the current version.

- **One-click start.** The "Enable bypass" button and a wizard that asks "What do you want to unblock?": YouTube, Discord, or everything at once. From there the program works out on its own how to get around your provider.
- **It repairs itself when the provider tightens the blocks.** A familiar story: yesterday everything opened, today YouTube is dead. Auto-tuning runs through the ready-made strategies (there are more than a dozen) and keeps the one that works right now. A separate watchdog keeps an eye on the bypass in the background and runs the same tuning when quality degrades, without you lifting a finger.
- **Three bypass modes.** Full: bypass for everything. Strict: only YouTube and Discord, while games, banks, government services and torrents go direct, as if there were no bypass at all. Gaming: full plus the ports of games and voice chats, so lobbies and voice work. The modes apply to Flowseal strategies and Lua presets; they do not extend to the flagship strategy or to custom configs.
- **Per-app split tunneling.** You can send only selected programs through the bypass, say Discord and a browser, and leave everything else direct. Or the other way round: everything through the bypass except the selected ones.
- **Telegram without a VPN.** Open Telegram (`Ctrl+4`), enable the built-in bridge and click “Open in Telegram”. The connection check tells you whether a Telegram server responded. To connect a phone, enable LAN access and scan the QR code.
- **Your own DNS in one click.** Cloudflare, Google, Quad9 and others instead of the provider's, plus a split mode: one DNS for blocked domains, another for the rest. The same screen has a YouTube speed test right in the program, so you can see that the bypass is not throttling your video.
- **Diagnostics in one button.** The "Doctor" checks the network, finds conflicts with other bypass tools (GoodbyeDPI and the like), tidies up stuck processes and resets the site addresses the system has memorized (the DNS cache).
- **It doesn't die with the window.** When you close it, the program folds into the tray, and a separate background service keeps the bypass running. Close the window through Task Manager and the bypass carries on. Stop the service, and it leaves no stuck drivers and no broken internet behind: stuck drivers and a dead network after shutdown are the eternal disease of tools like this, here the service cleans up after itself.
- **Starts with Windows.** On your own administrator account, zapret2 starts automatically in the tray. For a standard account, Windows requests administrator approval at each sign-in. Cancelling the prompt skips that launch.
- **Your own sites and configs.** A site you need still won't open? Add its domain to the list right from the window. Other people's configs are imported from .bat files, and there is a [config guide](CONFIG_GUIDE.md).
- **Interface in three languages:** Russian, English, Ukrainian.

## How to use it

You need Windows 10 or 11, 64-bit.

1. Download `zapret2-v<version>-windows-x64.zip` from the [stable release](https://github.com/mqclass/zapret2-gui/releases/latest) and extract the entire archive.
2. Run `zapret2.exe` from the extracted folder and approve the administrator prompt for the driver.
3. Choose a goal such as YouTube on the dashboard or click the round start button to run the selected preset. Click it again to stop.
4. Click “Check now”. Then play a YouTube video and skip ahead or check two-way audio in a Discord voice channel. A website response alone cannot confirm either of these.

**If you still have trouble**, click “Pick automatically” on the dashboard and repeat the same steps. After restarting, repeat the check on the same network with the same preset.

In the `dev` build, expand a service card and click “Prepare feedback”. Select your manual result and copy the text into an [issue](https://github.com/mqclass/zapret2-gui/issues/new/choose). It excludes IP addresses, custom profile names and logs. Nothing is sent automatically.

### Custom Telegram routes

Stop the bridge and enter up to eight domains of existing Workers compatible with tg-ws-proxy. Use one domain per line, without paths or ports. Cloudflare mode tries your Workers first. Direct mode ignores saved Workers.

By default, media follows the same route as messages. You can send media directly or try a Worker first and fall back to a direct connection. Click “Save routes” and start the bridge again.

## What is responsible for what

- `zapret2.exe` is the program window: settings, strategies, diagnostics.
- `zapret2-svc.exe` is the background service. It keeps the bypass on while the window is closed and makes sure the network stays clean after shutdown.
- `zapret2-logon.exe` opens the Windows approval prompt at sign-in for standard accounts. Keep it alongside `zapret2.exe` in a folder both users can access. Only Windows receives the administrator password.
- `winws2.exe` / `winws.exe` are the bypass engine by bol-van. It is the one that processes the traffic.
- Strategies and domain lists are the ready-made bypass recipes: Flowseal presets and zapret2 Lua presets, plus the lists of which sites to send through the bypass.
- `WinDivert` is the traffic interception driver. That is why the program needs administrator rights. The hidden-driver (Monkey) mode builds its renamed DLL from the WinDivert sources; see [docs/THIRD_PARTY_NOTICES.md](docs/THIRD_PARTY_NOTICES.md).

## Building from source

You need Node.js 18+, stable Rust and Tauri CLI v2.

```powershell
git clone https://github.com/mqclass/zapret2-gui.git
cd zapret2-gui
npm install
powershell -ExecutionPolicy Bypass -File scripts/setup_binaries.ps1
npm run build
cd src-tauri
cargo build --release
```

The finished file: `src-tauri/target/release/zapret2-supervisor.exe`.

To preview the UI in a browser after `npm install`, run `npm run dev` or use `npm run demo` for an optimized build. The browser uses simulated data. The demo builds into `dist-demo/`, separate from the desktop app's `dist/`.

## Where the binaries come from

For clean Windows builds, `setup_binaries.ps1` downloads [zapret2 v1.0.9](https://github.com/bol-van/zapret2/releases/tag/v1.0.9) and the legacy `winws.exe` and data from [zapret-discord-youtube 1.10.4](https://github.com/Flowseal/zapret-discord-youtube/releases/tag/1.10.4). It checks the SHA256 of each archive and stops the build on mismatch. The per-app split engine `winws2-split.exe` is built from [our fork of zapret2](https://github.com/mqclass/zapret2). Its URL and checksum are pinned in the same script. Existing local binaries are not automatically upgraded.

## Linux

The Linux version is already written and lives in the dev branch: the same interface and service, the nfqws2 engine, traffic capture through nftables. The service and the engine are checked by automated tests and a live run on the build server, but on a home computer with an ordinary desktop nobody has put this version through its paces yet. That is why there are no Linux releases, and they will appear only after such a shakedown.

## macOS

The macOS port targets macOS 12 and later. Choose the `arm64` artifact for Apple Silicon or `x86_64` for Intel from the **macOS Build** workflow. Move `zapret2.app` from the disk image to Applications, open it, and choose **Install helper**. macOS Installer requests administrator authorization. When the helper is ready, select a strategy and press **Start**.

The helper handles IPv4 TCP on ports 80 and 443 for the signed-in console user. The app offers three `tpws` strategies and a domain list editor. WinDivert, Lua, UDP/QUIC, and per-app routing are unavailable. Closing the window hides it in the menu bar. Launch at login starts the menu bar app. Start traffic handling from the app when needed.

To uninstall, disable launch at login, choose **Remove helper**, and complete the system installer. Then remove `zapret2.app`. The user domain list lives at `~/Library/Application Support/zapret2/lists/domains.txt` and can be removed separately.

[Build and test the port](docs/macos-port.md) · [Signing and opening development builds](docs/macos-signing.md)

## Found a bug?

This program is made by one person, and one person cannot test it on every provider and every computer. Bug reports genuinely help: they are what makes the program better. If something does not work, [open an issue](https://github.com/mqclass/zapret2-gui/issues/new/choose): a short form there will suggest what to write. The most useful things to include are the program version, your internet provider, and the check result for the site that does not open — it is collected on the Diagnostics tab.

## Support the project

[Support zapret2-gui](SUPPORT.md) to help cover testing, servers and new features. Contributions are voluntary and all app features are free.

## Thanks

- [bol-van](https://github.com/bol-van/zapret2) for the zapret2 engine and the DPI bypass method itself.
- [Flowseal](https://github.com/Flowseal/zapret-discord-youtube) for the strategies and domain lists.
- [kinlay0](https://github.com/kinlay0/zapret2-discord-youtube-strats) for 26 community strategies, including the CIRCULAR presets.
- [medvedeff-true](https://github.com/medvedeff-true/Zapret-Gui) for interface ideas.

## License

MIT, see [LICENSE](LICENSE).
