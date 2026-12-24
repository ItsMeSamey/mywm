#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
work=$(mktemp -d "$repo/.tmp/pointer.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
files=()
for spec in stable/xdg-shell/xdg-shell.xml unstable/relative-pointer/relative-pointer-unstable-v1.xml unstable/pointer-constraints/pointer-constraints-unstable-v1.xml unstable/pointer-gestures/pointer-gestures-unstable-v1.xml; do
    stem=${spec##*/};stem=${stem%.xml};stem=${stem%-unstable-v1}
    wayland-scanner client-header "$protocols/$spec" "$work/$stem.h"
    wayland-scanner private-code "$protocols/$spec" "$work/$stem.c"
    files+=("$work/$stem.c")
done
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/pointer-protocol-wayland.c "${files[@]}" $(pkg-config --libs wayland-client) -o "$work/client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/pointer-protocol-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Pointer protocol fixture artifacts: $work"
