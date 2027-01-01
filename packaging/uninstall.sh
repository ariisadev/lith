#!/bin/sh
set -eu
prefix=${PREFIX:-"$HOME/.local"}
root=${DESTDIR:-}${prefix}
# "Open at login" in Lith's settings writes this file. Only the entry that starts the program being
# removed goes, and it is looked up while that program is still there to compare with.
entry=
if [ -z "${DESTDIR:-}" ]; then
    config=${XDG_CONFIG_HOME:-}
    case $config in /*) ;; *) config=$HOME/.config ;; esac
    entry=$config/autostart/org.lith.Client.desktop
fi
if [ -f "$entry" ]; then
    # Undo the two rounds of quoting that Lith writes the program's path with.
    program=$(sed -n 's/^Exec="\(.*\)" --background$/\1/p' "$entry" 2>/dev/null |
        sed -e 's/\\\(.\)/\1/g' -e 's/\\\(.\)/\1/g' -e 's/%%/%/g')
    grep -qx 'Comment=Save instant replay clips' "$entry" 2>/dev/null &&
        { [ "$program" = "$root/bin/lith-client" ] || [ "$program" -ef "$root/bin/lith-client" ]; } ||
        entry=
else
    entry=
fi

rm -f "$root/bin/lith-client" \
    "$root/share/applications/org.lith.Client.desktop" \
    "$root/share/icons/hicolor/"*/apps/org.lith.Client.svg \
    "$root/share/icons/hicolor/"*/apps/org.lith.Client.png \
    "$root/share/icons/hicolor/symbolic/apps/org.lith.Client"*-symbolic.svg \
    "$root/share/licenses/lith/LICENSE" \
    "$root/share/licenses/lith/THIRD-PARTY-LICENSES.txt" \
    "$root/share/licenses/lith/Rubik-OFL.txt"
[ -z "$entry" ] || rm -f "$entry"
