#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
fixture_dir="$PWD/integrations/hidden-imports"
binary=$(realpath "$1"); base=$(realpath "$2"); node=$(realpath "$3")
test "$binary" != /usr/bin/mywm
case "$node" in /dev/dri/renderD[0-9]*) ;; *) echo "render node required; do not use a DRM card"; exit 2;; esac
test -c "$node"
root=$(mktemp -d "$PWD/.tmp/dmabuf-shared-run.XXXXXX")
root=$(realpath "$root")
mkdir -p "$root"/{runtime,home,config,data,cache,state}
chmod 700 "$root/runtime"
# Build the fixture from pinned Cargo protocol definitions; no generated code
# or binaries are checked in. Only the selected render node is opened.
registry="${CARGO_HOME:-$HOME/.cargo}/registry/src"
xdg=$(find "$registry" -path '*/protocols/stable/xdg-shell/xdg-shell.xml' -print -quit)
dma=$(find "$registry" -path '*/protocols/stable/linux-dmabuf/linux-dmabuf-v1.xml' -print -quit)
test -n "$xdg" && test -n "$dma"
wayland-scanner client-header "$xdg" "$root/xdg-shell.h"
wayland-scanner private-code "$xdg" "$root/xdg-shell.c"
wayland-scanner client-header "$dma" "$root/linux-dmabuf.h"
wayland-scanner private-code "$dma" "$root/linux-dmabuf.c"
cc -O2 -I"$root" "$fixture_dir/dmabuf_fixture.c" "$root/xdg-shell.c" "$root/linux-dmabuf.c" $(pkg-config --cflags --libs gbm libdrm wayland-client) -o "$root/fixture"
pids=()
trap 'for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; for p in "${pids[@]}"; do wait "$p" 2>/dev/null || true; done' EXIT
backend=$(find "$base/lib" -name headless-backend.so -print -quit); modules=${backend%/*}
env XDG_RUNTIME_DIR="$root/runtime" LD_LIBRARY_PATH="$base/lib:$base/lib/weston" WESTON_MODULE_MAP="headless-backend.so=$backend;pixman-renderer.so=$modules/pixman-renderer.so;kiosk-shell.so=$base/lib/weston/kiosk-shell.so" "$base/bin/weston" --backend=headless --renderer=pixman --shell=kiosk --socket=test-parent --width=1280 --height=720 --no-config --idle-time=0 --log="$root/weston.log" >"$root/start.log" 2>&1 &
pids+=("$!")
for i in $(seq 1 80); do [ -S "$root/runtime/test-parent" ] && break; sleep .1; done
test -S "$root/runtime/test-parent"
# Private session; EGL may fall back to software. The real GBM buffer
# is allocated on the specified render node; no desktop socket is used.
vendor_args=()
if [ -n "${MYWM_TEST_EGL_VENDOR:-}" ]; then vendor_args+=( "__EGL_VENDOR_LIBRARY_FILENAMES=$MYWM_TEST_EGL_VENDOR" ); fi
env -u LIBGL_ALWAYS_SOFTWARE -u __EGL_VENDOR_LIBRARY_FILENAMES "${vendor_args[@]}" HOME="$root/home" XDG_RUNTIME_DIR="$root/runtime" XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data" XDG_STATE_HOME="$root/state" XDG_CACHE_HOME="$root/cache" WAYLAND_DISPLAY=test-parent DISPLAY= DBUS_SESSION_BUS_ADDRESS="unix:path=$root/runtime/no-session-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$root/runtime/no-system-bus" "$binary" >"$root/nested.log" 2>&1 &
pids+=("$!")
for i in $(seq 1 80); do grep -q 'mywm nested socket:' "$root/nested.log" && break; sleep .1; done
display=$(sed -n 's/^mywm nested socket: //p' "$root/nested.log"|head -1)
test -n "$display"
test -S "$root/runtime/$display"
grep 'DMA-BUF:' "$root/nested.log" || true
python3 "$fixture_dir/dmabuf_check.py" "$root" "$display" "$root/fixture" "$node"
