#!/bin/sh
# Make every other file here from lith-logo.svg. Needs Inkscape, rsvg-convert, ImageMagick and Python.
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
# The logo names no font. It is drawn in the app's own, and as shapes, so that it looks the same
# on every computer.
printf '<fontconfig><dir>%s</dir><cachedir>%s</cachedir></fontconfig>' "$PWD/../fonts" "$tmp/cache" >"$tmp/fonts.conf"
sed 's/<text /<text font-family="Rubik" /' lith-logo.svg >"$tmp/text.svg"
FONTCONFIG_FILE="$tmp/fonts.conf" inkscape "$tmp/text.svg" --export-text-to-path --export-plain-svg \
    --export-filename="$tmp/shapes.svg" 2>/dev/null
python3 -I - "$tmp/shapes.svg" <<'PYTHON'
import re, sys
import xml.etree.ElementTree as ET

logo = open("lith-logo.svg").read()
symbol = "\n".join(line for line in logo.splitlines() if "<svg" not in line and "svg>" not in line and "<text" not in line)
# After the three parts of the symbol.
word = [path.get("d") for path in ET.parse(sys.argv[1]).iter("{http://www.w3.org/2000/svg}path")][3:]
assert word, "no letters"
word = re.sub(r"\d+\.\d+", lambda number: f"{float(number[0]):.3f}".rstrip("0").rstrip("."), " ".join(word))
head = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="{}">\n'


def write(name, box, body):
    with open(name, "w") as file:
        file.write(head.format(box) + body + "\n</svg>\n")


# The symbol alone fills its picture. The logos end where the letters do.
write("lith-mark.svg", "25 35 80 80", symbol)
# Without its tile, which Lith draws itself in the sidebar.
write("lith-shapes.svg", "25 35 80 80", "\n".join(line for line in symbol.splitlines() if "<rect" not in line))
for name, ink in (("dark", "#EFEADC"), ("light", "#252320")):
    write(f"lith-logo-{name}.svg", "25 35 179 80", f'{symbol}\n  <path fill="{ink}" d="{word}"/>')

# Only the letters, beside the symbol when both have the same height. Lith colours them for its theme.
write("lith-letters.svg", "105 35 99 80", f'  <path fill="#fff" d="{word}"/>')

# For the tray: the symbol without its tile, in one colour that the desktop may change.
shapes = re.findall(r"<path.*?/>", symbol)
assert len(shapes) == 3
one = [re.sub(r' fill="[^"]*"', "", shape) for shape in shapes]
one[0] = one[0].replace("<path ", '<path opacity=".55" ')
# What the replay is doing, and the gap that keeps it apart from the symbol. tray.rs draws the same.
marks = {
    "": ("", ""),
    "-live": ('<circle cx="18" cy="17.9" r="3.5" fill="#C6B5ED"/>', '<circle cx="18" cy="17.9" r="4.7"/>'),
    "-problem": ('<path d="M18 13.4 L22 21 H14Z" fill="#E58A8A"/>', '<path d="M18 11 L24.1 22.4 H11.9Z"/>'),
}
for state, (badge, room) in marks.items():
    mask = f'  <mask id="room"><rect width="22" height="22" fill="#fff"/>{room}</mask>\n' if room else ""
    use = ' mask="url(#room)"' if room else ""
    write(f"tray{state}.svg", "0 0 22 22", (
        '  <style id="current-color-scheme" type="text/css">.ColorScheme-Text { color: #929098 }</style>\n'
        f'{mask}  <g{use}><g class="ColorScheme-Text" fill="currentColor" transform="translate(-6.4 -4.47) scale(.221)">\n    '
        + "\n    ".join(one) + f"\n  </g></g>\n  {badge}").rstrip())
PYTHON
mkdir -p png
for size in 16 20 22 24 32 40 48 64 128 256 512; do
    rsvg-convert -w $size -h $size lith-mark.svg -o png/$size.png
done
magick png/16.png png/20.png png/24.png png/32.png png/40.png png/48.png png/64.png "$tmp/small.ico"
# The largest one as PNG, a sixth of the size. ImageMagick has no option for that.
python3 -I - "$tmp/small.ico" <<'PYTHON'
import struct, sys

small, large = open(sys.argv[1], "rb").read(), open("png/256.png", "rb").read()
count = struct.unpack_from("<H", small, 4)[0]
entries, pictures = [], []
for index in range(count):
    *kind, length, offset = struct.unpack_from("<BBBBHHII", small, 6 + 16 * index)
    entries.append(kind)
    pictures.append(small[offset : offset + length])
entries.append([0, 0, 0, 0, 1, 32])
pictures.append(large)
offset = 6 + 16 * len(entries)
with open("lith.ico", "wb") as file:
    file.write(struct.pack("<HHH", 0, 1, len(entries)))
    for kind, picture in zip(entries, pictures):
        file.write(struct.pack("<BBBBHHII", *kind, len(picture), offset))
        offset += len(picture)
    file.write(b"".join(pictures))
PYTHON
