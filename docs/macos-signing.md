# Сборка, подпись и нотаризация macOS

Собирайте на macOS с установленными Command Line Tools, Node.js и стабильным Rust. Для Apple Silicon укажите `aarch64-apple-darwin`, для Intel — `x86_64-apple-darwin`. Команда сборки проверяет SHA-256 закреплённого архива zapret и собирает универсальный `tpws`, затем создаёт два пакета Installer и включает их в приложение. Собирайте архитектуры последовательно в одном каталоге проекта или используйте отдельный checkout для каждой.

```bash
npm ci
rustup target add aarch64-apple-darwin x86_64-apple-darwin
CI=true npm run tauri build -- --target aarch64-apple-darwin
CI=true npm run tauri build -- --target x86_64-apple-darwin
```

Приложение `zapret2.app` и образ `.dmg` находятся соответственно в подкаталогах `macos` и `dmg` каталога `src-tauri/target/<target>/release/bundle/`. `CI=true` отключает оформление окна образа через Finder. Пакеты `Install Helper.pkg` и `Remove Helper.pkg` находятся внутри `zapret2.app/Contents/Resources/macos-packages/`.

## Сборка для разработки

По умолчанию приложение и исполняемые файлы получают подпись ad hoc. Пакеты Installer собираются без подписи Developer ID. Если macOS блокирует вашу собственную сборку, откройте её один раз, затем воспользуйтесь кнопкой **Всё равно открыть** в **Системных настройках → Конфиденциальность и безопасность**. Для пакета Installer может потребоваться отдельное подтверждение. [Инструкция Apple по Gatekeeper](https://support.apple.com/en-us/102445)

## Публикуемая сборка

Установите сертификаты **Developer ID Application** и **Developer ID Installer** с их закрытыми ключами в доступную при сборке связку ключей. Первый применяется к приложению, Rust helper и `tpws`, второй — к обоим пакетам Installer. Hardened Runtime включён. Для этих операций используются стандартные права подписанного приложения, отдельные entitlements в проекте отсутствуют. [Документация Tauri по подписи](https://v2.tauri.app/distribute/sign/macos/)

Пример с ключом App Store Connect API. Значения `APPLE_API_KEY`, `APPLE_API_ISSUER` и `APPLE_API_KEY_PATH` берите из окружения сборки или хранилища секретов. `APPLE_API_KEY_PATH` указывает на файл закрытого ключа, доступный только пользователю сборки.

```bash
export APPLE_SIGNING_IDENTITY='Developer ID Application: Organization (TEAMID)'
export APPLE_INSTALLER_SIGNING_IDENTITY='Developer ID Installer: Organization (TEAMID)'
export ZAPRET2_NOTARY_PROFILE='zapret2-notary'
xcrun notarytool store-credentials "$ZAPRET2_NOTARY_PROFILE" \
  --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER"

target=aarch64-apple-darwin
CI=true npm run tauri build -- --target "$target"
```

Скрипт сборки отправляет оба пакета Installer на нотаризацию и прикрепляет к ним билеты до упаковки приложения. Tauri подписывает и отправляет приложение на нотаризацию, используя переменные `APPLE_API_*` из окружения. Для распространяемого образа отправьте итоговый `.dmg` отдельно. [Руководство Apple по notarytool](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)

```bash
bundle="src-tauri/target/$target/release/bundle"
app="$bundle/macos/zapret2.app"
packages="$app/Contents/Resources/macos-packages"

codesign --verify --deep --strict --verbose=2 "$app"
spctl --assess --type execute --verbose=4 "$app"
pkgutil --check-signature "$packages/Install Helper.pkg"
pkgutil --check-signature "$packages/Remove Helper.pkg"
xcrun stapler validate "$app"
xcrun stapler validate "$packages/Install Helper.pkg"
xcrun stapler validate "$packages/Remove Helper.pkg"

# Значение dmg выбирайте среди файлов "$bundle/dmg/"*.dmg.
dmg="$bundle/dmg/<имя-образа>.dmg"
xcrun notarytool submit "$dmg" --keychain-profile "$ZAPRET2_NOTARY_PROFILE" --wait
# После получения статуса Accepted
xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
```

Повторите для `x86_64-apple-darwin`. GitHub Actions сохраняет артефакты обоих таргетов как сборки для разработки. При настройке публичного релиза импортируйте обе идентичности в связку CI до запуска npm и настройте переменные из секретов окружения релиза.
