#!/bin/sh
# Start the packaged program on the oldest system that the README promises. Needs Docker.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
archive=$(realpath "${1:-"$root/target/lith-linux-x86_64.tar.gz"}")
docker run --rm -v "$archive:/lith.tar.gz:ro" ubuntu:22.04 sh -euc '
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
        ffmpeg libpipewire-0.3-0 libasound2 >/dev/null
    ldd --version | head -n 1
    tar -xzf /lith.tar.gz -C /tmp
    /tmp/lith/target/release/lith-client --check
'
