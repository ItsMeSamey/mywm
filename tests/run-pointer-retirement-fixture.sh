#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
artifacts=${MYWM_TEST_ARTIFACT_ROOT:-"$repo/.tmp"}
mkdir -p "$artifacts"
work=$(mktemp -d "$artifacts/pointer-retire.XXXXXX")
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
wayland-scanner client-header "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.h"
wayland-scanner private-code "$protocols/stable/xdg-shell/xdg-shell.xml" "$work/xdg-shell.c"
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/popup-lifecycle-wayland.c "$work/xdg-shell.c" $(pkg-config --libs wayland-client) -o "$work/client"
# The root is read-only; keep the owned fixture binding in the private /tmp.
# Only the fixture's exact accepted prefix changes, never its admission checks.
sed 's#const char \*pre="/work/run/"#const char *pre="/tmp/work/run/"#' tests/raw-workspace-client.c > "$work/raw-retire.c"
grep -Fq 'const char *pre="/tmp/work/run/"' "$work/raw-retire.c"
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) "$work/raw-retire.c" "$work/xdg-shell.c" $(pkg-config --libs wayland-client) -o "$work/raw-client"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
bwrap --ro-bind / / --dev /dev --tmpfs /dev/shm --tmpfs /tmp --dir /tmp/work --bind "$work" /tmp/work/run --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/pointer-retirement-smoke.py "$1" "$2"' sh "$binary" /tmp/work/run
echo "Pointer retirement test artifacts: $work"
