#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
work=$(mktemp -d "$PWD/.tmp/single-pixel-fixture.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
for item in "xdg-shell:stable/xdg-shell/xdg-shell.xml" "single-pixel-buffer:staging/single-pixel-buffer/single-pixel-buffer-v1.xml" "viewporter:stable/viewporter/viewporter.xml" "content-type:staging/content-type/content-type-v1.xml"; do
    name=${item%%:*}; xml=${item#*:}
    wayland-scanner client-header "$protocols/$xml" "$work/$name.h"
    wayland-scanner private-code "$protocols/$xml" "$work/$name.c"
done
cc -O2 -DMYWM_TEST_PIXEL_METADATA -I"$work" $(pkg-config --cflags wayland-client) tests/visibility-wayland.c "$work/"*.c $(pkg-config --libs wayland-client) -o "$work/client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && MYWM_TEST_PIXEL_METADATA=1 exec python3 tests/visibility-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Single-pixel/content-type test artifacts: $work"
