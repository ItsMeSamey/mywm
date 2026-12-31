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
if [ "${MYWM_TEST_IME_RESTART:-}" = 1 ]; then
 sed -e 's/"synthetic-commit"/"bro"/g;s/"aé",3,1/"ki hoya ",8,8/g' tests/ime-lifecycle-wayland.c > "$work/restart.c"
 editor="$work/restart.c"
else
 editor=tests/ime-lifecycle-wayland.c
fi
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) "$editor" "$work"/*-shell.c "$work"/*-v[123].c $(pkg-config --libs wayland-client) -o "$work/client"
if [ "${MYWM_TEST_KEYBOARD_REPEAT:-}" = external-lock ]; then
 wayland-scanner client-header "$protocols/staging/ext-session-lock/ext-session-lock-v1.xml" "$work/ext-session-lock.h"
 wayland-scanner private-code "$protocols/staging/ext-session-lock/ext-session-lock-v1.xml" "$work/ext-session-lock.c"
 cc -O2 -DMYWM_LOCK_KEYBOARD_PROBE -I"$work" $(pkg-config --cflags wayland-client) tests/session-lock-owner-wayland.c "$work/ext-session-lock.c" $(pkg-config --libs wayland-client) -o "$work/lock"
fi
case "${MYWM_TEST_KEYBOARD_REPEAT:-}" in
 qt|dual-qt) c++ -O2 -std=c++17 tests/keyboard-repeat-qt.cpp $(pkg-config --cflags --libs Qt6Widgets) -o "$work/qt-keys" ;;
 delivery|latency|focus-latency|parent-loss)
  if [[ $MYWM_TEST_KEYBOARD_REPEAT == parent-loss ]]; then
    test -x "${MYWM_TEST_XVFB:?use a private Xvfb executable}"
    test "${MYWM_TEST_IME_RESTART:-0}" != 1
    export MYWM_TEST_PARENT_NET_NS="$(readlink /proc/self/ns/net)"
  else
    test -z "${MYWM_TEST_XVFB:-}" # real 2560x1600 nested Wayland rendering
  fi
  observer=()
  if [[ ${MYWM_TEST_KEYBOARD_QUEUE:-0} == 1 || ${MYWM_TEST_KEYBOARD_NATIVE:-0} == 1 ]]; then
    export MYWM_TEST_KEYBOARD_OBSERVER=1
  fi
  if [[ $MYWM_TEST_KEYBOARD_REPEAT == delivery || ${MYWM_TEST_KEYBOARD_OBSERVER:-0} == 1 ]]; then
    observer=(-pthread -DMYWM_KEYBOARD_OBSERVER $(pkg-config --cflags --libs wayland-client))
  fi
  c++ -O2 -std=c++17 -DMYWM_KEYBOARD_TIMESTAMPS tests/keyboard-repeat-qt.cpp "${observer[@]}" $(pkg-config --cflags --libs Qt6Widgets) -o "$work/qt-keys"
  if [[ $MYWM_TEST_KEYBOARD_REPEAT != delivery ]]; then
    cc -O2 -DMYWM_REPEAT_RENDER_LOAD -I"$work" $(pkg-config --cflags wayland-client) tests/shm-churn-client.c "$work/xdg-shell.c" $(pkg-config --libs wayland-client) -o "$work/render-load"
  fi
  ;;
esac
if [ -z "${MYWM_TEST_XVFB:-}" ] && [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
 repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
 export MYWM_TEST_WESTON_PREFIX="$(dirname "$repo")/myvid/.tmp/weston/usr"
fi
# The rootless mount namespace maps the root-owned provider to nobody.
# Use a private headless display and empty test home for the installed-provider test.
if [ "${MYWM_TEST_IME_RESTART:-}" = 1 ]; then
 exec python3 tests/ime-lifecycle-smoke.py "$binary" "$work"
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
 /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/ime-lifecycle-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Private IME artifacts: $work"
