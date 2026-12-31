#!/bin/sh
# Linux, Qt 6 Widgets and Quick development packages. Pass a directory of
# 1-0.png through 1-21.png from the drawer fixture and an even frame count.
set -eu
frames=${1:-}
count=${2:-100}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
src=$(dirname "$0")/qt-drawer-bench.cpp
export QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QSG_RENDER_LOOP=basic
export QT_SCALE_FACTOR=1 QT_NO_GUI_THREADPOOL=1
if [ -z "$frames" ]; then
    frames="$tmp/frames"
    mkdir "$frames"
    cargo run --locked --example train_drawer -- "$frames"
fi
pkg-config --modversion Qt6Widgets Qt6Quick
for backend in widgets quick; do
    mkdir "$tmp/$backend"
    case "$backend" in
        widgets) module=Qt6Widgets; flag= ;;
        quick) module=Qt6Quick; flag=-DQUICK ;;
    esac
    "${CXX:-c++}" -std=c++17 -O3 -fPIC -DNDEBUG $flag "$src" -o "$tmp/$backend/run" \
        $(pkg-config --cflags --libs-only-L "$module") -l:lib${module}.so.6 -l:libQt6Gui.so.6 -l:libQt6Core.so.6
    timeout 60 "$tmp/$backend/run" "$frames" "$count" "$tmp/$backend"
done
for phase in full selection; do
    cmp "$tmp/widgets/$phase" "$tmp/quick/$phase"
    echo "$phase pixels identical"
done
if cmp -s "$tmp/widgets/full" "$tmp/widgets/selection"; then
    echo "Selection did not change" >&2
    exit 1
fi
