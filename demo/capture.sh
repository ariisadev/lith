#!/bin/bash
# Real screenshots of the running demo, in a private KDE session that shows nothing on your screen
# and reaches no sound card. Linux with kwin_wayland, spectacle and Python 3; nothing to install.
#
#   capture.sh ARCHIVE_OR_FOLDER OUTPUT [STEPS]
#
# ARCHIVE_OR_FOLDER is lith-demo-linux-x86_64.tar.gz or an unpacked lith-demo folder. It is copied,
# so it stays untouched. STEPS is a file (or a pipe, to try things out) with one step per line:
#   wait SECONDS | key ctrl+2 | click X Y | move X Y | scroll NOTCHES | shot NAME | quit
# Without it the pages of the demo tour are captured.
set -eu
here=$(cd "$(dirname "$0")" && pwd)

if [ "${1-}" != --inside ]; then
    [ $# -ge 2 ] || { sed -n '2,12p' "$0" >&2; exit 2; }
    source=$(realpath "$1")
    mkdir -p "$2"
    out=$(realpath "$2")
    steps=${3-}
    [ -z "$steps" ] || steps=$(realpath "$steps")
    # Short, because a socket path inside it may only have 107 bytes.
    session=$(mktemp -d /tmp/lith-shot-XXXX)
    chmod 700 "$session"
    mkdir "$session/home"
    if [ -d "$source" ]; then
        mkdir "$session/lith-demo"
        cp -a "$source/lith-client" "$source/start-demo.sh" "$source/samples" "$session/lith-demo/"
    else
        tar -xzf "$source" -C "$session"
    fi
    # Nothing of the real session: no display, no bus, no sound server.
    status=0
    env -i PATH="$PATH" LANG=C.UTF-8 HOME="$session/home" XDG_RUNTIME_DIR="$session" \
        XDG_CONFIG_HOME="$session/home/config" XDG_CACHE_HOME="$session/home/cache" \
        XDG_DATA_HOME="$session/home/data" XDG_STATE_HOME="$session/home/state" \
        XDG_CURRENT_DESKTOP=KDE PULSE_SERVER=unix:/nonexistent PIPEWIRE_REMOTE=/nonexistent \
        KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1 \
        LITH_SHOT_OUT="$out" LITH_SHOT_STEPS="$steps" LITH_SHOT_DEMO="$session/lith-demo" \
        timeout "${LITH_SHOT_TIMEOUT:-240}" dbus-run-session -- kwin_wayland --virtual --width 1440 --height 900 \
        --no-lockscreen --exit-with-session "$here/capture.sh --inside" >"$out/session.log" 2>&1 || status=$?
    echo "Screenshots in $out, the session's messages in $out/session.log. Scratch copy: $session"
    exit $status
fi

"$LITH_SHOT_DEMO/start-demo.sh" >"$LITH_SHOT_OUT/lith.log" 2>&1 &
lith=$!
python3 -I - <<'PYTHON'
import os, socket, struct, subprocess, time

out = os.environ["LITH_SHOT_OUT"]
# Places are those of the window as KWin puts it on a 1440 x 900 screen.
TOUR = """
wait 12
shot overview
click 782 418
wait 8
shot studio
key ctrl+2
wait 4
shot library
click 758 248
wait 2
shot library-game
click 384 248
wait 1
click 1080 197
wait 1
shot time-filter
click 480 141
wait 1
click 1040 425
wait 2
shot clip-details
click 1090 646
wait 7
shot studio-trim
key ctrl+3
wait 3
shot games
key ctrl+6
wait 2
shot diagnostics
"""

# Just enough of the Wayland protocol to use KWin's fake input.
connection = socket.socket(socket.AF_UNIX)
display = os.environ["WAYLAND_DISPLAY"]
connection.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], display))


def send(target, opcode, payload=b""):
    connection.sendall(struct.pack("<II", target, (len(payload) + 8) << 16 | opcode) + payload)


def string(text):
    data = text.encode() + b"\0"
    return struct.pack("<I", len(data)) + data + b"\0" * (-len(data) % 4)


def read():
    head = connection.recv(8, socket.MSG_WAITALL)
    target, word = struct.unpack("<II", head)
    return target, word & 0xFFFF, connection.recv((word >> 16) - 8, socket.MSG_WAITALL)


send(1, 1, struct.pack("<I", 2))  # get_registry
send(1, 0, struct.pack("<I", 3))  # sync
fake = None
while True:
    target, opcode, body = read()
    if target == 3:
        break
    if target == 2 and opcode == 0:
        name, length = struct.unpack_from("<II", body)
        interface = body[8:8 + length - 1].decode()
        if interface == "org_kde_kwin_fake_input":
            version = min(struct.unpack_from("<I", body, len(body) - 4)[0], 4)
            send(2, 0, struct.pack("<I", name) + string(interface) + struct.pack("<II", version, 4))
            fake = 4
if fake is None:
    raise SystemExit("KWin offers no fake input here")
send(fake, 0, string("lith-capture") + string("documentation screenshots"))

KEYS = {"esc": 1, "1": 2, "2": 3, "3": 4, "4": 5, "5": 6, "6": 7, "tab": 15, "enter": 28, "ctrl": 29, "a": 30,
        "s": 31, "f": 33, "shift": 42, "m": 50, "alt": 56, "space": 57, "up": 103, "pageup": 104, "left": 105,
        "right": 106, "down": 108, "meta": 125}


def fixed(value):
    return struct.pack("<i", int(value * 256))


def move(x, y):
    send(fake, 9, fixed(x) + fixed(y))


def press(code, down, opcode):
    send(fake, opcode, struct.pack("<II", code, down))
    time.sleep(0.04)


def do(line):
    words = line.split()
    if not words or words[0].startswith("#"):
        return True
    verb, args = words[0], words[1:]
    if verb == "quit":
        return False
    if verb == "wait":
        time.sleep(float(args[0]))
    elif verb == "key":
        codes = [KEYS[name] for name in args[0].split("+")]
        for code in codes:
            press(code, 1, 10)
        for code in reversed(codes):
            press(code, 0, 10)
    elif verb == "move":
        move(float(args[0]), float(args[1]))
    elif verb == "click":
        move(float(args[0]), float(args[1]))
        time.sleep(0.25)
        press(0x110, 1, 2)
        press(0x110, 0, 2)
    elif verb == "scroll":
        send(fake, 3, struct.pack("<I", 0) + fixed(15 * float(args[0])))
    elif verb == "shot":
        time.sleep(0.5)
        subprocess.run(["spectacle", "-b", "-n", "-f", "-o", f"{out}/{args[0]}.png"], timeout=30, check=False)
    else:
        print("unknown step:", line)
    print("done:", line.strip(), flush=True)
    return True


steps = os.environ.get("LITH_SHOT_STEPS")
if steps:
    # A pipe is read until a "quit", so that steps can be typed one by one.
    going = True
    while going:
        with open(steps) as file:
            for line in file:
                going = do(line)
                if not going:
                    break
        if not os.path.exists(steps) or os.path.isfile(steps):
            break
else:
    for line in TOUR.splitlines():
        do(line)
PYTHON
kill "$lith" 2>/dev/null || true
wait "$lith" 2>/dev/null || true
