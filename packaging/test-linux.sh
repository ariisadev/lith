#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
archive=${1:-"$root/target/lith-linux-$(uname -m).tar.gz"}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
mkdir "$tmp/unpacked" "$tmp/dest"
tar -xzf "$archive" -C "$tmp/unpacked"
bundle="$tmp/unpacked/lith"
for file in target/release/lith-client packaging/lith.desktop packaging/install.sh \
    packaging/uninstall.sh LICENSE target/THIRD-PARTY-LICENSES.txt crates/client/assets/fonts/OFL.txt; do
    [ -f "$bundle/$file" ] || { echo "Archive is missing $file" >&2; exit 1; }
done
grep -q '^Exec=lith-client$' "$bundle/packaging/lith.desktop"
grep -q '^Icon=video-display$' "$bundle/packaging/lith.desktop"
mkdir -p "$tmp/dest/usr/share/lith/clips" "$tmp/dest/usr/share/lith/settings"
touch "$tmp/dest/usr/share/lith/clips/keep" "$tmp/dest/usr/share/lith/settings/keep"
DESTDIR="$tmp/dest" PREFIX=/usr sh "$bundle/packaging/install.sh"
for file in bin/lith-client share/applications/org.lith.Client.desktop \
    share/licenses/lith/LICENSE share/licenses/lith/THIRD-PARTY-LICENSES.txt \
    share/licenses/lith/Rubik-OFL.txt; do
    [ -f "$tmp/dest/usr/$file" ] || { echo "Install is missing $file" >&2; exit 1; }
done
entry="$tmp/config/autostart/org.lith.Client.desktop"
mkdir -p "$tmp/config/autostart"
echo 'Comment=Save instant replay clips' >"$entry"
XDG_CONFIG_HOME="$tmp/config" DESTDIR="$tmp/dest" PREFIX=/usr sh "$bundle/packaging/uninstall.sh"
[ -f "$entry" ] || { echo "A staged uninstall removed the user's login entry" >&2; exit 1; }
XDG_CONFIG_HOME="$tmp/config" DESTDIR= PREFIX="$tmp/prefix" sh "$bundle/packaging/uninstall.sh"
[ ! -e "$entry" ] || { echo "Uninstall left the login entry behind" >&2; exit 1; }
echo 'Comment=Someone else' >"$entry"
XDG_CONFIG_HOME="$tmp/config" DESTDIR= PREFIX="$tmp/prefix" sh "$bundle/packaging/uninstall.sh"
[ -f "$entry" ] || { echo "Uninstall removed a file that is not Lith's" >&2; exit 1; }
[ -f "$tmp/dest/usr/share/lith/clips/keep" ]
[ -f "$tmp/dest/usr/share/lith/settings/keep" ]
[ ! -e "$tmp/dest/usr/bin/lith-client" ]
echo 'Linux archive install and uninstall passed.'
