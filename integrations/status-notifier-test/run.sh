#!/bin/sh
# Explicitly supplied candidate binary and already built tiny Qt fixture.
# Never use the real session bus, desktop, or process list.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
host=$(realpath "${1:?candidate mywm}")
client=$(realpath "${2:?compiled Qt fixture}")
mkdir -p "$root/.tmp"
work=$(mktemp -d "$root/.tmp/status-notifier-test.XXXXXX")
chmod 700 "$work"
jobs=""
cleanup(){
 for job in $jobs; do kill "$job" 2>/dev/null || :; done
 for job in $jobs; do wait "$job" 2>/dev/null || :; done
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
export MYWM_SNI_FIXTURE_DIR="$work" DBUS_SESSION_BUS_ADDRESS="unix:path=$work/bus"
export HOME="$work" XDG_CONFIG_HOME="$work/config" XDG_RUNTIME_DIR="$work/runtime" QT_QPA_PLATFORM=offscreen
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET QT_QPA_PLATFORMTHEME
mkdir -m700 "$XDG_RUNTIME_DIR"
dbus-daemon --session --nofork --address="$DBUS_SESSION_BUS_ADDRESS" >"$work/dbus.log" 2>&1 &
jobs="$! $jobs"
n=0; until [ -S "$work/bus" ]; do n=$((n+1)); test "$n" -lt 100; sleep .05; done
"$host" --status-notifier-test-host >"$work/host.log" 2>&1 &
jobs="$! $jobs"
n=0
until busctl --address="$DBUS_SESSION_BUS_ADDRESS" get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher IsStatusNotifierHostRegistered 2>/dev/null | grep -q 'b true'; do n=$((n+1)); test "$n" -lt 100; sleep .05; done
"$client" >"$work/client.log" 2>&1 &
client_pid=$!; jobs="$client_pid $jobs"
n=0
until grep -q '^SNI \["MyWM synthetic background"\]' "$work/host.log"; do n=$((n+1)); test "$n" -lt 100; sleep .05; done
wait "$client_pid"
n=0; until grep -q '^SNI \[\]$' "$work/host.log"; do n=$((n+1)); test "$n" -lt 100; sleep .05; done
printf 'SNI real Qt registration and owner-exit PASS\n'
