#!/bin/sh
# Put the kept source of the FFmpeg in the Windows package into a folder, and make sure that it is
# the right one. Needs gh with a token that may write to the repository, because only those see
# the draft release that keeps it.
set -eu
[ $# -eq 1 ] || { echo "usage: $0 FOLDER" >&2; exit 2; }
here=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
. "$here/ffmpeg.env"
sums=$here/ffmpeg-source/SHA256SUMS
grep -qF "$NAME-source.tar.00" "$sums" || {
    echo "SHA256SUMS is not about $NAME" >&2
    exit 1
}
mkdir -p "$1"
folder=$(cd "$1" && pwd)
# gh asks git which repository this is, so it has to run inside of it.
(cd "$here" && gh release download "$SOURCE_RELEASE" --dir "$folder" \
    --pattern "$NAME-source.tar.*" --pattern "$NAME.zip")
cd "$folder"
# Fails for a part that is missing as well.
sha256sum --check --strict "$sums"
echo "$SHA256  $NAME.zip" | sha256sum --check --strict
# The checksums say that nothing changed since. This says that it was the right source then.
cat "$NAME"-source.tar.* | tar -xOf - --occurrence=1 ffmpeg-source/ffmpeg.env > collected.env
for pin in "NAME=$NAME" "SHA256=$SHA256" "FFMPEG_COMMIT=$FFMPEG_COMMIT" "SCRIPTS_COMMIT=$SCRIPTS_COMMIT"; do
    grep -qx "$pin" collected.env || { echo "The kept source is of another build: no $pin" >&2; exit 1; }
done
rm collected.env
echo "The source matches $NAME."
