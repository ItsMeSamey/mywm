#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
for cmd in cc pkg-config pipewire pw-dump pw-link bwrap python3; do command -v "$cmd" >/dev/null; done
mkdir -p .tmp
work=$(mktemp -d "$PWD/.tmp/cast-stream-fixture.XXXXXX")
cc -O2 $(pkg-config --cflags libpipewire-0.3) tests/cast-stream-probe.c src/stream.c $(pkg-config --libs libpipewire-0.3) -o "$work/probe"
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/cast-stream-smoke.py "$1"' sh "$work"
echo "Synthetic capture stream fixture artifacts: $work"
