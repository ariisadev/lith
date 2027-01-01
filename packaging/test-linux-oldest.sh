#!/bin/sh
# Try Lith on the oldest system that the README promises: start the packaged program, and run the
# tests with that system's FFmpeg. Needs Docker and jq: test-linux-oldest.sh [archive]
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
archive=$(realpath "${1:-"$root/target/lith-linux-x86_64.tar.gz"}")
cd "$root"
tests=$(cargo test --locked -p lith-client --no-run --message-format=json |
    jq -r 'select(.executable != null and .profile.test) | .executable')
[ -x "$tests" ] || { echo "No test program" >&2; exit 1; }
# The tests look for their files where they were built.
docker run --rm -v "$archive:/lith.tar.gz:ro" -v "$tests:/tests:ro" -v "$root:$root:ro" \
    -w "$root/crates/client" debian:12 sh -euc '
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
        curl ffmpeg libpipewire-0.3-0 libasound2 fonts-dejavu-core >/dev/null
    tar -xzf /lith.tar.gz -C /tmp
    /tmp/lith/target/release/lith-client --check
    useradd --create-home tester
    su tester -c /tests
'
