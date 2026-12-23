#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:?candidate binary}")
test -x "$binary"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
work=$(mktemp -d "$repo/.tmp/ps.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
for spec in 'xdg-shell stable/xdg-shell/xdg-shell.xml' 'primary-selection unstable/primary-selection/primary-selection-unstable-v1.xml' 'ext-session-lock staging/ext-session-lock/ext-session-lock-v1.xml'; do
 read -r name xml <<< "$spec"
 wayland-scanner client-header "$protocols/$xml" "$work/$name.h"
 wayland-scanner private-code "$protocols/$xml" "$work/$name.c"
done
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/primary-selection-wayland.c "$work"/*.c $(pkg-config --libs wayland-client) -o "$work/client"
c++ -O2 -fPIC $(pkg-config --cflags Qt6Widgets) tests/primary-selection-qt.cpp $(pkg-config --libs Qt6Widgets) -o "$work/qt-client"
if [ -z "${MYWM_TEST_XVFB:-}" ] && [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
 repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
 export MYWM_TEST_WESTON_PREFIX="$(dirname "$repo")/myvid/.tmp/weston/usr"
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
 /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/primary-selection-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Private primary selection artifacts: $work"
