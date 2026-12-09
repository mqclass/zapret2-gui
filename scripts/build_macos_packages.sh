#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $(uname -s) != Darwin ]]; then
    printf '%s\n' 'Building the helper packages requires macOS.' >&2
    exit 1
fi

target=${1:-${TAURI_ENV_TARGET_TRIPLE:-$(rustc --print host-tuple)}}
case "$target" in
    aarch64-apple-darwin) architecture=arm64 ;;
    x86_64-apple-darwin) architecture=x86_64 ;;
    *) printf 'Unsupported macOS target: %s\n' "$target" >&2; exit 1 ;;
esac

version=$(node -p 'require("./src-tauri/tauri.conf.json").version.split("-")[0].split("+")[0]')
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    printf 'Invalid installer version: %s\n' "$version" >&2
    exit 1
fi
export MACOSX_DEPLOYMENT_TARGET
MACOSX_DEPLOYMENT_TARGET=$(node -p 'require("./src-tauri/tauri.macos.conf.json").bundle.macOS.minimumSystemVersion')

application_identity=${APPLE_SIGNING_IDENTITY:--}
installer_identity=${APPLE_INSTALLER_SIGNING_IDENTITY:-}
notary_profile=${ZAPRET2_NOTARY_PROFILE:-}
if [[ -n "$installer_identity" && "$application_identity" = - ]] ||
    [[ -z "$installer_identity" && -n "$notary_profile" ]]; then
    printf '%s\n' 'Supply both Developer ID identities when notarizing the helper packages.' >&2
    exit 1
fi

scripts_dir=packaging/macos
helper_id=com.zapret2gui.helper
helper_dir=/Library/PrivilegedHelperTools/com.zapret2gui
destination=src-tauri/macos-packages
manifest=src-tauri/Cargo.toml

./scripts/setup_binaries_macos.sh
target_dir=$(cargo metadata --locked --manifest-path "$manifest" --no-deps --format-version 1 |
    node -e 'console.log(JSON.parse(require("node:fs").readFileSync(0, "utf8")).target_directory)')
cargo build --locked --manifest-path "$manifest" --target "$target" --release --bin zapret2-svc
helper_binary="$target_dir/$target/release/zapret2-svc"
/usr/bin/lipo "$helper_binary" -verify_arch "$architecture"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/payload" "$work/install-scripts" "$work/remove-scripts" "$destination"
/usr/bin/install -m 0755 "$helper_binary" "$work/payload/zapret2-svc"
/usr/bin/install -m 0755 bin/tpws "$work/payload/tpws"
/usr/bin/install -m 0644 bin/tpws-LICENSE.txt "$work/payload/tpws-LICENSE.txt"
/usr/bin/install -m 0755 "$scripts_dir/install-preinstall" "$work/install-scripts/preinstall"
/usr/bin/install -m 0755 "$scripts_dir/install-postinstall" "$work/install-scripts/postinstall"
/usr/bin/install -m 0755 "$scripts_dir/remove-postinstall" "$work/remove-scripts/postinstall"
/usr/bin/install -m 0644 "$scripts_dir/common.sh" "$work/install-scripts/common.sh"
/usr/bin/install -m 0644 "$scripts_dir/common.sh" "$work/remove-scripts/common.sh"
/usr/bin/install -m 0644 "$scripts_dir/$helper_id.plist" "$work/install-scripts/$helper_id.plist"

sign_args=(--force --sign "$application_identity")
if [[ "$application_identity" != - ]]; then
    sign_args+=(--options runtime --timestamp)
fi
/usr/bin/codesign "${sign_args[@]}" --identifier "$helper_id" "$work/payload/zapret2-svc"
/usr/bin/codesign "${sign_args[@]}" --identifier com.zapret2gui.tpws "$work/payload/tpws"
/usr/bin/codesign --verify --strict "$work/payload/zapret2-svc" "$work/payload/tpws"

/usr/bin/pkgbuild --root "$work/payload" --scripts "$work/install-scripts" \
    --identifier "$helper_id" --version "$version" --install-location "$helper_dir" \
    --ownership recommended "$work/install.pkg"
/usr/bin/pkgbuild --nopayload --scripts "$work/remove-scripts" \
    --identifier "$helper_id.remove" --version "$version" "$work/remove.pkg"

build_product() {
    local component="$1" identifier="$2" title="$3" architectures="$4" product="$5"
    cat > "$work/Distribution" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
    <title>$title</title>
    <options customize="never" hostArchitectures="$architectures"/>
    <domains enable_anywhere="false" enable_currentUserHome="false" enable_localSystem="true"/>
    <choices-outline><line choice="helper"/></choices-outline>
    <choice id="helper" visible="false"><pkg-ref id="$identifier"/></choice>
    <pkg-ref id="$identifier" version="$version" auth="root">$component</pkg-ref>
</installer-gui-script>
EOF
    local product_args=(--distribution "$work/Distribution" --package-path "$work")
    if [[ -n "$installer_identity" ]]; then
        product_args+=(--sign "$installer_identity" --timestamp)
    fi
    /usr/bin/productbuild "${product_args[@]}" "$work/$product"
    if [[ -n "$notary_profile" ]]; then
        local result
        result=$(/usr/bin/xcrun notarytool submit "$work/$product" --keychain-profile "$notary_profile" \
            --wait --output-format json)
        printf '%s\n' "$result"
        [[ $(printf '%s\n' "$result" | /usr/bin/plutil -extract status raw -o - -) = Accepted ]]
        /usr/bin/xcrun stapler staple "$work/$product"
    fi
}

build_product install.pkg "$helper_id" 'Install zapret2 Helper' "$architecture" 'Install Helper.pkg'
build_product remove.pkg "$helper_id.remove" 'Remove zapret2 Helper' 'arm64,x86_64' 'Remove Helper.pkg'
/bin/mv -f "$work/Install Helper.pkg" "$work/Remove Helper.pkg" "$destination/"
