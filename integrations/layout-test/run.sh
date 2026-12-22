#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
root="$PWD"
mkdir -p .tmp
tmp=$(mktemp -d "$root/.tmp/layout-test.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
xml=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/protocols/stable/xdg-shell/xdg-shell.xml' -print -quit)
test -n "$xml"
wayland-scanner client-header "$xml" "$tmp/xdg-shell.h"
wayland-scanner private-code "$xml" "$tmp/xdg-shell.c"
cc -I"$tmp" integrations/layout-test/client.c "$tmp/xdg-shell.c" -lwayland-client -o "$tmp/client"
mkdir -m 700 "$tmp/runtime" "$tmp/state" "$tmp/config"
XDG_RUNTIME_DIR="$tmp/runtime" XDG_STATE_HOME="$tmp/state" XDG_CONFIG_HOME="$tmp/config" MYWM_TEST_CLIENT="$tmp/client" cargo test --locked --bin mywm protocol_layout_acceptance -- --ignored --nocapture
