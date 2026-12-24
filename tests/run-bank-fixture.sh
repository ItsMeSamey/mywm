#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
mkdir -p .tmp
work=$(mktemp -d "$PWD/.tmp/bank-fixture.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
wayland-scanner client-header "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.h"
wayland-scanner private-code "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.c"
cc -O2 -DMYWM_TEST_BANK_KEYS -I"$work" $(pkg-config --cflags wayland-client) tests/visibility-wayland.c "$work/xdg-shell.c" $(pkg-config --libs wayland-client) -o "$work/client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/bank-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Bank test artifacts: $work"
