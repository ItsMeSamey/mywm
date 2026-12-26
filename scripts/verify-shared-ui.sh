#!/bin/bash
# SPDX-License-Identifier: MIT
# Exact generated native UI source; optional source checkout verification.
set -euo pipefail
cd "$(dirname "$0")/.."
sha256sum --strict -c src/ui/shared.sha256
if (($# == 0));then exit 0;fi
[[ $# == 1 ]];root=$(realpath -e "$1");[[ -d "$root" && ! -L "$root" ]]
# Verify ancestry pin and exact source bytes before invoking the optional exporter.
commit=$(sed -n 's/^commit=//p' src/ui/shared.pin);tree=$(sed -n 's/^tree=//p' src/ui/shared.pin)
[[ "$commit" =~ ^[0-9a-f]{40}$ && "$tree" =~ ^[0-9a-f]{40}$ && $(git -C "$root" rev-parse HEAD) == "$commit" && $(git -C "$root" rev-parse HEAD^{tree}) == "$tree" ]]
for name in native/applications/mywm/quick_panel.json scripts/export_mywm_native.py native/applications/mywm/LICENSE;do
 hash=$(awk -v n="$name" '$2==n{print $1}' src/ui/shared.pin)
 [[ "$hash" =~ ^[0-9a-f]{64}$ && -f "$root/$name" && ! -L "$root/$name" ]]
 printf '%s  %s\n' "$hash" "$root/$name"|sha256sum --strict -c -
 git -C "$root" show "$commit:$name"|cmp -s - "$root/$name"
done
python3 -I -B "$root/scripts/export_mywm_native.py"|cmp -s - src/ui/shared.rs
cmp "$root/native/applications/mywm/LICENSE" LICENSE
echo MYWM_SHARED_UI_EXACT_SOURCE_PASS
