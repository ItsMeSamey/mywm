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

- **Super+A** opens the launcher and controls. Type to search apps.
- Select the clock for timers, alarms and the stopwatch.
- Use the history buttons beside Clipboard and Notifications to search saved entries. Escape goes back.
- Select a wireless tile to toggle its radio or its arrow to manage connections.
- Use **Stop sharing** in the drawer to end a screencast.

Screen sharing uses PipeWire and the desktop portal. The compositor currently accepts capture requests automatically. Only run trusted clients in the session.

## Configuration

Settings are stored under `$XDG_CONFIG_HOME/mywm` (normally `~/.config/mywm`). The input configuration is `input.conf`. Display settings are stored per connector. History limits are entry counts.

```ini
clipboard_history_limit = 500
notification_history_limit = 500
```

Clipboard data, notifications and timers live under `$XDG_STATE_HOME/mywm` (normally `~/.local/state/mywm`). Keep this directory private. After unlock, the last text or PNG selection is available to paste. Clearing the selection leaves history intact. Active notifications stay until dismissed unless the app sets an explicit timeout. Dismissed and expired notifications remain in history up to the configured limit.
