#!/bin/sh
set -eu
prefix=${PREFIX:-"$HOME/.local"}
root=${DESTDIR:-}${prefix}
rm -f "$root/bin/lith-client" \
    "$root/share/applications/org.lith.Client.desktop" \
    "$root/share/licenses/lith/LICENSE" \
    "$root/share/licenses/lith/THIRD-PARTY-LICENSES.txt" \
    "$root/share/licenses/lith/Rubik-OFL.txt"

# A packager's staging directory holds nothing of the user who builds the package.
[ -z "${DESTDIR:-}" ] || exit 0
# "Open at login" in Lith's settings writes this file. Another program's file of that name stays.
config=${XDG_CONFIG_HOME:-}
case $config in /*) ;; *) config=$HOME/.config ;; esac
entry=$config/autostart/org.lith.Client.desktop
if [ -f "$entry" ] && grep -qx 'Comment=Save instant replay clips' "$entry"; then
    rm -f "$entry"
fi
