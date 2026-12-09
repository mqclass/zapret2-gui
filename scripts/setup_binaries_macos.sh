#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $(uname -s) != Darwin ]]; then
    printf '%s\n' 'Building macOS tpws requires the Apple SDK and command line tools.' >&2
    exit 1
fi

version=v72.13
checksum=25c74e6c5f48963fa244c2955e76694a07c39447245a0457e2efdc74b3317e68
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --fail --location --silent --show-error --retry 3 \
    "https://github.com/bol-van/zapret/releases/download/$version/zapret-$version.tar.gz" \
    -o "$work/zapret.tar.gz"
(cd "$work" && printf '%s  zapret.tar.gz\n' "$checksum" | shasum -a 256 -c -)
tar -xzf "$work/zapret.tar.gz" -C "$work"
source="$work/zapret-$version"
/usr/bin/make -C "$source/tpws" CC=/usr/bin/clang mac
/usr/bin/lipo "$source/tpws/tpws" -verify_arch arm64 x86_64
install -m 0755 "$source/tpws/tpws" bin/tpws
install -m 0644 "$source/docs/LICENSE.txt" bin/tpws-LICENSE.txt
printf 'Built tpws from zapret %s\n' "$version"
bin/tpws --version
