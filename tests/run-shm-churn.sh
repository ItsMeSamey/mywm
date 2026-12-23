#!/usr/bin/bash
set -euo pipefail
here=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
binary=$(realpath "${1:?binary}")
mode=${2:-normal}
case "$mode" in normal|accounting) ;; *) exit 2;; esac
work=$(mktemp -d "$here/../.tmp/shm-churn.XXXXXX")
work=$(realpath "$work")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
wayland-scanner client-header "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.h"
wayland-scanner private-code "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.c"
cc -O2 -I"$work" "$here/shm-churn-client.c" "$work/xdg-shell.c" $(pkg-config --cflags --libs wayland-client) -o "$work/client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    repo=$(dirname "$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)")
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && exec python3 "$1/shm-churn-smoke.py" "$2" "$3" "$4"' sh "$here" "$binary" "$work" "$mode"
echo "$work"
