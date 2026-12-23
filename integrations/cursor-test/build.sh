#!/bin/sh
set -eu
# Run the resulting client only against an isolated test compositor, then
# move its pointer over the fixture window to exercise the cursor protocol.
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:-"$here/../../.tmp/cursor-client"}
base=${WAYLAND_PROTOCOLS_DIR:-$(pkg-config --variable=pkgdatadir wayland-protocols)}
mkdir -p "$out"
for spec in stable/xdg-shell/xdg-shell stable/tablet/tablet-v2 staging/cursor-shape/cursor-shape-v1; do
  n=${spec##*/}
  wayland-scanner client-header "$base/$spec.xml" "$out/$n.h"
  wayland-scanner private-code "$base/$spec.xml" "$out/$n.c"
done
cc -O2 -I"$out" "$here/fixture.c" "$out/xdg-shell.c" "$out/tablet-v2.c" "$out/cursor-shape-v1.c" $(pkg-config --cflags --libs wayland-client) -o "$out/fixture"
