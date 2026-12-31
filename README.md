# mywm

Arch/AUR package: `itsmesamey.mywm`. The executable remains `mywm`.

A tiling Wayland compositor and desktop shell for Linux, written in Rust with Smithay. The native backend drives one display through DRM and GBM. It gets device access through systemd-logind.

## Build

Install Rust, C and C++17 compilers, Python 3, pkgconf and the development libraries listed in [PKGBUILD](PKGBUILD). The default Super+A renderer uses Qt 6 Gui (Arch `qt6-base`, Debian `qt6-base-dev`). On Arch Linux, run `makepkg -si` from the checkout to install the binary, Wayland session, portal definitions and DDC rules.

Build an installable package with `makepkg -s`, then install the resulting
`itsmesamey.mywm-*.pkg.tar.zst` with `sudo pacman -U <package>`. The package registers
MyWM in `/usr/share/wayland-sessions/mywm.desktop` and installs its native
`mywm-display.service` startup unit. To start MyWM at boot for a chosen
local account, disable any existing display manager and run:

```sh
sudo mkdir -p /etc/systemd/system/mywm-display.service.d
printf '[Service]\nUser=%s\n' "$(id -un)" | sudo tee /etc/systemd/system/mywm-display.service.d/user.conf
sudo systemctl enable mywm-display.service
sudo systemctl set-default graphical.target
```

MyWM starts the selected user's PAM session and locks before its first frame.
No getty override or separate display manager is needed. This is a fixed-user
startup lock screen, not a multi-user login selector. The package does not
automatically enable the service. Use a systemd service drop-in for optional
environment settings such as GPU_PRIMARY.


The pinned Smithay patch retains scanout buffer storage when resetting damage ages.
Build-time preparation verifies the crate checksum and never modifies the shared Cargo cache.

```sh
./scripts/prepare-smithay.sh
cargo test --locked
./scripts/build-qt-menu.sh --release
target/release/mywm --gpu-info
```

The build script stages `libmywm_menu.so` and `libmywm_stream.so` beside `mywm`. Keep them together when moving a local build. The Arch package installs the libraries in `/usr/lib`.

The first drawer paint loads Qt. If the bridge cannot load, MyWM logs the failure once and uses tiny-skia. QPainter draws the Super+A controls and images into MyWM’s RGBA buffers. MyWM handles text, input, layout, caching and native backdrop blur. To build the original renderer without Qt, use `cargo build --release --locked --no-default-features`.

### Drawer performance checks

- Run `scripts/drawer-pgo.sh` for a profile-guided release or use `MYWM_PGO=1 makepkg -si`. Install `llvm-tools-preview` with rustup or set `LLVM_PROFDATA` to the matching LLVM tool. The synthetic workload trains the MyWM library on launcher searches, slider changes, app cells and history at 1× and 2×.
- Run `tests/qt-drawer-bench.sh` with Qt 6 Widgets and Quick development files to compare cached image composition. Both use software rendering offscreen. The script checks pixel equality and reports CPU time, wall time, RSS and open GPU descriptors.
- Run `python3 tests/idle-gpu.py PID --vram` before opening and after closing. NVIDIA reports per-process memory at MiB precision. DRM results depend on the driver.
- Set `MYWM_TEST_RENDER_NODE` to a render node and run `cargo test --locked --bin mywm drawer_textures_retire -- --ignored --nocapture` to verify that the driver deletes menu and blur textures. Set `MYWM_TEST_SAMPLE_PAUSE=1` to sample the test PID at each checkpoint.

To test large shared-memory windows on NVIDIA, set `MYWM_TEST_RENDER_NODE` to the GPU’s render node under `/dev/dri` and run `cargo test --locked --bin mywm shared_texture_readback -- --ignored`. The test checks repeated pixel updates at three sizes, including 4K. The compositor falls back to standard texture uploads if it cannot map a linear buffer.

## Run

Run `mywm` inside a desktop for a nested session. Use `mywm --command kitty` to start a client in it.

For native use, select **mywm** in a session manager or run `mywm --native` from an active local VT. Native sessions start locked. Enter the current account password and press Enter. The lock requires the `vlock` PAM service to prompt for a nonempty password. Passwordless authentication alone cannot unlock MyWM. Check that this PAM service works on your distribution before switching your login session to mywm.

## Desktop

- **Super+G** toggles group mode on the focused window. New ordinary windows opened under the pointer join that group; existing neighbors stay separate. A group remains active with one member. **Super+Tab** cycles group members.
- **Super+Space**, Super-drag, resize, fullscreen, minimise and workspace moves apply to the group.
- **Super+S** toggles the Normal and Special workspace banks. Both have **10 workspaces by default** and independently remember the last selected workspace (initially 1).
- **Super+1–9/0** selects workspaces 1–10 within the current bank (0 means 10). **Super+Shift+1–9/0** moves the focused window/group and follows it; **Super+Ctrl+1–9/0** moves it without following. **Super+Shift+S** sends the focused window/group to the other bank's remembered workspace without switching there.
- The drawer header shows the current bank and ten workspace slots per page. Click the bank name to toggle banks, a number to select that workspace, the page arrows to browse additional slots without switching, or the clock to open timers. Swipe wraps within all slots of the current bank.
- Optional startup configuration: create `~/.config/mywm/workspaces.conf` (or `$XDG_CONFIG_HOME/mywm/workspaces.conf`) with `workspaces_per_bank = 24` to use 24 slots in each bank. Supported range 10–256; invalid settings report an error and use 10. Changes apply on next compositor start; MyWM never rewrites this file. Slots above ten are available through the drawer pages, swipe and IPC.
- **Super+A** opens the launcher and controls. Type to search apps.
- **Super+D** opens a floating word lookup when WikiDict is installed. **Super+Ctrl+T** types the clipboard after all keys are released.
- **Super+Q** launches MyTerm, **Super+E** launches MyFM, **Super+V** launches MyVid, and **Super+N** launches MyTed.
- Select the clock for timers, alarms and the stopwatch.
- Use the history buttons beside Clipboard and Notifications to search saved entries. Escape goes back.
- Select a wireless tile to toggle its radio or its arrow to manage connections.
- Use **Stop sharing** in the drawer to end a screencast.

The native session publishes its Wayland socket to D-Bus and systemd before reconnecting installed KDE or GTK portal backends and the desktop broker. Install either xdg-desktop-portal-kde or xdg-desktop-portal-gtk for file chooser dialogs; KDE is preferred when both are installed. Other supported portal interfaces fall back to GTK. The compositor provides appearance settings and screen capture. Clients can export a window through xdg-foreign v2 to parent a dialog across processes. Parented Wayland toplevels float at their chosen size, including xdg-foreign parent relationships; the xdg-dialog modal hint is applied only with a mapped parent. Floating windows stay above tiles when focus changes. A parentless window follows the ordinary layout unless it requests a centered float with `MYWM_LAUNCH_FLOAT=WIDTHxHEIGHT` or uses the WikiDict quick lookup app ID. Moving a floating window with Super-drag never joins or retile-converts it. Explicit floating resize gestures honor committed client minimum and maximum sizes, including fixed-size dialogs. A floating group resizes only when all live members have a common size range; an incompatible resize leaves its geometry unchanged (if hints conflict during an existing client resize, the final configure clears resizing without forcing a size). Tiling and explicit fullscreen policy remain independent of these advisory hints. XDG shell v6 clients receive the standard suspended state on inactive workspaces, minimization, lock or an unavailable native output, except a hidden window actively selected for capture when presentation is running. Keyboard focus does not control exposure. Current client attachments are retained for a safe, immediate restore; the signal enables cooperative apps to stop repainting, not forcibly reclaim shared client buffers.

Screen sharing uses PipeWire and the desktop portal. Each sharing session is pinned to the Normal or Special bank visible when admitted. The other bank never becomes its capture source; switching away pauses producer frames so the receiver can hold the last frame, and returning resumes the original bank. Display sharing also pauses during unscoped compositor overlays such as global notifications, clipboard history and the drawer. Moving a shared window into the other bank freezes that window stream. This is capture routing, not process isolation: an app can still share content it owns directly, and trusted desktop clients can request a separate new capture. Unambiguous new requests in Normal may start automatically. Every new Special-bank request requires an explicit source selection in the compositor, even if only one monitor is offered; the trusted portal broker does not establish the requesting process’s window-bank provenance. No PipeWire stream is created for that request before selection. Established streams resume their original bank without another prompt. Standard keyboard/pointer focus, suspended hints and frame cadence still expose visibility changes to applications, as needed for input correctness and resource management. This is not a same-user security sandbox; only run trusted clients in the session.

## Protocol support

Release 40 was verified with private Wayland clients for scoped WLR/ext data-control (regular and primary clipboard), foreground terminal jobs, revocation on pane/focus/bank/lock changes, ordinary selection, relative pointer and constraints, and single-pixel buffers and content-type metadata. Gesture globals were bound, but physical gestures and native DRM presentation timing were not tested. The idle-inhibit policy has not yet completed its focused test harness.

The next IME implementation is experimental. Ordinary text-input-v3 does not require an IME provider. A trusted provider is opt-in at compositor startup through `MYWM_IME_EXEC`, an absolute path to a root-owned, non-setuid executable with no writable untrusted ancestor. The process runs as the session user on a private Wayland socket, must remain in the foreground, and is restarted on exit with a delay of 250 ms to 30 seconds after repeated crashes. Unconfigured sessions expose no input-method or virtual-keyboard authority to ordinary clients. Fcitx/IBus compatibility is not yet verified; see [IME acceptance](patches/IME-acceptance.md) before enabling a provider.

Restart just the keyboard with `systemctl --user restart mywm-keyboard.service` or `mywm cli restart-keyboard` from the unlocked session. The user unit sends one request and returns to inactive. MyWM supervises the child, replaces its private channels and waits up to two seconds for graceful shutdown before forcing exit. After a MyWM binary upgrade the new supervision code takes effect at next login.

## Diagnostics

Allocation counters, fixture-only hooks and the diagnostics socket are compiled into debug builds only (`./scripts/build-qt-menu.sh`, then `target/debug/mywm`). Release packages retain the normal CLI, genuine operational error messages and recovery, but no allocation tickets/counters, statistics socket, synchronous GL/EGL debug callbacks or duplicate debug-tint shader programs. Run `target/debug/mywm --diagnostics` inside an instrumented debug session for a JSON snapshot. The read-only socket is private to the account. The snapshot includes group membership and geometry while unlocked. Window titles, input and clipboard contents are excluded.

In a debug session with `MYWM_LOG_STATS=1`, use `journalctl -b -t mywm -g '^mywm[.]stats ' -o cat` for summaries every 30 seconds and after window count changes. Native scanout retains the essential front/back pair when idle and trims only excess buffers. An allocator failure preserves the current displayed frame, releases optional caches, and retries with bounded backoff. A failed display experiment reverts; persistent allocation failure can request an available lower-resolution mode (without changing saved preferences). The original resolution can be selected in Display settings after memory pressure clears. Events are batched for at least 2.5 seconds. CPU percentage uses one logical core as 100%. Compare frame, commit and wake counts over `interval_ms`.

RAM figures are in KiB. Shared client buffers appear in RSS. Compare `pss_kib` and `private_dirty_kib` with `wayland_shm_kib`, `nvidia_control_kib` and `nvidia_libraries_kib` before and after closing an app. These measurements overlap. The driver mappings are host RAM. A Wayland SHM pool retained by the client can appear in both processes' RSS; combined proportional PSS attributes the resident shared pages without counting them twice. Destroyed pool resources are reclaimed; compositor-owned imports have independent retirement rules. `mapped_gbm_bytes` and `hidden_gbm_bytes` track window buffers.

For drag issues, check that `drag_active` clears on drop. `drag_icon_frames` counts frames with a client icon. Clients without an icon get an outline. Bluetooth devices that report a charge level through BlueZ show it in Quick Settings and the device list.

The CLI queries NVIDIA per-process, per-device memory in MiB on demand when available; this driver report may not fully attribute display or shared buffers. The detailed snapshot distinguishes:
- `gpu_resource_accounting`: live/peak logical texture, renderbuffer and allocator handles, known capacity estimates and unknown-size counts, cumulative creation/release and actual GL storage-definition requests (including redefinitions). Native primary scanout reports actual dimensions/format, allocated/held slot counts and known single-plane pitch*height estimates for current-generation slots. These are subsets of allocator-owned capacity, not additional bytes or physical residency.
- `dmabuf_fdinfo`: kernel-advertised unique DMA-BUF capacity, deduplicated by inode, with unidentified/unknown-size/conflicting observations shown separately.
- `drm_fdinfo`: driver-reported region memory per DRM client ID/device; duplicate FDs are not added. Total, resident, shared and active categories can overlap, as can different clients.
- `host_smaps_rollup` and `host_mapping_groups`: host PSS/RSS/swap and virtual mapped spans, with shared client SHM separate from GPU driver maps. These are not VRAM.

No aggregate is formed by adding incompatible or overlapping observations. A missing driver metric is unknown, not zero; logical handle destruction or unmapping does not prove immediate physical release. Detailed driver/host scans stay on the existing diagnostics worker or CLI, not the frame loop. For an isolated no-device ownership/reuse regression, run `tests/run-shm-churn.sh target/debug/mywm accounting`. For a time series, run the following and stop with Ctrl+C.

```sh
while target/debug/mywm --diagnostics; do sleep 10; done
```

## Configuration

Settings are stored under `$XDG_CONFIG_HOME/mywm` (normally `~/.config/mywm`). The input configuration is `input.conf`. Display settings are stored per connector. History limits are entry counts.

```ini
clipboard_history_limit = 500
notification_history_limit = 500
```

Workspace focus retention is enabled by the packaged default. Independent application connections preserve their focus when switching workspaces, both within and between the Normal and Special banks. Set `retain_workspace_focus = false` in `focus.conf` in the same configuration directory for the ordinary single-seat behavior, or `true` to explicitly enable retention. Your explicit choice overrides the packaged default at `/usr/share/mywm/focus.conf`; no user configuration is automatically written. Changes take effect after restarting MyWM. Applications sharing one connection may still observe their own window focus changes, and hidden applications receive no new keyboard/pointer input or ordinary frame callbacks.

Clipboard data, notifications and timers live under `$XDG_STATE_HOME/mywm` (normally `~/.local/state/mywm`). Keep this directory private. After unlock, the last text or PNG selection is available to paste. Clearing the selection leaves history intact. Active notifications stay until dismissed unless the app sets an explicit timeout. Dismissed and expired notifications remain in history up to the configured limit.

### Control socket

Run `mywm ctl '{"action":"windows"}'` with the session's WAYLAND_DISPLAY and XDG_RUNTIME_DIR.
The private socket accepts one newline-terminated JSON request per connection and returns
`{"ok":true,"result":...}` or `{"ok":false,"error":"..."}`.
Window IDs are stable for the compositor lifetime. The `workspace` field remains an
stable absolute zero-based number: 0–4 address Normal 1–5; 5–9 address Special 1–5. New slot pairs append without reinterpreting those existing IDs: Normal 6 = 10, Special 6 = 11, …, Normal 10 = 18, Special 10 = 19.
Prefer `slot` (one-based 1 through configured count) with an optional `bank` (`normal` or `special`,
defaulting to the active bank). Do not combine `workspace` and `slot`/`bank`.
Status and window listings include `bank` and `slot` alongside the absolute number; status also reports `workspaces_per_bank`.

The mode-0600 socket is privileged same-user desktop control, not a bank-specific
application API. Its standalone screenshot captures the currently selected output;
it can also switch workspaces and inject input. A portal session's bank isolation
does not constrain this intentional control interface. Do not expose it to untrusted
software or treat workspace banks as a same-user security sandbox.

Examples:

```sh
mywm ctl '{"action":"launch","program":"kitty","args":[],"workspace":2}'
mywm ctl '{"action":"move_workspace","id":1,"workspace":2}'
mywm ctl '{"action":"workspace","bank":"special","slot":3}'
mywm ctl '{"action":"geometry","id":1,"x":100,"y":100,"width":800,"height":600}'
mywm ctl '{"action":"pointer","x":400,"y":300}'
mywm ctl '{"action":"key","code":30,"pressed":true}'
mywm ctl '{"action":"key","code":30,"pressed":false}'
```

Actions: status, windows, workspace, focus (also restores minimized windows), close,
minimize, fullscreen, maximize, group, join, swap, move_workspace, geometry, tile,
launch, pointer, button, key, scroll, screenshot, lock.
Fullscreen, maximize and group take an enabled boolean; join and swap take a target ID.
Button codes and key codes use Linux evdev numbers; scroll takes x and y deltas.
Input uses the same compositor handler as physical devices, including shortcuts and overlays.
Only status is available while locked. Launch workspace routing applies to new processes
that inherit the launch environment, not existing single-instance applications.
Run `integrations/layout-test/run.sh` for isolated protocol acceptance tests. For dialog, float-drag and shortcut regressions, run `tests/run-transient-fixture.sh target/release/mywm` using a private Weston instance (installed Weston or `MYWM_TEST_WESTON_PREFIX` pointing to an extracted Weston), Wayland scanner, C/C++ and Qt6 development tools. The fixture uses private sockets and software rendering; it never attaches to the active desktop. Run `tests/run-visibility-fixture.sh target/release/mywm` for standard xdg suspend/resume, older-client compatibility, Qt exposure, frame callbacks and preserved pixels. Run `tests/run-shm-churn.sh target/debug/mywm` to measure retained shared pool mappings in both synthetic processes and verify cleanup after replacements, resizes and destruction. These latter fixtures use a no-device sandbox; they do not measure native GPU memory or the NVIDIA linear GBM path.
Additional actions: outputs, pointer_position, settings, adjust_setting (index and delta),
control (name: volume, brightness or contrast; value: 0-100, volume up to 200).
The input_sequence action accepts up to 128 input events in an events array.
The screenshot action returns a capture_id; screenshot_result accepts that ID
and returns pending or the saved PNG path. Only one remote capture is in flight.

Run `mywm cli --help` for all control actions and fields. The `ctl` alias remains supported.
The subscribe action accepts the previous result as since and waits for a changed
layout or a 20-second timeout. At most three subscriptions can wait concurrently.

## License

Original MyWM code is licensed under the [MIT License](LICENSE).
Smithay and its patched code remain under the upstream
[Smithay MIT license](LICENSE-Smithay). Other dependencies retain their
respective licenses.

The frosted backdrop uses spatial minification (adaptive one, four or nine
source samples) before the existing Gaussian blur, without a new render
target or temporal history. Set `MY_WM_SPATIAL_BLUR=0` for the legacy
point-sampling path. Unsupported shader variants automatically use legacy
sampling.

### CPU scheduling

On a native session MyWM requests a modest normal-scheduler nice priority of -5 for its own input/render event loop. Existing authorization suffices; otherwise the optional RealtimeKit (rtkit) service handles the request. Denial or an unavailable service leaves normal scheduling unchanged. MyWM does not request real-time execution or change CPU frequencies, affinities, or other processes. Its own background workers and application launches are kept at ordinary priority. Set `MYWM_DISABLE_SCHEDULER_QOS=1` before launch to disable the request. This improves relative CPU share during contention, not a guarantee of frame deadlines (GPU/driver stalls, I/O and cgroup limits remain relevant).

Native desktop app launches (the launcher and app shortcuts) also attempt
an ordinary transient user scope when a delegated cgroup-v2 CPU controller
and the standard user manager are available. The compositor's worker
raises only its own verified scope weights: 200 for the focused mapped
app, 150 for other mapped apps, and the normal 100 otherwise. Multiple
windows of one app share the maximum weight; hidden banks, lock and
output suspension do not retain an elevated weight. The worker wakes on
presentation/focus or child lifetime changes, not a timer. No application
nice values, CPU affinity, global scheduler or foreign scopes are changed.

The launch helper execs the original program once, including when the user
manager is unavailable. Unsupported delegation, kernel peer identity
support, or controller permissions make this feature a no-op; arbitrary IPC
commands, startup commands, existing independently launched apps and
D-Bus activations outside the managed scope are not adjusted. CPU weights
affect relative scheduling within their cgroup hierarchy, not unrelated
system slices. Graceful shutdown restores the weights; an abrupt compositor
kill can leave an elevated transient scope until that app exits. Set
`MYWM_DISABLE_FOREGROUND_QOS=1` before launch to disable app scope management
independently of the compositor's own scheduling preference.

## Private local packages

For personal use only, keep the private package output separate from
distributable builds. Set an explicit durable notice store outside package
and temporary build directories:

```sh
MY_LOCAL_PACKAGE=1 MY_LOCAL_NOTICE_DIR=/absolute/durable/notice-store \
  PKGDEST=/absolute/private-package-output makepkg --force
```

The private profile omits the owner's original MIT license copy from the
installed package. With an explicit notice store, exact dependency notice
bytes are kept as content-addressed gzip objects and indexed JSON records
under that store, instead of being copied into each private package. With
no store configured, required dependency notices remain in the package.
Python is required for the external-record option. Do not redistribute
private-profile packages. Ordinary builds retain all license files and
notices; source licenses and original attribution are unchanged.
