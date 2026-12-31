#!/usr/bin/bash
# Actual nested rendering of synthetic wl_data_device drag surface; no live display.
set -euo pipefail
umask 077
driver=private-drag-frame-smoke.py
if [[ ${1:-} == --launcher-stall ]]; then
  driver=launcher-stall-smoke.py
  shift
fi
if (( $# != 5 )); then
  echo "Usage: $0 [--launcher-stall] empty-owned-artifact-dir debug-mywm expected-mywm-sha256 weston-prefix xdg-shell.xml" >&2
  exit 2
fi
work=$(realpath "$1");wm=$(realpath "$2");expected=$3;weston=$(realpath "$4");xml=$(realpath "$5")
tests=$(dirname "$(realpath "$0")")
[[ -d "$work" && $(stat -c %a "$work") == 700 && $(stat -c %u "$work") == "$(id -u)" && -z $(ls -A "$work") ]]
[[ "$expected" =~ ^[0-9a-f]{64}$ && $(sha256sum "$wm"|cut -d' ' -f1) == "$expected" ]]
test -x "$wm";test -x "$weston/bin/weston";test -f "$xml"
mkdir -m700 "$work/build" "$work/runtime" "$work/tmp"
b="$work/build"
sha256sum "$wm" "$weston/bin/weston" "$xml" "$tests"/{raw-workspace-client.c,raw-workspace-smoke.py,private_headless.py,private_drag_frame_reader.py} "$tests/$driver"
wayland-scanner client-header "$xml" "$b/xdg-shell.h"
wayland-scanner private-code "$xml" "$b/xdg-shell.c"
cc -O2 -I"$b" $(pkg-config --cflags wayland-client) "$tests/raw-workspace-client.c" "$b/xdg-shell.c" $(pkg-config --libs wayland-client) -o "$b/raw-client"
sha256sum "$b/raw-client"
exec bwrap --unshare-all --new-session --die-with-parent --clearenv --cap-drop ALL --tmpfs / \
 --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 \
 --dev /dev --proc /proc --tmpfs /dev/shm --tmpfs /run --bind "$work/tmp" /tmp --dir /etc \
 --ro-bind /etc/fonts /etc/fonts --ro-bind /etc/passwd /etc/passwd --ro-bind /etc/group /etc/group \
 --ro-bind /etc/nsswitch.conf /etc/nsswitch.conf --ro-bind /etc/machine-id /etc/machine-id \
 --dir /work --bind "$work/runtime" /work/run --dir /inputs --ro-bind "$weston" /weston \
 --ro-bind "$wm" /inputs/mywm --ro-bind "$b/raw-client" /inputs/raw-client \
 --ro-bind "$tests/private_headless.py" /inputs/private_headless.py --ro-bind "$tests/raw-workspace-smoke.py" /inputs/raw-workspace-smoke.py \
 --ro-bind "$tests/$driver" /inputs/driver.py --ro-bind "$tests/private_drag_frame_reader.py" /inputs/private_drag_frame_reader.py \
 --setenv HOME /work/run --setenv PATH /usr/bin --setenv LC_ALL C.UTF-8 --setenv TMPDIR /work/run \
 --setenv MYWM_TEST_PARENT_MNT_NS "$(readlink /proc/self/ns/mnt)" --setenv MYWM_TEST_PARENT_PID_NS "$(readlink /proc/self/ns/pid)" \
 --chdir /work/run -- /bin/bash -ec 'test ! -e /home;test ! -e /dev/dri;test ! -e /dev/nvidiactl;test ! -e /dev/snd;test "$(ip -o link show|wc -l)" = 1;exec python3 -B /inputs/driver.py /work/run /weston /inputs/mywm /inputs/raw-client'
