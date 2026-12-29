#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
artifacts=${MYWM_TEST_ARTIFACT_ROOT:-"$repo/.tmp"}
mkdir -p "$artifacts"
work=$(mktemp -d "$artifacts/mixed-serial.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
wayland-scanner client-header "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.h"
wayland-scanner private-code "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.c"
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/popup-lifecycle-wayland.c "$work/xdg-shell.c" $(pkg-config --libs wayland-client) -o "$work/client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/mixed-serial-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Mixed secondary serial test artifacts: $work"
