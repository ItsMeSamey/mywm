#!/bin/bash
# Actual production authorization, no host /usr/bin overwrite, no clipboard
# data except synthetic fixtures. Caller supplies verified candidate binaries.
set -euo pipefail
cd "$(dirname "$0")/.."
wm=$(realpath "${1:?WM40 candidate}")
term=$(realpath "${2:?Term38 lease candidate}")
test -x "$wm" && test -x "$term"
# The private namespace maps current user to uid0. Bind candidate over
# /usr/bin/myterm *inside that namespace only*, without changing host file.
# A root-owned host candidate would map to nobody, so fail explicitly.
test "$(stat -c %u "$term")" = "$(id -u)"
term_sha=$(sha256sum "$term" | cut -d' ' -f1)
mkdir -p .tmp
work=$(mktemp -d "$PWD/.tmp/scoped-control.XXXXXX")
chmod 700 "$work"
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
wlr=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-wlr-0.3.12/wlr-protocols/unstable/wlr-data-control-unstable-v1.xml' -print -quit)
test -n "$protocols" && test -n "$wlr"
ext="$protocols/staging/ext-data-control/ext-data-control-v1.xml"
for pair in "wlr-data-control $wlr" "ext-data-control $ext" "xdg-shell $protocols/stable/xdg-shell/xdg-shell.xml" "primary-selection $protocols/unstable/primary-selection/primary-selection-unstable-v1.xml" "ext-session-lock $protocols/staging/ext-session-lock/ext-session-lock-v1.xml"; do
 read -r name xml <<< "$pair"
 wayland-scanner client-header "$xml" "$work/$name.h"
 wayland-scanner private-code "$xml" "$work/$name.c"
done
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/scoped-data-control-wayland.c "$work/wlr-data-control.c" "$work/ext-data-control.c" $(pkg-config --libs wayland-client) -o "$work/client"
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/primary-selection-wayland.c "$work/xdg-shell.c" "$work/primary-selection.c" "$work/ext-session-lock.c" $(pkg-config --libs wayland-client) -o "$work/core-client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
 repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
 export MYWM_TEST_WESTON_PREFIX="$(dirname "$repo")/myvid/.tmp/weston/usr"
fi
# Real private pidfds/SO_PEERCRED and /proc identities. This is a userns
# ownership mapping, not an authorization override, and the host app stays.
# If unshare/pty support is unavailable fail (do not use test-control bypass).
bwrap --unshare-user --uid 0 --gid 0 --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
 --ro-bind / / --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc \
 --dir /tmp/scoped --bind "$work" /tmp/scoped --ro-bind "$term" /usr/bin/myterm \
 --setenv MYWM_SCOPED_TERM_SHA "$term_sha" \
 /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/scoped-data-control-smoke.py "$1" /tmp/scoped' sh "$wm"
echo "Private scoped clipboard fixture artifacts: $work"
