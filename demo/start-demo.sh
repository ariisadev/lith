#!/bin/bash
# Start Lith with data of its own inside this folder, so it cannot touch your Lith.
#   ./start-demo.sh            start the demo
#   ./start-demo.sh --reset    bring back the original samples and settings, then start
#   ./start-demo.sh save       any other word goes to the demo's Lith (save, toggle)
set -eu
demo=$(cd -P -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd)
data=$demo/data
clips=$data/videos/Lith

die() { echo "Lith demo: $*" >&2; exit 1; }

# A link that leads out of the demo would let it write into your own files.
inside() {
    for folder in "$data" "$data"/{config,state,cache,videos,run} "$clips" "$data/config/lith"; do
        [ "$(realpath -m -- "$folder")" = "$folder" ] || die "$folder leads outside the demo folder. Nothing was started."
    done
}

# Text as it stands between quotes in a TOML file.
quoted() { local text=${1//\\/\\\\}; printf '%s' "${text//\"/\\\"}"; }

settings() {
    mkdir -p "$data/config/lith"
    cat > "$data/config/lith/settings.toml" <<SETTINGS
export_presets = ["8", "10", "25"]

[settings]
output = "$(quoted "$clips")"

[behavior]
notify = false
SETTINGS
}

# Games, favourites and Studio projects refer to the files as they are on this machine, so they
# are made here and not shipped.
seed() {
    echo "Preparing the demo, a few seconds..."
    [ -f "$demo/samples/library.tsv" ] || die "the samples folder is missing."
    mkdir -p "$clips/.lith-categories" "$data/media"
    cp "$demo/samples/media/"* "$data/media/"
    local now total row=0 name age clock game favorite file when modified device inode size text
    now=$(date +%s)
    total=$(wc -l < "$demo/samples/library.tsv")
    while IFS=$'\t' read -r name age clock game favorite; do
        row=$((row + 1))
        file=$clips/$name.mp4
        # Lith sorts by the second a file was made. The last ones are those the start page shows.
        if [ "$row" -gt $((total - 4)) ]; then sleep 1.1; fi
        cp "$demo/samples/clips/$name.mp4" "$file"
        when=$(date -d "$(date -d "$age days ago" +%F) $clock" +%s)
        if [ "$when" -gt $((now - 60 * (total - row))) ]; then when=$((now - 60 * (total - row))); fi
        touch -d "@$when" "$file"
        read -r device inode size < <(stat -c '%d %i %s' "$file")
        modified=$(date -r "$file" +%s%N)
        {
            printf 'device = %s\nfile = %s\nsize = %s\nmodified_ns = %s\n' "$device" "$inode" "$size" "$modified"
            printf 'manual = "%s"\n' "$game"
            if [ "$favorite" = 1 ]; then echo 'favorite = true'; fi
        } > "$clips/.lith-categories/$(printf '%x-%x-%x-%x' "$device" "$inode" "$size" "$modified").toml"
    done < "$demo/samples/library.tsv"
    for file in "$demo/samples/projects/"*.lithproj; do
        text=$(cat "$file")
        text=${text//@CLIPS@/"$(quoted "$clips")"}
        printf '%s\n' "${text//@MEDIA@/"$(quoted "$data/media")"}" > "$clips/$(basename "$file")"
    done
    settings
    printf '%s\n' "$demo" > "$data/seeded"
}

# Videos in the demo that did not come with it: saved replays, exports and Studio videos.
own_videos() {
    local file name
    for file in "$clips"/*.mp4 "$clips"/*.mkv; do
        [ -e "$file" ] || continue
        name=$(basename "${file%.*}")
        cut -f1 "$demo/samples/library.tsv" | grep -qxF -- "$name" || echo "  $(basename "$file")"
    done
}

reset() {
    [ -e "$data" ] || return 0
    if [ -e "$data/run/lith/lith.lock" ] && ! flock -n "$data/run/lith/lith.lock" true; then
        die "the demo is running. Choose Quit Lith from its tray icon first."
    fi
    local own kept answer
    own=$(own_videos)
    kept=$demo/data-before-reset-$(date +%Y%m%d-%H%M%S)
    if [ -n "$own" ]; then
        printf 'You made these videos in the demo:\n%s\nReset anyway? They move to %s. [y/N] ' "$own" "$kept"
        read -r answer || answer=
        case $answer in y | Y | yes) ;; *) die "nothing was changed." ;; esac
    fi
    mv -- "$data" "$kept"
    echo "The old demo data is in $kept. Delete that folder when you do not need it."
}

inside
[ -x "$demo/lith-client" ] || die "lith-client is missing beside this script."
if [ "${1-}" = --reset ]; then
    shift
    reset
fi

# The real session must still be reachable after the runtime folder changes.
real=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
case ${WAYLAND_DISPLAY:-wayland-0} in
    /*) ;;
    *) if [ -S "$real/${WAYLAND_DISPLAY:-wayland-0}" ]; then export WAYLAND_DISPLAY=$real/${WAYLAND_DISPLAY:-wayland-0}; fi ;;
esac
export PIPEWIRE_RUNTIME_DIR=${PIPEWIRE_RUNTIME_DIR:-$real}
export PULSE_SERVER=${PULSE_SERVER:-unix:$real/pulse/native}
export DBUS_SESSION_BUS_ADDRESS=${DBUS_SESSION_BUS_ADDRESS:-unix:path=$real/bus}

mkdir -p "$data"/{config,state,cache,videos,run}
inside
chmod 700 "$data/run"
# Lith's control socket lies in here, and Linux allows socket paths of 107 bytes.
[ "$(printf '%s' "$data/run/lith/lith.sock" | wc -c)" -le 107 ] || die "the path to this folder is too long. Move it somewhere shorter."
export XDG_CONFIG_HOME=$data/config XDG_STATE_HOME=$data/state XDG_CACHE_HOME=$data/cache
export XDG_VIDEOS_DIR=$data/videos XDG_RUNTIME_DIR=$data/run

if [ ! -f "$data/seeded" ]; then
    seed
elif [ "$(cat "$data/seeded")" != "$demo" ]; then
    # The folder was moved: point the settings at the clips again.
    settings
    printf '%s\n' "$demo" > "$data/seeded"
fi

# Lith adds itself to the application menu once, and again if the program in this note is gone.
# The demo leaves your menu alone, so the note names something that never is.
mkdir -p "$data/state/lith"
printf / > "$data/state/lith/in-menu"

exec "$demo/lith-client" "$@"
