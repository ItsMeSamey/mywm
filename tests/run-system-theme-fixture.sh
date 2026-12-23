#!/usr/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$(realpath "$1")
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
w=$(mktemp -d "$repo/.tmp/th.XXXXXX")
mkdir -m700 -p "$w/home" "$w/runtime" "$w/config" "$w/data" "$w/cache" "$w/state"
if [ -z "${MYWM_TEST_WESTON_PREFIX:-}" ] && ! command -v weston >/dev/null; then
 export MYWM_TEST_WESTON_PREFIX="$(dirname "$repo")/myvid/.tmp/weston/usr"
fi
bwrap --ro-bind / / --bind "$w" "$w" --dev /dev --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
 env HOME="$w/home" XDG_RUNTIME_DIR="$w/runtime" XDG_CONFIG_HOME="$w/config" XDG_DATA_HOME="$w/data" XDG_CACHE_HOME="$w/cache" XDG_STATE_HOME="$w/state" \
 dbus-run-session -- python3 tests/system-theme-smoke.py "$bin" "$w"
echo "Private system theme test artifacts: $w"
