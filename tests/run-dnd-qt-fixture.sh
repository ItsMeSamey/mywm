#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:-target/debug/mywm}")
test -x "$binary"
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
work=$(mktemp -d "$repo/.tmp/dnd-qt.XXXXXX")
if [ "$#" -ge 2 ]; then
    client=$(realpath "$2")
    case "$client" in "$repo"/.tmp/dnd-qt.*/client) ;; *) echo "Expected previously built private fixture client" >&2; exit 2;; esac
    test -x "$client"
    ln "$client" "$work/client"
else
    c++ -std=c++17 -O2 -fPIC $(pkg-config --cflags Qt6Widgets) tests/dnd-qt-client.cpp $(pkg-config --libs Qt6Widgets) -o "$work/client"
fi
# Qt Wayland automatically selects the document FileTransfer portal for
# URLs, even when it advertises plain text/uri-list too. Use only the
# virtual FUSE device, mounted inside the private bwrap namespace.
test -c /dev/fuse
test -x /usr/lib/xdg-document-portal
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
    sibling="$(dirname "$repo")/myvid/.tmp/weston/usr"
    if [ -x "$sibling/bin/weston" ]; then export MYWM_TEST_WESTON_PREFIX="$sibling"; fi
fi
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --dev-bind /dev/fuse /dev/fuse --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
    /bin/sh -c '[ ! -e /dev/dri ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec python3 tests/dnd-qt-smoke.py "$1" "$2"' sh "$binary" "$work"
echo "Qt DnD fixture artifacts: $work"
