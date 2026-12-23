#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
work=$(mktemp -d "$repo/.tmp/lr.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
wayland-scanner client-header "$protocols/staging/ext-session-lock/ext-session-lock-v1.xml" "$work/ext-session-lock.h"
wayland-scanner private-code "$protocols/staging/ext-session-lock/ext-session-lock-v1.xml" "$work/ext-session-lock.c"
cc -O2 -DMYWM_LOCK_RESIZE_PROBE -I"$work" $(pkg-config --cflags wayland-client) tests/session-lock-owner-wayland.c "$work/ext-session-lock.c" $(pkg-config --libs wayland-client) -o "$work/client"
cc -O2 $(pkg-config --cflags x11) tests/resize-private-x11.c $(pkg-config --libs x11) -o "$work/resize-x11"
prefix="${MYWM_TEST_XVFB_PREFIX:-}"
if [ -z "$prefix" ]; then
 repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
 prefix="$(dirname "$repo")/myvid/.tmp/xvfb/usr"
fi
test -x "$prefix/bin/Xvfb"
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
 /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/lock-output-resize-smoke.py "$1" "$2" "$3"' sh "$binary" "$work" "$prefix"
echo "Private lock resize fixture artifacts: $work"
