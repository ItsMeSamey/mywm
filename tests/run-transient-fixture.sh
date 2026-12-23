#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
work=$(mktemp -d "$PWD/.tmp/transient-fixture.XXXXXX")
printf '%s\n' "$work" > .tmp/transient-fixture-path
# The locked protocol crate supplies the precise XML this compositor uses.
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
test -n "$protocols"
for spec in 'xdg-shell stable/xdg-shell/xdg-shell.xml' 'xdg-decoration unstable/xdg-decoration/xdg-decoration-unstable-v1.xml' 'xdg-dialog staging/xdg-dialog/xdg-dialog-v1.xml' 'xdg-foreign unstable/xdg-foreign/xdg-foreign-unstable-v2.xml'; do
 read -r name xml <<< "$spec"
 wayland-scanner client-header "$protocols/$xml" "$work/$name.h"
 wayland-scanner private-code "$protocols/$xml" "$work/$name.c"
done
cc -O2 -I"$work" $(pkg-config --cflags wayland-client) tests/transient-wayland.c "$work"/xdg-*.c $(pkg-config --libs wayland-client) -o "$work/client"
c++ -O2 -fPIC $(pkg-config --cflags Qt6Widgets) tests/transient-qt.cpp $(pkg-config --libs Qt6Widgets) -o "$work/qt-client"
# An installed Weston or a project-local extracted fixture both work.
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
python3 tests/transient-smoke.py "$binary" "$work"
