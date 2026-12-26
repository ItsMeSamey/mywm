#!/usr/bin/bash
# Independent MyWM public hosted CPU-only qualification. Dormant until
# an independently reviewed manual workflow binds immutable source literals.
set -euo pipefail;umask 077
export LC_ALL=C TZ=UTC
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 MAKEFLAGS=-j1
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS DBUS_SYSTEM_BUS_ADDRESS MY_WM_TEST_MPRIS HTTP_PROXY HTTPS_PROXY ALL_PROXY http_proxy https_proxy all_proxy SSH_AUTH_SOCK GIT_ASKPASS SSH_ASKPASS
E=/out/evidence;P=/out/package;W=/work;I=/input
[[ $# == 1 && ${MYWM_CI_REVIEWED_SOURCE_GRANTED:-} =~ ^[a-f0-9]{40}$ && $(cat "$I/source.commit") == "$MYWM_CI_REVIEWED_SOURCE_GRANTED" ]]
[[ -d "$E" && -d "$P" && ! -L "$E" && ! -L "$P" ]]
cgroup_guard(){
 [[ $(cat /sys/fs/cgroup/memory.max) == 10737418240 && $(cat /sys/fs/cgroup/memory.swap.max) == 0 ]]
 read -r quota period </sys/fs/cgroup/cpu.max
 [[ $quota =~ ^[0-9]+$ && $period =~ ^[0-9]+$ && "$period" -gt 0 && "$quota" -eq $((4*period)) ]]
}
cgroup_final(){
 { for f in memory.current memory.peak memory.max memory.swap.max memory.events cpu.max;do printf '%s\n' "$f";cat "/sys/fs/cgroup/$f";done; } >"$E/cgroup-final.log"
}
cgroup_guard
gate(){
 local need=$1 diskneed=$2 m limit current rest disk
 m=$(awk '/^MemAvailable:/{print $2}' /proc/meminfo);limit=$(cat /sys/fs/cgroup/memory.max);current=$(cat /sys/fs/cgroup/memory.current)
 [[ "$m" =~ ^[0-9]+$ && "$current" =~ ^[0-9]+$ ]]
 if [[ "$limit" != max ]];then [[ "$limit" =~ ^[0-9]+$ && "$limit" -gt "$current" ]];rest=$(((limit-current)/1024));((rest>=m))||m=$rest;fi
 disk=$(df -Pk "$W"|awk 'END{print $4}');printf 'available_kib=%s need=%s disk_kib=%s need=%s\n' "$m" "$need" "$disk" "$diskneed" >>"$E/resource.log"
 [[ "$m" -ge "$need" && "$disk" -ge "$diskneed" ]]
}
if [[ ${1:-} == bootstrap ]]; then
 [[ $(id -u) == 0 && "$BUILD_UID" =~ ^[0-9]+$ && "$BUILD_GID" =~ ^[0-9]+$ && "$BUILD_UID" -ge 1000 && "$BUILD_UID" -le 60000 && "$BUILD_GID" -ge 1000 && "$BUILD_GID" -le 60000 ]]
 # Root creates only signed-package bootstrap logs. Keep them readable by
 # the exact runner/build UID even when bootstrap exits before the builder.
 readable_root_logs(){
  find "$E" -maxdepth 1 -type f -uid 0 -exec chown "$BUILD_UID:$BUILD_GID" {} +
 }
 trap 'rc=$?;trap - EXIT;cgroup_final || rc=1;readable_root_logs || rc=1;exit "$rc"' EXIT
 (cd /input;sha256sum --strict -c input.sha256)
 mkdir -m700 "$W" "$W/source" "$W/home" "$W/runtime"
 mkdir -m700 /dev/shm/mywm-ci-tmp
 [[ $(stat -f -c %T /dev/shm/mywm-ci-tmp) == tmpfs ]]
 gate 4718592 8388608
 printf '%s  %s\n' d8ab4212ef78c63da26675c482ab484666866468d98b59a01b3fbe662d405415 /input/base166.txt e67b0ad5ba7432e3184484b04bacac310eff75c8f981449591adb7962ef7fc78 /input/arch-package-closure.txt|sha256sum --strict -c -
 pacman -Q|LC_ALL=C sort >"$E/base-inventory.log";cmp /input/base166.txt "$E/base-inventory.log"
 # Only the official immutable ALA snapshot, standard Arch package signatures.
 # No host pacman database, keys, user package sources, or privileged mounts.
 cat >"$W/pacman.conf" <<'CONF'
[options]
Architecture = auto
SigLevel = Required DatabaseOptional TrustedOnly
LocalFileSigLevel = Required TrustedOnly
[core]
Server = https://archive.archlinux.org/repos/2026/12/26/core/os/x86_64
[extra]
Server = https://archive.archlinux.org/repos/2026/12/26/extra/os/x86_64
CONF
 pacman --config "$W/pacman.conf" -Syy --noconfirm >"$E/pkg-db.log" 2>&1
 printf '%s  %s\n' 0afbb43cfc04b4d676e626015756d2f7af6dc87c418e4f00c5d622859e9396c2 /var/lib/pacman/sync/core.db 0170d5b41c97b2e746f845a4abdd9bcc54bae8f4fd54913afed224898e58f447 /var/lib/pacman/sync/extra.db|sha256sum --strict -c - >"$E/pkg-db.sha256.log"
 mapfile -t names < <(sed -E 's/-[^-]+-[^-]+-[^-]+$//' /input/arch-package-closure.txt)
 [[ ${#names[@]} == 347 && $(printf '%s\n' "${names[@]}"|sort -u|wc -l) == 347 ]]
 pacman --config "$W/pacman.conf" -Su --needed --noconfirm "${names[@]}" >"$E/pkg-install.log" 2>&1
 python3 -I -B - <<'PY' >"$E/bootstrap-toolchain-closure.log"
import pathlib as P
expected=set(P.Path('/input/arch-package-closure.txt').read_text().splitlines())
actual=set()
for f in P.Path('/var/lib/pacman/local').glob('*/desc'):
 a=f.read_text().splitlines()
 get=lambda k:a[a.index('%'+k+'%')+1]
 actual.add(get('NAME')+'-'+get('VERSION')+'-'+get('ARCH'))
assert len(expected)==347
assert actual==expected, (sorted(expected-actual),sorted(actual-expected))
for row in sorted(actual):print(row)
PY
 python3 -I -B /input/verify-source.py "$W/source" >"$E/source-verify.log"
 # Ordinary container root setup ends here. Actual build/tests unprivileged.
 ! getent passwd "$BUILD_UID" >/dev/null
 if ! getent group "$BUILD_GID" >/dev/null;then groupadd -g "$BUILD_GID" mywm-builder;fi
 useradd -M -u "$BUILD_UID" -g "$BUILD_GID" -d "$W/home" -s /usr/bin/bash mywm-builder
 # /work itself must remain private and be traversable by the builder;
 # the builder also writes the exact public archive under this private root.
 chown "$BUILD_UID:$BUILD_GID" "$W"
 chown -R "$BUILD_UID:$BUILD_GID" "$W/source" "$W/home" "$W/runtime"
 chown "$BUILD_UID:$BUILD_GID" /dev/shm/mywm-ci-tmp "$E" "$P"
 readable_root_logs;trap - EXIT
 exec setpriv --reuid="$BUILD_UID" --regid="$BUILD_GID" --init-groups --no-new-privs \
  env -i PATH=/usr/bin:/bin HOME="$W/home" LC_ALL=C.UTF-8 TMPDIR=/dev/shm/mywm-ci-tmp \
  XDG_RUNTIME_DIR="$W/runtime" XDG_CONFIG_HOME="$W/home/config" XDG_CACHE_HOME="$W/home/cache" \
  XDG_DATA_HOME="$W/home/data" XDG_STATE_HOME="$W/home/state" \
  MYWM_CI_REVIEWED_SOURCE_GRANTED="$MYWM_CI_REVIEWED_SOURCE_GRANTED" \
  CARGO_HOME="$W/home/cargo" CARGO_BUILD_JOBS=1 MAKEFLAGS=-j1 \
  /usr/bin/bash "$W/source/ci/mywm-arch-qualification.sh" build
fi
[[ $1 == build && $(id -u) != 0 && $(awk '/^CapEff:/{print $2}' /proc/self/status) == 0000000000000000 ]]
[[ ${HOME:-} == /work/home && ${CARGO_HOME:-} == /work/home/cargo && ${TMPDIR:-} == /dev/shm/mywm-ci-tmp && ${XDG_RUNTIME_DIR:-} == /work/runtime ]]
trap 'rc=$?;trap - EXIT;cgroup_final || rc=1;exit "$rc"' EXIT
ulimit -c 0
cd "$W/source"
[[ ! -e .tmp && ! -e target && ! -L .tmp && ! -L target && $(stat -f -c %T "$TMPDIR") == tmpfs ]]
verify_product(){
 python3 -I -B - <<'PYV'
import pathlib as P,hashlib as H,stat
root=P.Path('/work/source');pin=root/'ci/product-tree.pin';expected={}
for line in pin.read_bytes().splitlines():
 meta,n=line.split(b'\t');mode,kind,oid=meta.decode().split();rel=P.PurePosixPath(n.decode());assert kind=='blob' and mode in ('100644','100755') and not rel.is_absolute() and '..' not in rel.parts and rel not in expected;expected[rel]=(mode,oid)
assert len(expected)==177
for rel,(mode,oid) in expected.items():
 p=root/rel;s=p.lstat();assert stat.S_ISREG(s.st_mode) and not p.is_symlink() and p.resolve()==p.absolute() and bool(s.st_mode&stat.S_IXUSR)==(mode=='100755')
 b=p.read_bytes();assert H.sha1(f'blob {len(b)}\0'.encode()+b).hexdigest()==oid,rel
print('WM56_EXACT_PRODUCT_TREE_177_PASS')
PYV
}
verify_product >"$E/product-before.log"
sha256sum --strict -c - <<'PINS'
64c961d7e9cc574ce05029e8fb273f901e6e77de80f64cb06d6a05c6847dc707  PKGBUILD
739335fcd0ca62942b7325c54c91d78096c4a078965fda3e703556d09f2728c7  .SRCINFO
1401da4c20af22542499b05b308def2a3892af660c747c77ec762c2064667e86  Cargo.toml
9664463a3d90c2e2567083617223bfda4e347d4a80c37d1faa200adfdfd2a0f3  Cargo.lock
857169fd354c2b157115f441092b00e952d10f711bce92a02c434ed5f791e345  build.rs
144e207e0979ae2cd3b31bda22621d496925727de4ccfcace49ab93ad9f70a46  scripts/prepare-smithay.sh
f4a05d505dc040e6f2f0ee92c00aa2190ef9f50db860990b06cf4c2e39f3fb8b  scripts/verify-shared-ui.sh
390cb905805015204b8bbdd351b02b6cf56b17364b1d1c77d35e758f0472a7ef  src/ui/shared.pin
0d2222f7333e24e50e1cd9bee689e5307f10d36acdf440804df55aa06afbfcca  src/ui/shared.sha256
e182abfbaa937ddc2c1b3ced33b228fee45db3ae77e9f21c1c221c04b6d04eca  src/ui/shared.rs
PINS
printf '%s  %s\n' eb6da3f26d845c2a4acb8dc4e9414f7e989d4283e0f10020b9a4ea9e52952ccd ci/product-tree.pin e67b0ad5ba7432e3184484b04bacac310eff75c8f981449591adb7962ef7fc78 ci/arch-package-closure.txt 8eb004a130c61c6245b79d99d44153ff4033a3c79156cb030eb54bfe5101d16e ci/package.entries.pin e53d7c37a5bcf073c8bda71a689932e9619f5371c0f7a0891fbbe30d50ee7959 ci/package.metadata.pin 0dabc48cbb410760933236b5992c8f465637b0899521ad017b613125a3c8c9ff ci/package.needed.pin|sha256sum --strict -c -
[[ $(grep -xc pkgrel=56 PKGBUILD) == 1 && $(grep -Fc 'pkgrel = 56' .SRCINFO) == 1 ]]
makepkg --printsrcinfo >"$E/actual.SRCINFO";cmp .SRCINFO "$E/actual.SRCINFO"
# The build image/snapshot is exactly the prior55 and MyFM54 observed 347-row
# package closure. It is a build environment, not all installed desktop deps.
python3 -I -B - <<'PYV' >"$E/toolchain-closure.log"
import pathlib as P
expected=set(P.Path('ci/arch-package-closure.txt').read_text().splitlines());actual=set()
for f in P.Path('/var/lib/pacman/local').glob('*/desc'):
 a=f.read_text().splitlines();get=lambda k:a[a.index('%'+k+'%')+1];actual.add(get('NAME')+'-'+get('VERSION')+'-'+get('ARCH'))
assert len(expected)==347 and actual==expected
for row in sorted(actual):print(row)
PYV
{ rustc -Vv;cargo -V;gcc --version;ld --version;makepkg --version; } >"$E/tools.log"
mkdir -m700 .tmp
./scripts/verify-shared-ui.sh >"$E/shared-input.log" 2>&1
gate 4718592 8388608
# Only ordinary public dependency acquisition in the trusted CI environment.
# No alternate routing for the blocked standalone wire experiment.
curl --disable --proto '=https' --fail --silent --show-error --connect-timeout 10 --max-time 60 --max-filesize 2097152 --output .tmp/smithay-0.7.0.crate https://static.crates.io/crates/smithay/smithay-0.7.0.crate
printf '%s  %s\n' 740cea6927892bc182d5bf70c8f79806c8bc9f68f2fb96e55a30be171b63af98 .tmp/smithay-0.7.0.crate|sha256sum --strict -c - >"$E/smithay-archive.log"
verify_vendor(){
 [[ $(cat .tmp/smithay-0.7.0/.mywm-patch) == 4cfcfe4116c62d3e6c1d5940bdbd3bbf08ca9c17ace461e16b33f09ca27ca4c7 ]]
 printf '%s  %s\n' b4f7097c08c850f5c04bf8686856fa6c2590b1529306ca9293e0c3ded980bf07 .tmp/smithay-0.7.0/src/backend/renderer/element/memory.rs 689855afa4e22d385ce81c0303fe9316561c6c56d437a726376a1962e9472c39 .tmp/smithay-0.7.0/src/backend/renderer/utils/wayland.rs 75f4cb396c73acd1ee2ba982890ce704007d665ad93f9bc637828e1b803ec157 .tmp/smithay-0.7.0/src/backend/renderer/gles/mod.rs|sha256sum --strict -c -
}
./scripts/prepare-smithay.sh >"$E/vendor-prepare.log" 2>&1;verify_vendor >"$E/vendor-before.log"
python3 -I -B - <<'PYL'
import pathlib as P,tomllib
p=tomllib.loads(P.Path('Cargo.lock').read_text())['package']
assert len(p)==296 and sum('checksum' in x for x in p)==294
assert all((x.get('source')=='registry+https://github.com/rust-lang/crates.io-index' and len(x['checksum'])==64) or ('source' not in x and 'checksum' not in x) for x in p)
PYL
cargo fetch --locked --target x86_64-unknown-linux-gnu >"$E/cargo-fetch.log" 2>&1
export CARGO_NET_OFFLINE=true
cargo metadata --locked --offline --filter-platform x86_64-unknown-linux-gnu --format-version=1 >/dev/null
# Existing exact policy16 extraction once, no standalone bounded wire crate.
python3 -I -B tests/retired-texture-policy.py >"$E/retired-texture-policy.log" 2>&1
[[ $(grep -Ec '^test result: ok\. 16 passed; 0 failed; 0 ignored;' "$E/retired-texture-policy.log") == 1 ]]
gate 4718592 3670016
cargo build --release --locked --offline --jobs 1 >"$E/build.log" 2>&1
install -m644 target/release/mywm "$E/retained-mywm";cmp target/release/mywm "$E/retained-mywm";(cd "$E";sha256sum retained-mywm >linked.sha256)
PKGDEST="$P" makepkg --repackage --nodeps --nocheck --noconfirm --nosign >"$E/package.log" 2>&1
pkg="$P/itsmesamey.mywm-0.1.0-56-x86_64.pkg.tar.zst";[[ -f "$pkg" && ! -L "$pkg" && -s "$pkg" ]]
shopt -s nullglob;packages=("$P"/*.pkg.tar.zst);[[ ${#packages[@]} == 1 && ${packages[0]} == "$pkg" ]]
bsdtar -tf "$pkg"|sed '/\/$/d'|sort >"$E/package.entries";cmp ci/package.entries.pin "$E/package.entries"
bsdtar -xOf "$pkg" .PKGINFO >"$E/package.PKGINFO";bsdtar -xOf "$pkg" .BUILDINFO >"$E/package.BUILDINFO";bsdtar -xOf "$pkg" .MTREE >"$E/package.MTREE"
grep -Fxq 'pkgver = 0.1.0-56' "$E/package.PKGINFO"
grep -E '^(pkgname|pkgbase|pkgdesc|arch|license|url|depend|optdepend|conflict|provides|replaces) = ' "$E/package.PKGINFO"|sort >"$E/package.metadata";cmp ci/package.metadata.pin "$E/package.metadata"
sed -n 's/^installed = //p' "$E/package.BUILDINFO"|sort >"$E/actual-package-closure.txt";cmp <(sort ci/arch-package-closure.txt) "$E/actual-package-closure.txt"
bsdtar -xOf "$pkg" usr/bin/mywm >.tmp/package-mywm;cmp target/release/mywm .tmp/package-mywm
readelf -d .tmp/package-mywm >"$E/mywm.dynamic";sed -n 's/^.*(NEEDED).*\[\([^]]*\)\]$/\1/p' "$E/mywm.dynamic"|sort >"$E/mywm.needed";cmp ci/package.needed.pin "$E/mywm.needed";! grep -E '\((RPATH|RUNPATH)\)' "$E/mywm.dynamic"
readelf -WhlndV .tmp/package-mywm >"$E/mywm.elf";ldd -r target/release/mywm >"$E/mywm.ldd" 2>&1;! grep -Eqi 'not found|undefined symbol|cannot open shared object|relocation error' "$E/mywm.ldd"
(cd "$P";sha256sum -- *.pkg.tar.zst >SHA256SUMS;sha256sum --strict -c SHA256SUMS)
# One coordinated Cargo invocation; actual typed harnesses only, no full suite.
gate 4718592 3145728
cargo test --release --locked --offline --jobs 1 --lib --bin mywm --no-run --message-format=json >"$E/test-coordinated-cargo.jsonl" 2>"$E/test-coordinated-build.log"
python3 -I -B - <<'PYH'
import json,pathlib as P,stat,os,shutil
out=P.Path('/out/evidence');root=P.Path('/work/source/target/release');xs={}
for l in (out/'test-coordinated-cargo.jsonl').read_text().splitlines():
 v=json.loads(l)
 if v.get('reason')!='compiler-artifact' or v.get('target',{}).get('name')!='mywm' or not v.get('executable'):continue
 t=v['target'];q=v['profile'];kind=t['kind'];assert kind in (['lib'],['bin']) and kind[0] not in xs and q['test'] is True and q['opt_level']=='3' and not q['debug_assertions']
 k=kind[0];assert t['src_path']=='/work/source/src/'+('main.rs' if k=='bin' else 'lib.rs');p=P.Path(v['executable']);s=p.lstat();assert stat.S_ISREG(s.st_mode) and not p.is_symlink() and p.resolve()==p.absolute() and p.is_relative_to(root) and 0<s.st_size<=64*1024*1024
 xs[k]=p
assert set(xs)=={'bin','lib'} and xs['bin']!=xs['lib']
for k,p in xs.items():
 d=out/f'retained-{k}-harness';shutil.copyfile(p,d);os.chmod(d,0o700);assert d.read_bytes()==p.read_bytes()
PYH
(cd "$E";sha256sum retained-bin-harness retained-lib-harness >harness.sha256;sha256sum --strict -c harness.sha256)
run_exact(){ local kind=$1 selector=$2 name s rc=0;name=${selector##*::};s=$(mktemp -d "$W/runtime/test.XXXXXX");mkdir -m700 "$s/home" "$s/tmp"
 env HOME="$s/home" TMPDIR="$s/tmp" XDG_RUNTIME_DIR="$s" XDG_CONFIG_HOME="$s/home/config" XDG_DATA_HOME="$s/home/data" XDG_STATE_HOME="$s/home/state" XDG_CACHE_HOME="$s/home/cache" DBUS_SESSION_BUS_ADDRESS="unix:path=$s/no-bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$s/no-system" timeout --kill-after=5s 45s "$E/retained-$kind-harness" --exact "$selector" --test-threads=1 >"$E/$name.log" 2>&1 || rc=$?
 printf '%s\n' "$rc" >"$E/$name.status";[[ "$rc" == 0 && $(grep -Fxc "test $selector ... ok" "$E/$name.log") == 1 && $(grep -Ec '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$E/$name.log") == 1 ]]
}
run_exact bin focus_policy::tests::prefer_buffered_owner_then_highest_buffered_peer
run_exact bin focus_policy::tests::denied_popup_is_retired_once_before_a_delayed_commit
run_exact bin handlers::compositor::root_shm_release_retires_actual_owner_only
run_exact bin native::held_control_waits_for_repeat_unless_other_work_is_due
run_exact bin panel::independent_audio_mute_buttons_do_not_overlap_slider
run_exact bin panel::continuous_slider_range
run_exact bin pending_imports::tests::disconnect_releases_only_dead_imports_before_any_renderer_drain
run_exact bin native::notice_retry_only_while_active_popup_can_be_drawn
run_exact bin render::active_popup_geometry_uses_shared_pitch_for_rectangles_and_cache_limit
run_exact lib notifications::active_popup_snapshot_never_waits_for_store_owner
run_exact bin native::hidden_capture_flash_has_no_16ms_wake_and_visible_flash_keeps_existing_cadence
run_exact bin render::hidden_capture_flash_retires_without_reappearing_and_visible_flash_expires
run_exact bin visibility::tests::output_inactive_retires_cosmetic_flash_without_an_overlay_draw
run_exact bin hidden_imports::frozen_scene_owner_receipts_protect_first_sample_and_exact_capture_only
run_exact bin render::expired_preview_sources_retire_without_dropping_live_reuse_or_waking_retired_jobs
run_exact bin diagnostics::resource_summary_root_candidates_are_disjoint_and_do_not_infer_scanout_lifetime
run_exact bin diagnostics::periodic_logger_default_off_and_opt_in_preserves_old_deadlines
verify_vendor >"$E/vendor-after.log";verify_product >"$E/product-after.log"
python3 -I -B "$I/verify-source.py" "$W/source" --verify-existing >"$E/source-after.log"
# Trusted host additionally checks full S manifest, exact output allowlist,
# lstat/fstat identities and bounded artifact collection after container exit.
printf '%s\n' 'UNQUALIFIED: native DRM/KMS/VT/DPMS, GPU allocation/import, real Wayland clients/geometry/raster, physical devices/audio/portal, installed target ABI, user session; no bounded-dispatch new crate test' >"$E/unqualified.txt"
printf '%s\n' SUPPORTED_CPU_ONLY_PASS >"$E/qualification.status"
