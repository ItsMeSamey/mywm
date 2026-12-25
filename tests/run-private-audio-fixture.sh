#!/bin/bash
# Intended only as a gated subphase of the owned warm-binary test wrapper.
set -euo pipefail
umask 077
[[ ${MYWM_PRIVATE_AUDIO_FIXTURE_GRANTED:-0} == 1 && $(id -u) != 0 ]]
binary=$(realpath -e "${1:?exact warm binary test harness}")
ram=$(realpath -e "${2:?owned warm tmpfs target}")
root=$(cd "$(dirname "$0")/.." && pwd -P)
[[ -f "$binary" && -x "$binary" && "$binary" == "$ram/release/deps/"* && -O "$ram" && -d "$ram" && ! -L "$ram" ]]
[[ "$ram" == /dev/shm/* && $(stat -f -c %T "$ram") == tmpfs ]]
scratch="$ram/private-audio"
mkdir -m700 "$scratch"
# No host session, user home, device nodes, network or inherited variables.
# The outer transient service's cgroup is the final retirement boundary.
timeout --kill-after=5s 115s bwrap --unshare-all --die-with-parent --cap-drop ALL --clearenv \
 --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 \
 --dir /etc --ro-bind /etc/ld.so.cache /etc/ld.so.cache --proc /proc --dev /dev --tmpfs /dev/shm --tmpfs /tmp \
 --dir /run --dir /home --dir /root --dir /var \
 --bind "$scratch" /fixture --ro-bind "$binary" /fixture-test --ro-bind "$root/tests/private-audio-smoke.py" /fixture-script.py \
 --chdir /fixture --setenv HOME /fixture/home --setenv XDG_RUNTIME_DIR /fixture/runtime \
 --setenv XDG_CONFIG_HOME /fixture/config --setenv XDG_CACHE_HOME /fixture/cache --setenv XDG_DATA_HOME /fixture/data \
 --setenv XDG_STATE_HOME /fixture/state --setenv TMPDIR /fixture/tmp --setenv LANG C.UTF-8 --setenv LC_ALL C \
 --setenv PATH /usr/bin:/bin --setenv PIPEWIRE_RUNTIME_DIR /fixture/runtime --setenv PIPEWIRE_REMOTE pipewire-0 \
 --setenv PULSE_SERVER unix:/fixture/runtime/pulse/native --setenv PULSE_CLIENTCONFIG /fixture/pulse-client.conf \
 --setenv DBUS_SESSION_BUS_ADDRESS unix:path=/fixture/runtime/bus --setenv DBUS_SYSTEM_BUS_ADDRESS unix:path=/fixture/runtime/no-system-bus \
 --setenv MYWM_PRIVATE_AUDIO_TEST 1 /usr/bin/python3 -B /fixture-script.py
