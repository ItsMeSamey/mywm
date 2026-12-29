pkgname=itsmesamey.mywm
# The old unnamespaced package owns the same executable paths.
conflicts=('mywm')
pkgver=0.1.0
pkgrel=112
pkgdesc='Minimal integrated Wayland compositor'
arch=('x86_64')
license=('MIT')
options=(!debug !strip !lto)
depends=('glibc' 'gcc-libs' 'kbd' 'ttf-dejavu' 'breeze-cursors' 'libinput' 'systemd' 'pipewire' 'libpipewire' 'libdrm' 'mesa' 'libglvnd' 'libxkbcommon' 'wayland' 'wl-clipboard' 'pam' 'fontconfig' 'dbus' 'wireplumber' 'networkmanager' 'bluez' 'glib2' 'librsvg' 'libcanberra' 'xdg-desktop-portal')
optdepends=('xdg-desktop-portal-gtk: GTK file chooser' 'xdg-desktop-portal-kde: KDE file chooser' 'efibootmgr: UEFI boot selection' 'sudo: privileged UEFI boot selection' 'rtkit: best-effort normal compositor scheduling priority')
optdepends+=('smallthingz.wikidict: Super+D quick definition')
depends+=('qt6-base' 'sqlite')
makedepends=('rust' 'pkgconf' 'gcc' 'curl' 'patch' 'git')
_mykb=${MYKB_SRC:-"$startdir/../../kotlin/mykb"}
# The bundled private provider is versioned independently of the compositor.
# Keep its exact source and shared UI closure reproducible in normal builds.
_mykb_commit=d6cde47bdd1ac81b648dbb9ba42b892290697e33
_mykb_ui_commit=d4c0489f81ec7bbac23dd07730784aaf40dac574
verify_mykb_source() {
  if [[ $(git -C "$_mykb" rev-parse HEAD) != "$_mykb_commit" ]] ||
     ! git -C "$_mykb" diff --quiet --ignore-submodules=none "$_mykb_commit" -- desktop app/src/main/assets ui; then
    printf 'Use the clean MyKB provider source at %s (MYKB_SRC).\n' "$_mykb_commit" >&2
    return 1
  fi
}
prepare() {
  cd "$startdir"
  verify_mykb_source
  ./scripts/verify-shared-ui.sh
  ./scripts/prepare-smithay.sh
  cargo fetch --locked
}
build() {
  cd "$startdir"
  verify_mykb_source
  if [[ $(git -C "$_mykb/ui" rev-parse HEAD) != "$_mykb_ui_commit" ]]; then
    printf 'Initialize the pinned MyKB shared UI at %s.\n' "$_mykb_ui_commit" >&2
    return 1
  fi
  cargo build --release --locked
  bash "$_mykb/desktop/provider-build"
}
check() {
  cd "$startdir"
  cargo test --locked
  # The pinned Smithay patch contains independent allocator-free policy
  # regressions; Cargo does not run tests of dependency crates.
  local policy_dir="$startdir/.tmp/policy-tests"
  mkdir -p "$policy_dir"
  local test
  for test in validation_leases dma_import_order region_sampling idle_imports; do
    rustc --edition=2021 --test ".tmp/smithay-0.7.0/src/backend/renderer/gles/$test.rs" -o "$policy_dir/$test"
    "$policy_dir/$test"
  done
  rustc --edition=2021 --test .tmp/smithay-0.7.0/src/backend/resource_stats.rs -o "$policy_dir/resource_stats"
  "$policy_dir/resource_stats"
  tests/run-lock-owner-policy.sh
  rustc --edition=2021 --test .tmp/smithay-0.7.0/src/wayland/selection/offer_source_retention.rs -o "$policy_dir/offer_source_retention"
  "$policy_dir/offer_source_retention"
  rustc --edition=2021 --test .tmp/smithay-0.7.0/src/backend/drm/compositor/clear_lifecycle.rs -o "$policy_dir/clear_lifecycle"
  "$policy_dir/clear_lifecycle"
  rustc --edition=2021 --test .tmp/smithay-0.7.0/src/backend/drm/compositor/primary_fence.rs -o "$policy_dir/primary_fence"
  "$policy_dir/primary_fence"
}
package() {
  cd "$startdir"
  verify_mykb_source
  install -Dm755 target/release/mywm "$pkgdir/usr/bin/mywm"
  local ime="$pkgdir/usr/lib/mywm/mykb"
  install -Dm755 "$_mykb/.tmp/provider/mykb-ime" "$ime/mykb-ime"
  # The provider is built separately from Cargo; strip only its package copy.
  strip --strip-unneeded "$ime/mykb-ime"
  install -Dm644 -t "$ime/assets" "$_mykb"/app/src/main/assets/{context.bin,letters.bin,trace.bin,words.bin,fusion.bin,NOTICE.txt}
  install -Dm644 packaging/mywm-display.service "$pkgdir/usr/lib/systemd/system/mywm-display.service"
  install -Dm644 packaging/mywm-keyboard.service "$pkgdir/usr/lib/systemd/user/mywm-keyboard.service"
  install -Dm644 packaging/focus.conf "$pkgdir/usr/share/mywm/focus.conf"
  install -Dm644 /dev/stdin "$pkgdir/usr/share/wayland-sessions/mywm.desktop" <<'EOF'
[Desktop Entry]
Name=MyWM
Comment=Minimal Wayland compositor
Exec=/usr/bin/mywm --native
TryExec=/usr/bin/mywm
Type=Application
DesktopNames=mywm
EOF
  install -Dm644 /dev/stdin "$pkgdir/usr/lib/udev/rules.d/70-mywm-ddc.rules" <<'EOF'
# Permit the active local desktop session to access display DDC adapters.
SUBSYSTEM=="i2c-dev", KERNEL=="i2c-[0-9]*", ATTR{name}=="*DDC*", TAG+="uaccess"
SUBSYSTEM=="i2c-dev", KERNEL=="i2c-[0-9]*", ATTR{name}=="*NVIDIA i2c adapter*", TAG+="uaccess"
EOF
  install -Dm644 /dev/stdin "$pkgdir/usr/lib/modules-load.d/mywm-ddc.conf" <<'EOF'
i2c-dev
EOF
  install -Dm644 /dev/stdin "$pkgdir/usr/share/xdg-desktop-portal/portals/mywm.portal" <<'EOF'
[portal]
DBusName=org.freedesktop.impl.portal.desktop.mywm
Interfaces=org.freedesktop.impl.portal.Settings;org.freedesktop.impl.portal.ScreenCast;
UseIn=mywm;
EOF
  install -Dm644 /dev/stdin "$pkgdir/usr/share/xdg-desktop-portal/mywm-portals.conf" <<'EOF'
[preferred]
default=kde;gtk;
org.freedesktop.impl.portal.Settings=mywm
org.freedesktop.impl.portal.ScreenCast=mywm
EOF
  install -Dm644 LICENSE-Smithay "$pkgdir/usr/share/licenses/$pkgname/LICENSE-Smithay"
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
