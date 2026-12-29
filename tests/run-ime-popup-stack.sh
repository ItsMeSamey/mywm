#!/usr/bin/bash
# Real two-tile suggestion strip / interactive floating popup stack and lifecycle.
set -euo pipefail
if (( $# < 7 || $# > 8 )); then echo 'Usage: $0 empty-owned-artifact-dir mywm staged-mykb-and-client-root verified-independent-model-generation weston-prefix myfm-tests fixed|baseline [scale]' >&2; exit 2; fi
work=$(realpath "$1"); wm=$(realpath "$2"); package=$(realpath "$3"); generation=$(realpath "$4"); weston=$(realpath "$5"); harness=$(realpath "$6"); mode=$7; scale=${8:-1}
case "$mode" in fixed|baseline);; *)exit 2;;esac
case "$scale" in 1|1.5|2);; *)exit 2;;esac
[[ -d "$work" && $(stat -c %a "$work") == 700 && $(stat -c %u "$work") == "$(id -u)" && -z $(ls -A "$work") ]]
provider="$package/usr/bin/mykb"; library="$package/usr/lib/libmysync.so.1.0.0"
for executable in "$wm" "$provider" "$weston/bin/weston";do test -x "$executable";done
test -s "$package/usr/lib/mykb/libmykb-desktop.so" && test -s "$library"
[[ $(readlink "$package/usr/lib/libmysync.so.1") == libmysync.so.1.0.0 ]]
test -d "$package/usr/share/mykb" && test "$(basename "$generation")" = keyboard-model-v1 && test -f "$generation/catalog.json"
test -f "$harness/native_myfm_dnd.py";command -v ffmpeg >/dev/null
D=$(dirname "$(realpath "$0")"); build="$work/build"; mkdir -m700 "$build"
protocols=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-0.32.13/protocols' -type d -print -quit)
wlr=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/wayland-protocols-wlr-0.3.12/wlr-protocols/unstable/wlr-data-control-unstable-v1.xml' -print -quit)
test -n "$protocols" && test -n "$wlr"
for pair in "xdg-shell $protocols/stable/xdg-shell/xdg-shell.xml" "text-input-v3 $protocols/unstable/text-input/text-input-unstable-v3.xml" "wlr-data-control $wlr" "ext-data-control $protocols/staging/ext-data-control/ext-data-control-v1.xml" "primary-selection $protocols/unstable/primary-selection/primary-selection-unstable-v1.xml" "ext-session-lock $protocols/staging/ext-session-lock/ext-session-lock-v1.xml";do
 read -r name xml <<< "$pair";wayland-scanner client-header "$xml" "$build/$name.h";wayland-scanner private-code "$xml" "$build/$name.c"
done
editor="$build/editor"; locker="$build/lock-client"
cc -O2 -Wall -Wextra -I"$build" "$D/ime-popup-stack-editor.c" "$build/xdg-shell.c" "$build/text-input-v3.c" $(pkg-config --cflags --libs wayland-client) -o "$editor"
cc -O2 -DMYWM_GUI_SCOPE_FIXTURE -I"$build" "$D/primary-selection-wayland.c" "$D/scoped-data-control-wayland.c" "$build/"{xdg-shell,wlr-data-control,ext-data-control,primary-selection,ext-session-lock}.c $(pkg-config --cflags --libs wayland-client) -o "$locker"
sha256sum "$wm" "$provider" "$package/usr/lib/mykb/libmykb-desktop.so" "$library" "$generation/catalog.json" "$editor" "$locker" "$D/ime-popup-stack-smoke.py"
w="$work/run";mkdir -m700 "$w";mkdir -p "$w/data/mykb/keyboard-models/keyboard-model-v1";width=1600;geometry=0
if [[ "$scale" == 2 ]]; then width=600;geometry=7;fi
systemd-run --user --scope --quiet -p MemoryMax=1500M -p MemorySwapMax=0 -p CPUQuota=100% bwrap --unshare-all --cap-drop ALL --new-session --die-with-parent --clearenv --tmpfs / --overlay-src /usr --overlay-src "$package/usr" --ro-overlay /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --dev /dev --proc /proc --tmpfs /dev/shm --tmpfs /run --tmpfs /tmp --dir /etc --ro-bind /etc/fonts /etc/fonts --ro-bind /etc/passwd /etc/passwd --ro-bind /etc/group /etc/group --ro-bind /etc/nsswitch.conf /etc/nsswitch.conf --ro-bind /etc/machine-id /etc/machine-id --dir /code --ro-bind "$wm" /code/mywm --ro-bind "$editor" /code/editor --ro-bind "$locker" /code/lock-client --ro-bind "$D/ime-popup-stack-smoke.py" /code/driver --ro-bind "$harness" /code/tests --ro-bind "$weston" /weston --bind "$w" /f --ro-bind "$generation" /f/data/mykb/keyboard-models/keyboard-model-v1 --setenv HOME /f --setenv PATH /usr/bin --setenv TMPDIR /f --setenv LC_ALL C.UTF-8 --setenv TEST_SCALE "$scale" --setenv TEST_WIDTH "$width" --setenv MODE "$mode" --setenv GEOMETRY_ORIGIN "$geometry" --setenv PARENT_PID "$(readlink /proc/self/ns/pid)" --setenv PARENT_MNT "$(readlink /proc/self/ns/mnt)" --setenv PARENT_NET "$(readlink /proc/self/ns/net)" --chdir / -- python3 -B /code/driver
