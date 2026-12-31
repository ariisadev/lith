#!/bin/sh
# Make the installer from the Windows ZIP, so that both hold the same files. Needs makensis (the
# nsis package) and unzip: package-windows-installer.sh [lith-windows-x64.zip [output.exe]]
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
archive=${1:-"$root/target/lith-windows-x64.zip"}
output=$(realpath -m "${2:-"$root/target/lith-windows-x64-setup.exe"}")
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/crates/client/Cargo.toml" | head -n 1)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
# The archive was written on Windows, which unzip only mentions.
unzip -q "$archive" -d "$tmp" || [ $? -eq 1 ]
[ -f "$tmp/Lith/lith-client.exe" ] || { echo "No Lith in $archive" >&2; exit 1; }
(
    cd "$tmp/Lith"
    find . -type f | sed 's|^\./||; s|/|\\|g; s|.*|Delete "$INSTDIR\\&"|'
    find . -mindepth 1 -depth -type d | sed 's|^\./||; s|/|\\|g; s|.*|RMDir "$INSTDIR\\&"|'
) > "$tmp/remove.nsh"
makensis -V2 -WX \
    "-DVERSION=$version" "-DFILE_VERSION=${version%%-*}.0" "-DFILES=$tmp/Lith" \
    "-DKILOBYTES=$(du -sk "$tmp/Lith" | cut -f1)" "-DREMOVE=$tmp/remove.nsh" \
    "-DICON=$root/crates/client/assets/brand/lith.ico" "-DOUTPUT=$output" \
    "$root/packaging/windows-installer.nsi"
ls -l "$output"
