#!/bin/sh
# Pack a built Lith with the demo's scripts, samples and licences.
#   package-demo.sh --linux target/release/lith-client --licenses target/THIRD-PARTY-LICENSES.txt
#   package-demo.sh --windows Lith      (the folder inside the ZIP made by package-windows.ps1)
# Both can be given at once. --out DIR (default demo/out) and --samples DIR (default OUT/samples,
# made first if it is not there).
set -eu
demo=$(cd "$(dirname "$0")" && pwd)
linux= windows= licenses=$demo/../target/THIRD-PARTY-LICENSES.txt out=$demo/out samples=
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || { echo "$1 needs a value" >&2; exit 2; }
    case $1 in
        --linux) linux=$2 ;;
        --windows) windows=$2 ;;
        --licenses) licenses=$2 ;;
        --out) out=$2 ;;
        --samples) samples=$2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift 2
done
[ -n "$linux$windows" ] || { sed -n '2,6p' "$0" >&2; exit 2; }
mkdir -p "$out"
samples=${samples:-$out/samples}
[ -f "$samples/library.tsv" ] || python3 "$demo/make-samples.py" "$samples"

python3 -I - "$demo" "$out" "$samples" "$linux" "$windows" "$licenses" <<'PYTHON'
import hashlib, sys, tarfile, zipfile
from pathlib import Path

demo, out, samples, linux, windows, licenses = sys.argv[1:]
demo, out, samples = Path(demo), Path(out), Path(samples)
repo = demo.parent


def need(path):
    if not path.is_file():
        sys.exit(f"missing: {path}")
    return path


common = [(need(demo / "README.md"), "README.md")]
common += [(f, "samples/" + f.relative_to(samples).as_posix()) for f in sorted(samples.rglob("*")) if f.is_file()]


def checksum(archive):
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_name(archive.name + ".sha256").write_text(f"{digest}  {archive.name}\n")
    print(f"{archive}  {archive.stat().st_size / 1e6:.0f} MB")


if linux:
    files = common + [
        (need(Path(linux)), "lith-client"),
        (need(demo / "start-demo.sh"), "start-demo.sh"),
        (need(repo / "LICENSE"), "LICENSE"),
        (need(repo / "crates/client/assets/fonts/OFL.txt"), "OFL.txt"),
        (need(Path(licenses)), "THIRD-PARTY-LICENSES.txt"),
    ]

    def normal(info):
        info.uid = info.gid = 0
        info.uname = info.gname = ""
        info.mode = 0o755 if info.name.endswith(("/lith-client", "/start-demo.sh")) else 0o644
        return info

    archive = out / "lith-demo-linux-x86_64.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        for source, name in files:
            tar.add(source, "lith-demo/" + name, filter=normal)
    checksum(archive)

if windows:
    folder = Path(windows)
    need(folder / "lith-client.exe")
    need(folder / "ffmpeg/ffmpeg.exe")
    for name in ("LICENSE", "OFL.txt", "THIRD-PARTY-LICENSES.txt"):
        need(folder / name)
    archive = out / "lith-demo-windows-x64.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as packed:
        for source in sorted(folder.rglob("*")):
            name = source.relative_to(folder).as_posix()
            if source.is_file() and name != "README.md":
                packed.write(source, "lith-demo/" + name)
        for source, name in common:
            packed.write(source, "lith-demo/" + name)
        for script in ("start-demo.ps1", "start-demo.cmd"):
            lines = need(demo / script).read_text().splitlines()
            packed.writestr("lith-demo/" + script, "\r\n".join(lines) + "\r\n")
    checksum(archive)
PYTHON
