#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
# Supply an extracted candidate binary and project-local Weston distribution.
binary=$(realpath "$1")
base=$(realpath "$2")
test "$binary" != /usr/bin/mywm
root=$(mktemp -d "$PWD/.tmp/hidden-imports.XXXXXX")
mkdir -p "$root"/{runtime,home,config,data,cache,state}
chmod 700 "$root/runtime"
xml=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path "*/protocols/stable/xdg-shell/xdg-shell.xml" -print -quit)
test -n "$xml"
wayland-scanner client-header "$xml" "$root/xdg-shell.h"
wayland-scanner private-code "$xml" "$root/xdg-shell.c"
cc -O2 -I"$root" integrations/hidden-imports/fixture.c "$root/xdg-shell.c" -lwayland-client -o "$root/fixture"
backend=$(find "$base/lib" -name headless-backend.so -print -quit)
modules=${backend%/*}
pids=()
trap 'for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; for p in "${pids[@]}"; do wait "$p" 2>/dev/null || true; done' EXIT
env XDG_RUNTIME_DIR="$root/runtime" LD_LIBRARY_PATH="$base/lib:$base/lib/weston" WESTON_MODULE_MAP="headless-backend.so=$backend;pixman-renderer.so=$modules/pixman-renderer.so;kiosk-shell.so=$base/lib/weston/kiosk-shell.so" "$base/bin/weston" --backend=headless --renderer=pixman --shell=kiosk --socket=test-parent --width=1280 --height=720 --no-config --idle-time=0 --log="$root/weston.log" >"$root/start.log" 2>&1 &
pids+=("$!")
for i in $(seq 1 80); do [ -S "$root/runtime/test-parent" ] && break; sleep .1; done
test -S "$root/runtime/test-parent"
env HOME="$root/home" XDG_RUNTIME_DIR="$root/runtime" XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data" XDG_CACHE_HOME="$root/cache" XDG_STATE_HOME="$root/state" WAYLAND_DISPLAY=test-parent DISPLAY= DBUS_SESSION_BUS_ADDRESS="unix:path=$root/runtime/no-session-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$root/runtime/no-system-bus" LIBGL_ALWAYS_SOFTWARE=1 __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json "$binary" >"$root/nested.log" 2>&1 &
pids+=("$!")
for i in $(seq 1 80); do grep -q 'mywm nested socket:' "$root/nested.log" && break; sleep .1; done
display=$(sed -n 's/^mywm nested socket: //p' "$root/nested.log"|head -1)
test -n "$display"
python3 integrations/hidden-imports/check.py "$root" "$display" "$root/fixture"
