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
# The login entry as Lith writes it, for the program at $1, already quoted.
login_entry() {
    printf '[Desktop Entry]\nComment=Save instant replay clips\nExec="%s" --background\n' "$1" >"$entry"
}
uninstall() {
    XDG_CONFIG_HOME="$tmp/config" DESTDIR="$1" PREFIX="$2" sh "$bundle/packaging/uninstall.sh"
}
login_entry /usr/bin/lith-client
uninstall "$tmp/dest" /usr
[ -f "$entry" ] || { echo "A staged uninstall removed the user's login entry" >&2; exit 1; }
# A folder whose name needs the quoting.
prefix="$tmp/my \$apps"
login_entry "$tmp/my \\\\\$apps/bin/lith-client"
DESTDIR= PREFIX="$prefix" sh "$bundle/packaging/install.sh"
uninstall "" "$prefix"
[ ! -e "$entry" ] || { echo "Uninstall left the login entry behind" >&2; exit 1; }
login_entry /opt/another/lith-client
uninstall "" "$prefix"
[ -f "$entry" ] || { echo "Uninstall removed the entry of another Lith" >&2; exit 1; }
[ -f "$tmp/dest/usr/share/lith/clips/keep" ]
[ -f "$tmp/dest/usr/share/lith/settings/keep" ]
[ ! -e "$tmp/dest/usr/bin/lith-client" ]
echo 'Linux archive install and uninstall passed.'
