# Порт zapret2-gui для macOS

## Устройство

Windows и Linux используют прежний GUI, supervisor и протоколы IPC. Контракт `Engine` связывает службы с жизненным циклом движка. Под macOS отдельное окно Tauri использует версионированный Unix-сокет и движок `tpws` из zapret v72.13. Сборка проверяет SHA-256 исходного архива и помещает универсальный `tpws` и его лицензию в пакет помощника. В доступном `pfctl` синтаксис `divert-packet` отклонён. [Документация zapret по BSD и macOS](https://github.com/bol-van/zapret/blob/v72.13/docs/bsd.en.md#macos)

| Компонент | Размещение |
| --- | --- |
| Системная служба | `/Library/LaunchDaemons/com.zapret2gui.helper.plist` |
| Код службы и движка | `/Library/PrivilegedHelperTools/com.zapret2gui/` |
| Сокет и состояние PF | `/private/var/run/zapret2gui/` |
| Системный журнал | `/Library/Logs/zapret2/helper.log` |
| Список доменов | `~/Library/Application Support/zapret2/lists/domains.txt` |
| Автозапуск окна | `~/Library/LaunchAgents/com.zapret2gui.gui.plist` |

Установка и удаление выполняются пакетами через системный Установщик. GUI работает с правами текущего пользователя. Сокет находится в каталоге root и доступен UID текущего пользователя консоли. Служба сверяет UID соединения с владельцем `/dev/console`. Другие процессы этого же пользователя имеют тот же уровень доступа. Клиент передаёт только команды статуса, запуска, остановки и чтения журнала. Параметры движка выбираются из встроенных профилей. Доменные записи валидируются, а исполняемые файлы и пути определяет сама служба.

PF использует существующие точки `anchor "com.apple/*"` и `rdr-anchor "com.apple/*"`. PF направляет подходящие соединения через прокси, а `tpws` применяет профиль только к доменам из списка. Помощник управляет дочерним anchor `com.apple/com.zapret2gui` и своей ссылкой включения PF. Исходящие соединения root-процесса `tpws` исключены из правила маршрутизации. Удаление anchor останавливает перехват новых соединений. Уже установленные перенаправленные соединения могут оборваться и открыться заново. После завершения процесса `tpws` служба очищает anchor и делает до трёх попыток перезапуска. После аварии помощника новый процесс launchd удаляет оставшиеся правила и освобождает записанную ссылку включения. Движок после перезапуска помощника или входа пользователя ожидает команды запуска. [PF в zapret](https://github.com/bol-van/zapret/blob/v72.13/common/pf.sh)

## Профили и ограничения

| Профиль GUI | Аргументы `tpws` | Соответствие |
| --- | --- | --- |
| TCP split | `--split-pos=1,midsld` | Разбиение TCP, близкое по назначению к `multisplit` |
| TLS disorder | `--split-pos=1,midsld --disorder=tls` | Доставка фрагментов TLS в изменённом порядке |
| TLS record split | `--split-pos=1,midsld --tlsrec=midsld` | Разделение TLS ClientHello на две записи |

Профили WinDivert/winws с поддельными пакетами, наложением TCP sequence, модификацией IP-заголовков или Lua недоступны. Перехват ограничен IPv4 TCP 80/443 текущего пользователя консоли. Поддержка IPv6, UDP/QUIC, игровых портов, разделения по приложениям, изменения DNS и автоимпорта `.bat` отсутствует. Если VPN меняет главное правило PF или маршрут, результат нужно проверять в данной конфигурации. Не все серверы принимают разделённый на записи ClientHello.

В списке разрешены ASCII-имена доменов и punycode, по одному на строку. Префикс `^` ограничивает совпадение точным именем. «Обновить» заменяет список на актуальные `list-google.txt` и `list-general.txt` из источника проекта. «Сбросить» возвращает копии из репозитория. Повторное применение профиля перечитывает сохранённый список.

## Сборка и автоматические проверки

Окно «Поддержать проект» открывает CloudTips и страницы репозитория во внешнем браузере через `tauri-plugin-opener`. Разрешение `support-macos` действует только для окна `main` на macOS и перечисленных адресов; доступ к файлам не выдаётся. Сборка интерфейса проверяет наличие разрешения CloudTips для каждой платформы вместе со ссылками и QR-кодами. На тестовом Mac отдельно проверьте открытие CloudTips и трёх ссылок вкладки бесплатной поддержки; выполнять платёж для проверки не нужно.

На Mac с Xcode Command Line Tools, Node.js и Rust запустите команды из корня репозитория.

```sh
npm ci
npm run lint
npm exec -- tsc --noEmit
npm run build
rustup target add aarch64-apple-darwin x86_64-apple-darwin

for target in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo check --locked --manifest-path src-tauri/Cargo.toml --target "$target"
  cargo clippy --locked --manifest-path src-tauri/Cargo.toml --target "$target" --all-targets -- -D warnings
  cargo test --locked --manifest-path src-tauri/Cargo.toml --target "$target"
  CI=true npm run tauri build -- --target "$target"
done
cargo fmt --manifest-path src-tauri/Cargo.toml --check
```

Запуск тестов противоположной архитектуры требует совместимой машины. На Apple Silicon тестовые x86_64-бинарники запускаются через Rosetta. Отдельный тест прогоняет сгенерированный anchor через `pfctl -nf` без изменения активных правил.

```sh
target=aarch64-apple-darwin # x86_64-apple-darwin для Intel
bundle="src-tauri/target/$target/release/bundle"
app="$bundle/macos/zapret2.app"
exe=$(/usr/libexec/PlistBuddy -c 'Print CFBundleExecutable' "$app/Contents/Info.plist")
lipo -info "$app/Contents/MacOS/$exe"
codesign -dv "$app"
codesign --verify --deep --strict "$app"
otool -L "$app/Contents/MacOS/$exe"
hdiutil verify "$bundle/dmg/"*.dmg
lipo -info bin/tpws
otool -L bin/tpws
bin/tpws --version
bin/tpws --help # upstream печатает справку и возвращает код 1
open "$app"
```

## Проверка с правами администратора

Проводите проверку в сеансе обычного пользователя на тестовом Mac. Перед запуском сохраните состояние сети и PF.

```sh
mkdir -p /tmp/zapret2gui-check
sudo pfctl -s info > /tmp/zapret2gui-check/pf-info.before
sudo pfctl -sr > /tmp/zapret2gui-check/pf-rules.before

probe_zapret2() {
  for url in https://www.youtube.com https://discord.com https://example.com; do
    curl -4I -sS --noproxy '*' --max-time 15 -o /dev/null \
      -w '%{http_code} %{time_total}s %{url_effective}\n' "$url"
  done
}
probe_zapret2 | tee /tmp/zapret2gui-check/curl.before
```

1. Перенесите приложение в «Программы» и установите помощник из окна, подтвердив запрос Установщика. Проверьте, что GUI получил версию службы и что `sudo launchctl print system/com.zapret2gui.helper` показывает запущенный сервис. Проверьте отказ для другого пользователя командой `sudo -u nobody /usr/bin/nc -U /private/var/run/zapret2gui/control.sock </dev/null`.
2. Выберите TCP split и нажмите «Запустить». Проверьте anchor, счётчики правил, процесс и запросы.

   ```sh
   sudo pfctl -a com.apple/com.zapret2gui -vvs rules
   sudo pfctl -a com.apple/com.zapret2gui -s nat
   sudo ps -p "$(sudo cat /private/var/run/zapret2gui/tpws.pid)" -o pid,user,command
   probe_zapret2 | tee /tmp/zapret2gui-check/curl.during
   sudo pfctl -a com.apple/com.zapret2gui -vvs rules
   ```

   Сверьте счётчики до и после. Равные ответы HTTP до и после включения на сети без блокировки подтверждают доступность, а прирост счётчиков и запись `tpws` позволяют подтвердить прохождение через прокси. Проверьте результат на сети с воспроизводимой блокировкой отдельно.

3. Переключите профили, измените и сохраните список, примените тот же профиль повторно. Проверьте загрузку актуального списка и восстановление встроенного. Проверьте закрытие окна, повторное открытие из строки меню и выход через **Quit zapret2**.
4. При активном движке выполните `sudo kill -KILL "$(sudo cat /private/var/run/zapret2gui/tpws.pid)"`. Дождитесь нового PID и проверьте запись о перезапуске в журнале. Затем выполните `sudo launchctl kill SIGKILL system/com.zapret2gui.helper` и дождитесь перезапуска. Anchor должен очиститься. Запустите профиль заново из GUI.
5. Остановите движок из интерфейса и проверьте результат.

   ```sh
   sudo pfctl -a com.apple/com.zapret2gui -s rules
   sudo pfctl -a com.apple/com.zapret2gui -s nat
   test ! -e /private/var/run/zapret2gui/tpws.pid
   sudo pfctl -s info > /tmp/zapret2gui-check/pf-info.after
   sudo pfctl -sr > /tmp/zapret2gui-check/pf-rules.after
   diff -u /tmp/zapret2gui-check/pf-rules.{before,after}
   probe_zapret2 | tee /tmp/zapret2gui-check/curl.after
   ```

   Правила и трансляции anchor должны быть пустыми. Сравните строку `Status:` в файлах `pf-info`. Счётчики PF продолжают изменяться.
6. Включите запуск при входе и проверьте `plutil -lint "$HOME/Library/LaunchAgents/com.zapret2gui.gui.plist"`. Перезагрузите Mac, убедитесь, что значок появился в строке меню, а движок ожидает запуска. Проверьте сон и пробуждение, смену интерфейса и VPN. Для каждой конфигурации выполните `scutil --nwi`, повторите запросы до и после включения движка и проверьте счётчики PF.
7. Отключите запуск при входе и удалите помощник через GUI или пакетом командой `sudo installer -pkg "/Applications/zapret2.app/Contents/Resources/macos-packages/Remove Helper.pkg" -target /`. Проверьте пути и anchor.

   ```sh
   ! sudo launchctl print system/com.zapret2gui.helper
   test ! -e /Library/LaunchDaemons/com.zapret2gui.helper.plist
   test ! -e /Library/PrivilegedHelperTools/com.zapret2gui
   test ! -e /private/var/run/zapret2gui
   test ! -e /Library/Logs/zapret2
   test ! -e "$HOME/Library/LaunchAgents/com.zapret2gui.gui.plist"
   sudo pfctl -a com.apple/com.zapret2gui -s nat
   ```

   Удалите приложение через Finder. Если список больше не нужен, удалите `~/Library/Application Support/zapret2/lists/domains.txt` и опустевшие каталоги.
