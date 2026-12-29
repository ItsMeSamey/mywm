#!/usr/bin/bash
# Exact packaged MyFM and normal MyWM inputs, two isolated native sessions.
set -euo pipefail
if (( $# != 7 )); then
  echo "Usage: $0 empty-owned-artifact-dir mywm myfm myfm-core weston-prefix myfm-tests compiled-qt-dnd-client" >&2
  exit 2
fi
work=$(realpath "$1"); wm=$(realpath "$2"); gui=$(realpath "$3"); core=$(realpath "$4")
weston=$(realpath "$5"); tests=$(realpath "$6"); qt=$(realpath "$7"); driver=$(dirname "$(realpath "$0")")/super-drag-myfm-smoke.py
[[ -d "$work" && $(stat -c %a "$work") == 700 && $(stat -c %u "$work") == "$(id -u)" && -z $(ls -A "$work") ]]
for executable in "$wm" "$gui" "$core" "$weston/bin/weston" "$qt"; do test -x "$executable"; done
test -f "$tests/native_myfm_dnd.py"
sha256sum "$wm" "$gui" "$core" "$qt" "$driver" "$tests/native_myfm_dnd.py"
for mode in local controls; do
  owned="$work/$mode"; mkdir -m700 "$owned"
  bwrap --unshare-all --new-session --die-with-parent --clearenv --cap-drop ALL \
    --tmpfs / --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 \
    --dev /dev --proc /proc --tmpfs /dev/shm --tmpfs /run --tmpfs /tmp --dir /etc \
    --ro-bind /etc/fonts /etc/fonts --ro-bind /etc/passwd /etc/passwd --ro-bind /etc/group /etc/group \
    --ro-bind /etc/nsswitch.conf /etc/nsswitch.conf --ro-bind /etc/machine-id /etc/machine-id \
    --dir /code --ro-bind "$gui" /code/myfm --ro-bind "$core" /code/myfm-core --ro-bind "$wm" /code/mywm \
    --ro-bind "$driver" /code/driver --ro-bind "$qt" /code/qt-dnd-client --ro-bind "$tests" /code/tests \
    --ro-bind "$weston" /weston --bind "$owned" /f --setenv HOME /f --setenv TMPDIR /f --setenv PATH /usr/bin \
    --setenv LC_ALL C.UTF-8 --setenv XDG_CONFIG_HOME /f/config --setenv XDG_RUNTIME_DIR /f/run --setenv XDG_DATA_HOME /f/data \
    --setenv PARENT_PID "$(readlink /proc/self/ns/pid)" --setenv PARENT_MNT "$(readlink /proc/self/ns/mnt)" \
    --setenv PARENT_NET "$(readlink /proc/self/ns/net)" --chdir /f -- /usr/bin/bash -c \
    'set -eu;test "$(ip -o link show|wc -l)" = 1;test -z "$(ip route show default)";test -z "$(ip -6 route show default)";exec /usr/bin/python3 -B /code/driver "$1"' runner "$mode"
done
