#!/bin/bash
# Real separate Wayland connection in the same foreground GUI process;
# only synthetic sources and a private nested compositor are used.
set -euo pipefail
cd "$(dirname "$0")/.."
wm=$(realpath "${1:?candidate MyWM binary}")
test -x "$wm"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
work=$(mktemp -d "$repo/.tmp/gui-scoped.XXXXXX")
chmod 700 "$work"
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
wlr=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-wlr-0.3.12/wlr-protocols/unstable/wlr-data-control-unstable-v1.xml' -print -quit)
test -n "$protocols" && test -n "$wlr"
for pair in "wlr-data-control $wlr" "ext-data-control $protocols/staging/ext-data-control/ext-data-control-v1.xml" "xdg-shell $protocols/stable/xdg-shell/xdg-shell.xml" "primary-selection $protocols/unstable/primary-selection/primary-selection-unstable-v1.xml" "ext-session-lock $protocols/staging/ext-session-lock/ext-session-lock-v1.xml"; do
  read -r name xml <<< "$pair"
  wayland-scanner client-header "$xml" "$work/$name.h"
  wayland-scanner private-code "$xml" "$work/$name.c"
done
cc -O2 -DMYWM_GUI_SCOPE_FIXTURE -I"$work" $(pkg-config --cflags wayland-client) tests/primary-selection-wayland.c tests/scoped-data-control-wayland.c "$work"/*.c $(pkg-config --libs wayland-client) -o "$work/gui-client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
  export MYWM_TEST_WESTON_PREFIX="$(dirname "$repo")/myvid/.tmp/weston/usr"
fi
bwrap --ro-bind / / --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent --dir /tmp/gui-scoped --bind "$work" /tmp/gui-scoped \
 /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/gui-scoped-data-control-smoke.py "$1" /tmp/gui-scoped' sh "$wm"
echo "Private GUI data-control fixture artifacts: $work"
