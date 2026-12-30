#!/bin/sh
# Bundle the release binary, installer and licence materials into one archive.
set -eu
cd "$(dirname "$0")/.."
binary=target/release/lith-client
[ -x "$binary" ] || { echo "Build first: cargo build --locked --release -p lith-client" >&2; exit 1; }
[ -f target/THIRD-PARTY-LICENSES.txt ] || { echo "Generate third-party notices first: cargo about generate" >&2; exit 1; }
archive=target/lith-linux-$(uname -m).tar.gz
tar -czf "$archive" --transform 's,^,lith/,' --owner=0 --group=0 \
    "$binary" packaging/lith.desktop packaging/install.sh packaging/uninstall.sh \
    README.md CHANGELOG.md LICENSE target/THIRD-PARTY-LICENSES.txt crates/client/assets/fonts/OFL.txt \
    crates/client/assets/brand
echo "$archive"
