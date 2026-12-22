pkgname=my-wm
pkgver=0.1.0
pkgrel=1
pkgdesc='Minimal integrated Wayland compositor'
arch=('x86_64')
license=('MIT')
depends=('libinput' 'systemd' 'pipewire' 'libpipewire' 'libdrm' 'mesa' 'libglvnd' 'libxkbcommon' 'wayland' 'pam' 'fontconfig' 'dbus' 'wireplumber' 'networkmanager' 'bluez' 'glib2' 'librsvg' 'libcanberra' 'xdg-desktop-portal' 'xdg-desktop-portal-gtk')
makedepends=('rust' 'pkgconf' 'gcc')
build() {
  cd "$startdir"
  cargo build --release --locked
}
check() {
  cd "$startdir"
  cargo test --locked
}
package() {
  cd "$startdir"
  install -Dm755 target/release/my-wm "$pkgdir/usr/bin/my-wm"
  install -Dm644 packaging/my-wm.desktop "$pkgdir/usr/share/wayland-sessions/my-wm.desktop"
  install -Dm644 packaging/70-my-wm-ddc.rules "$pkgdir/usr/lib/udev/rules.d/70-my-wm-ddc.rules"
  install -Dm644 packaging/my-wm-ddc.conf "$pkgdir/usr/lib/modules-load.d/my-wm-ddc.conf"
  install -Dm644 packaging/my-wm.portal "$pkgdir/usr/share/xdg-desktop-portal/portals/my-wm.portal"
  install -Dm644 packaging/my-wm-portals.conf "$pkgdir/usr/share/xdg-desktop-portal/my-wm-portals.conf"
  install -Dm644 LICENSE-Smithay "$pkgdir/usr/share/licenses/my-wm/LICENSE-Smithay"
}
