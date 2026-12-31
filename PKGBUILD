pkgname=itsmesamey.mywm
# The old unnamespaced package owns the same executable paths.
conflicts=('mywm')
pkgver=0.1.0
pkgrel=134
pkgdesc='Minimal integrated Wayland compositor'
arch=('x86_64')
# First-party MIT plus exact selected Linux dependency grants.
license=('(MIT OR Apache-2.0) AND Unicode-3.0' '0BSD OR MIT OR Apache-2.0' 'Apache-2.0' 'Apache-2.0 AND MIT' 'Apache-2.0 OR MIT' 'Apache-2.0 OR MIT OR Unlicense' 'Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT' 'BSD-2-Clause' 'BSD-2-Clause OR Apache-2.0 OR MIT' 'BSD-3-Clause' 'ISC' 'MIT' 'MIT OR Apache-2.0' 'MIT OR Apache-2.0 OR Zlib' 'MIT OR Zlib OR Apache-2.0' 'MIT/Apache-2.0' 'Unlicense OR MIT' 'Zlib' 'Zlib OR Apache-2.0 OR MIT')
options=(!debug !strip !lto)
depends=('glibc' 'gcc-libs' 'kbd' 'ttf-dejavu' 'breeze-cursors' 'libinput' 'systemd' 'pipewire' 'libpipewire' 'libdrm' 'mesa' 'libglvnd' 'libxkbcommon' 'wayland' 'wl-clipboard' 'pam' 'fontconfig' 'dbus' 'wireplumber' 'networkmanager' 'bluez' 'glib2' 'librsvg' 'libcanberra' 'xdg-desktop-portal')
optdepends=('xdg-desktop-portal-gtk: GTK file chooser' 'xdg-desktop-portal-kde: KDE file chooser' 'efibootmgr: UEFI boot selection' 'sudo: privileged UEFI boot selection' 'rtkit: best-effort normal compositor scheduling priority')
optdepends+=('smallthingz.wikidict: Super+D quick definition')
depends+=('itsmesamey.mykb' 'qt6-base')
makedepends=('rust' 'pkgconf' 'gcc' 'curl' 'patch' 'git' 'python')
prepare() {
  cd "$startdir"
  ./scripts/verify-shared-ui.sh
  ./scripts/prepare-smithay.sh
  cargo fetch --locked
}
build() {
  cd "$startdir"
  if [[ ${MYWM_PGO:-0} == 1 ]]; then
    ./scripts/drawer-pgo.sh > "$startdir/.tmp/release-executable"
  else
    ./scripts/build-qt-menu.sh --release > "$startdir/.tmp/release-executable"
  fi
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
  local exe
  read -r exe < "$startdir/.tmp/release-executable" || return 1
  install -Dm755 "$exe" "$pkgdir/usr/bin/mywm"
  install -Dm755 -t "$pkgdir/usr/lib" "${exe%/*}"/libmywm_{menu,stream}.so
  install -Dm644 packaging/mywm-display.service "$pkgdir/usr/lib/systemd/system/mywm-display.service"
  install -Dm644 packaging/mywm-keyboard.service "$pkgdir/usr/lib/systemd/user/mywm-keyboard.service"
  install -Dm644 packaging/focus.conf "$pkgdir/usr/share/mywm/focus.conf"
  install -Dm644 /dev/stdin "$pkgdir/usr/share/wayland-sessions/mywm.desktop" <<'EOF'
[Desktop Entry]
Name=MyWm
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
  if [[ "${MY_LOCAL_PACKAGE:-0}" != 1 ]]; then
      install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  fi
  python3 packaging/collect-release-notices.py "$pkgdir/usr/share/licenses/$pkgname"
  # Notice collectors use private staging modes; installed notices must be readable.
  find "$pkgdir/usr/share/licenses/$pkgname" -type d -exec chmod 0755 {} +
  find "$pkgdir/usr/share/licenses/$pkgname" -type f -exec chmod 0644 {} +
  if [[ "${MY_LOCAL_PACKAGE:-0}" == 1 && -n "${MY_LOCAL_NOTICE_DIR:-}" ]]; then
      python3 packaging/local_notice_store.py \
          --stage-root "$pkgdir" --notice-root "$pkgdir/usr/share/licenses/$pkgname" \
          --external "$MY_LOCAL_NOTICE_DIR" --package "$pkgname" \
          --exclude-root "$srcdir" --exclude-root "$HOME/.tmp" --exclude-root "$PWD/.tmp" || return 1
  fi
}
