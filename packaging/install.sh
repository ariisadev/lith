#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
prefix=${PREFIX:-"$HOME/.local"}
install -Dm755 target/release/lith-client "${DESTDIR:-}${prefix}/bin/lith-client"
install -Dm644 packaging/lith.desktop "${DESTDIR:-}${prefix}/share/applications/org.lith.Client.desktop"
icons="${DESTDIR:-}${prefix}/share/icons/hicolor"
brand=crates/client/assets/brand
install -Dm644 $brand/lith-mark.svg "$icons/scalable/apps/org.lith.Client.svg"
for size in 16 22 24 32 48 64 128 256 512; do
    install -Dm644 $brand/png/$size.png "$icons/${size}x$size/apps/org.lith.Client.png"
done
# The tray icon, which desktops draw in the colour of their panel.
for state in "" -live -problem; do
    install -Dm644 $brand/tray$state.svg "$icons/symbolic/apps/org.lith.Client$state-symbolic.svg"
done
# Desktops look for new icons when this folder is newer than what they remember.
touch "$icons"
install -Dm644 LICENSE "${DESTDIR:-}${prefix}/share/licenses/lith/LICENSE"
# Every archive has these notices. A build for yourself can do without them.
[ ! -f target/THIRD-PARTY-LICENSES.txt ] ||
    install -Dm644 target/THIRD-PARTY-LICENSES.txt "${DESTDIR:-}${prefix}/share/licenses/lith/THIRD-PARTY-LICENSES.txt"
# The font is part of the program.
install -Dm644 crates/client/assets/fonts/OFL.txt "${DESTDIR:-}${prefix}/share/licenses/lith/Rubik-OFL.txt"
