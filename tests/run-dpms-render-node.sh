#!/bin/bash
# Run only after an exclusive GPU benchmark grant. Never use a KMS card.
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(realpath "${1:?compiled mywm Rust test binary}")
node=$(realpath "${MYWM_TEST_RENDER_NODE:?explicit Intel render node}")
[[ $node =~ ^/dev/dri/renderD[0-9]+$ ]]
[[ $(cat "/sys/class/drm/${node##*/}/device/vendor") = 0x8086 ]]
repo=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
mkdir -p "$repo/.tmp"
work=$(mktemp -d "$repo/.tmp/dpms-clean.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir -m700 -p "$work/home" "$work/config" "$work/data" "$work/state" "$work/cache" "$work/runtime"
bwrap --ro-bind / / --bind "$work" "$work" --dev /dev --dir /dev/dri --dev-bind "$node" "$node" \
  --tmpfs /dev/shm --tmpfs /tmp --tmpfs /run/user --proc /proc --unshare-pid --unshare-ipc --unshare-net --die-with-parent \
  env -u DISPLAY -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u LIBGL_ALWAYS_SOFTWARE -u MY_WM_SPATIAL_BLUR \
  HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" XDG_STATE_HOME="$work/state" XDG_CACHE_HOME="$work/cache" XDG_RUNTIME_DIR="$work/runtime" \
  DBUS_SESSION_BUS_ADDRESS="unix:path=$work/runtime/no-dbus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$work/runtime/no-system" \
  MYWM_TEST_RENDER_NODE="$node" __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json \
  sh -c 'binary="$1"; set -- /dev/dri/*; [ "$#" = 1 ] && [ "$1" = "$MYWM_TEST_RENDER_NODE" ] && [ -c "$1" ] && [ ! -e /dev/nvidiactl ] && [ ! -e /dev/snd ] && exec "$binary" native::display_cleanup::tests::dpms_retired_gbm_targets_are_drained_without_touching_live_owner --exact --ignored --nocapture --test-threads=1' sh "$binary"
