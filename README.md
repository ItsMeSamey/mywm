# mywm

A tiling Wayland compositor and desktop shell for Linux, written in Rust with Smithay. The native backend drives one display through DRM and GBM. It gets device access through systemd-logind.

## Build

Install Rust, a C compiler, pkgconf and the development libraries listed in [PKGBUILD](PKGBUILD). On Arch Linux, run `makepkg -si` from the checkout to install the binary, Wayland session, portal definitions and DDC rules.

```sh
cargo test --locked
cargo build --release --locked
target/release/mywm --gpu-info
```

To test large shared-memory windows on NVIDIA, set `MYWM_TEST_RENDER_NODE` to the GPU’s render node under `/dev/dri` and run `cargo test --locked --bin mywm shared_texture_readback -- --ignored`. The test checks repeated pixel updates at three sizes, including 4K. The compositor falls back to standard texture uploads if it cannot map a linear buffer.

## Run

Run `mywm` inside a desktop for a nested session. Use `mywm --command kitty` to start a client in it.

For native use, select **mywm** in a session manager or run `mywm --native` from an active local VT. Native sessions start locked. Enter the current account password and press Enter. The lock uses the PAM service `vlock`. Check that this PAM service works on your distribution before switching your login session to mywm.

## Desktop

- **Super+G** joins the focused window to another tile or explicitly detaches it. **Super+Tab** cycles group members.
- **Super+Space**, Super-drag, resize, fullscreen, minimise and workspace moves apply to the group.
- **Super+A** opens the launcher and controls. Type to search apps.
- Select the clock for timers, alarms and the stopwatch.
- Use the history buttons beside Clipboard and Notifications to search saved entries. Escape goes back.
- Select a wireless tile to toggle its radio or its arrow to manage connections.
- Use **Stop sharing** in the drawer to end a screencast.

The native session publishes its Wayland socket to D-Bus and systemd before reconnecting the GTK portal and desktop broker. GTK provides file and app choosers, printing, email and access dialogs. The compositor provides appearance settings and screen capture. Clients can export a window through xdg-foreign v2 to parent a dialog across processes. Standalone GTK portal dialogs also float.

Screen sharing uses PipeWire and the desktop portal. The compositor currently accepts capture requests automatically. Only run trusted clients in the session.

## Diagnostics

Run `mywm --diagnostics` inside the session for a JSON snapshot. The read-only socket is private to the account. The snapshot includes group membership and geometry while unlocked. Window titles, input and clipboard contents are excluded.

Use `journalctl -b -t mywm -g '^mywm[.]stats ' -o cat` for summaries every 30 seconds and after window count changes. Events are batched for at least 2.5 seconds. CPU percentage uses one logical core as 100%. Compare frame, commit and wake counts over `interval_ms`.

RAM figures are in KiB. Shared client buffers appear in RSS. Compare `pss_kib` and `private_dirty_kib` with `wayland_shm_kib`, `nvidia_control_kib` and `nvidia_libraries_kib` before and after closing an app. These measurements overlap. The driver mappings are host RAM. `mapped_gbm_bytes` and `hidden_gbm_bytes` track window buffers.

For drag issues, check that `drag_active` clears on drop. `drag_icon_frames` counts frames with a client icon. Clients without an icon get an outline. Bluetooth devices that report a charge level through BlueZ show it in Quick Settings and the device list.

The CLI queries NVIDIA process memory in MiB on demand. This driver metric excludes some display buffers. For a time series, run the following and stop with Ctrl+C.

```sh
while mywm --diagnostics; do sleep 10; done
```

## Configuration

Settings are stored under `$XDG_CONFIG_HOME/mywm` (normally `~/.config/mywm`). The input configuration is `input.conf`. Display settings are stored per connector. History limits are entry counts.

```ini
clipboard_history_limit = 500
notification_history_limit = 500
```

Clipboard data, notifications and timers live under `$XDG_STATE_HOME/mywm` (normally `~/.local/state/mywm`). Keep this directory private. After unlock, the last text or PNG selection is available to paste. Clearing the selection leaves history intact. Active notifications stay until dismissed unless the app sets an explicit timeout. Dismissed and expired notifications remain in history up to the configured limit.
