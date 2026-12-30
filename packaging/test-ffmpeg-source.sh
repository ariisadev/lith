#!/bin/sh
# Check that a release stops without the right source of FFmpeg. Uses small files and no network.
set -eu
root=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
mkdir -p "$tmp/packaging/ffmpeg-source" "$tmp/bin" "$tmp/collect/ffmpeg-source"
cp "$root/fetch-ffmpeg-source.sh" "$tmp/packaging/"
# Like the real one, it only works inside the repository.
cat > "$tmp/bin/gh" <<'GH'
#!/bin/sh
[ -f ffmpeg.env ] || { echo "not a git repository" >&2; exit 1; }
while [ "$1" != --dir ]; do shift; done
cp "$KEPT"/* "$2"
GH
chmod +x "$tmp/bin/gh"

# A kept release whose source says that it belongs to the FFmpeg commit $2.
keep() {
    mkdir "$tmp/$1"
    echo "build" > "$tmp/$1/test.zip"
    cat > "$tmp/packaging/ffmpeg.env" <<ENV
NAME=test
SHA256=$(sha256sum "$tmp/$1/test.zip" | cut -d ' ' -f 1)
FFMPEG_COMMIT=right
SCRIPTS_COMMIT=scripts
SOURCE_RELEASE=kept
ENV
    sed "s/^FFMPEG_COMMIT=.*/FFMPEG_COMMIT=$2/" "$tmp/packaging/ffmpeg.env" > "$tmp/collect/ffmpeg-source/ffmpeg.env"
    head -c 5000 /dev/urandom > "$tmp/collect/ffmpeg-source/library.tar"
    tar -cf - -C "$tmp/collect" ffmpeg-source | split -d -b 6000 - "$tmp/$1/test-source.tar."
    (cd "$tmp/$1" && sha256sum test-source.tar.*) > "$tmp/packaging/ffmpeg-source/SHA256SUMS"
}
fetch() {
    KEPT=$tmp/$1 PATH=$tmp/bin:$PATH sh "$tmp/packaging/fetch-ffmpeg-source.sh" "$tmp/out-$2" > "$tmp/log" 2>&1
}
refuse() {
    if fetch "$1" "$2"; then echo "A release with $3 was let through" >&2; exit 1; fi
}

keep good right
fetch good good || { cat "$tmp/log" >&2; exit 1; }
[ -f "$tmp/out-good/test-source.tar.01" ]
cp -r "$tmp/good" "$tmp/missing" && rm "$tmp/missing/test-source.tar.01"
refuse missing missing "a missing part"
cp -r "$tmp/good" "$tmp/corrupt" && printf x >> "$tmp/corrupt/test-source.tar.00"
refuse corrupt corrupt "a damaged part"
cp -r "$tmp/good" "$tmp/binary" && echo other > "$tmp/binary/test.zip"
refuse binary binary "another FFmpeg"
sed -i 's/test-source/other-source/' "$tmp/packaging/ffmpeg-source/SHA256SUMS"
refuse good sums "checksums of another build"
keep old wrong
refuse old old "the source of another commit"
echo 'A release needs the right source of FFmpeg.'
