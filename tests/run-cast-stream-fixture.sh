#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
for cmd in cc pkg-config pipewire pw-dump pw-link bwrap python3; do command -v "$cmd" >/dev/null; done
mkdir -p .tmp
test_binary=
if [[ $# == 1 ]]; then
    test_binary=$(realpath "$1"); test -x "$test_binary"
    command -v dbus-run-session >/dev/null
elif [[ $# != 0 ]]; then
    echo "Usage: $0 [exact mywm Rust unit-test executable]" >&2; exit 2
fi
work=$(mktemp -d "$PWD/.tmp/cast-stream-fixture.XXXXXX")
cc -O2 $(pkg-config --cflags libpipewire-0.3) tests/cast-stream-probe.c src/stream.c $(pkg-config --libs libpipewire-0.3) -o "$work/probe"
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/cast-stream-smoke.py "$1" "$2"' sh "$work" "$test_binary"
echo "Synthetic capture stream fixture artifacts: $work"
