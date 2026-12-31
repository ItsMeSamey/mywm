#!/usr/bin/env bash
# Stage the exact shared libraries selected by Cargo alongside the executable.
set -euo pipefail
cd "$(dirname "$0")/.."
./scripts/prepare-smithay.sh >&2
cargo rustc --locked --bin mywm --features qt-menu --message-format=json-render-diagnostics "$@" -- -C link-arg=-Wl,-z,pack-relative-relocs |
python3 -c '
import json, pathlib, shutil, sys
libraries = {}
exe = None
for line in sys.stdin:
    msg = json.loads(line)
    if msg["reason"] == "build-script-executed":
        for lib in ("libmywm_menu.so", "libmywm_stream.so"):
            src = pathlib.Path(msg["out_dir"]) / lib
            if src.is_file():
                libraries[lib] = src
    if msg.get("executable") and msg["target"]["name"] == "mywm":
        exe = pathlib.Path(msg["executable"])
if not exe or len(libraries) != 2:
    sys.exit("Missing MyWM executable or shared library")
for name, src in libraries.items():
    dest = exe.with_name(name)
    tmp = dest.with_suffix(".so.tmp")
    shutil.copy2(src, tmp)
    tmp.replace(dest)
print(exe)
'
