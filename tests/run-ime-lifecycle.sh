#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:?candidate binary}")
test -x "$binary"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
work=$(mktemp -d "$repo/.tmp/ime.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
misc=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-misc-0.3.12/protocols' -type d -print -quit)
test -n "$misc"
for spec in "xdg-shell $protocols/stable/xdg-shell/xdg-shell.xml" "text-input-v3 $protocols/unstable/text-input/text-input-unstable-v3.xml" "input-method-v2 $misc/input-method-unstable-v2.xml" "virtual-keyboard-v1 $misc/virtual-keyboard-unstable-v1.xml"; do
 read -r name xml <<< "$spec"
 wayland-scanner client-header "$xml" "$work/$name.h"
 wayland-scanner private-code "$xml" "$work/$name.c"
done
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/ime-lifecycle-wayland.c "$work"/*.c $(pkg-config --libs wayland-client) -o "$work/client"
if [ -z "${MYWM_TEST_XVFB:-}" ] && [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
 repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
 export MYWM_TEST_WESTON_PREFIX="$(dirname "$repo")/myvid/.tmp/weston/usr"
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
 /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/ime-lifecycle-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Private IME artifacts: $work"
