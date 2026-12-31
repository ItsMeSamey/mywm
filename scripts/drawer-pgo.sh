#!/usr/bin/env bash
# Train MyWM's library only. Avoid synthetic weights in the KMS and driver code.
set -euo pipefail
cd "$(dirname "$0")/.."
./scripts/prepare-smithay.sh >&2
host=$(rustc -vV | sed -n 's/^host: //p')
profdata=${LLVM_PROFDATA:-$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata}
[[ -x "$profdata" ]] || { echo 'Install llvm-tools-preview with rustup' >&2; exit 1; }
pgo=$(mktemp -d "$PWD/.tmp/pgo.XXXXXXXX")
export RUSTC_WORKSPACE_WRAPPER="$pgo/rustc"
cat >"$RUSTC_WORKSPACE_WRAPPER" <<'WRAPPER'
#!/usr/bin/env bash
set -eu
case " $* " in
  *" --crate-name mywm "*" src/lib.rs "*|*" --crate-name train_drawer "*)
    set -- "$@" "-C$MYWM_PROFILE" ;;
esac
exec "$@"
WRAPPER
chmod +x "$RUSTC_WORKSPACE_WRAPPER"
export MYWM_PROFILE=profile-generate="$pgo/raw"
mkdir "$pgo/raw"
QT_NO_GUI_THREADPOOL=1 cargo run --locked --release --example train_drawer >&2
"$profdata" merge -o "$pgo/drawer.profdata" "$pgo/raw"
"$profdata" show --all-functions "$pgo/drawer.profdata" >"$pgo/functions"
grep -q 'quick_panel' "$pgo/functions"
export MYWM_PROFILE=profile-use="$pgo/drawer.profdata"
./scripts/build-qt-menu.sh --release
