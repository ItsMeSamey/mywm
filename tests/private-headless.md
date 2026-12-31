# Reusable private compositor fixture

Use `private_headless.py` for isolated native Wayland UI checks. It owns a
private D-Bus daemon (optional), a headless/pixman Weston output, and a
nested MyWM instance. It does not start a second compositor on the user's
desktop.

## Outer runner responsibilities

- Provide an independently verified MyWM executable, exact signed Weston
  runtime prefix, and approved fixture/client executables. Pin their
  SHA-256s and package/runtime ABI before running.
- Create a private disk-backed fixture root under `/work` (uid of the
  unprivileged runner, mode 0700), a new user, mount, PID and network
  namespace, private `/proc` and minimal `/dev`. Drop all capabilities,
  enforce NoNewPrivileges; expose no host home, real user runtime, DRM,
  audio, USB or FUSE.
- Bind own synthetic machine-id and minimal root/test passwd/group with
  files-only NSS, plus needed stock system libraries/fonts. No host
  account database or service activation. Tiny private sockets and
  transient memfd buffers are fine; do not put build trees in tmpfs.
- Use the parent's explicit namespace identities and resource-specific
  memory/CPU/disk/deadline guard. Do not overlap expensive native runs.
  Retire the whole private cgroup/PID namespace on completion or failure.
- Maintain distinct durable one-shot run receipts and verify them from
  a second read. A failed prelaunch/fixture cannot certify a product.

## Caller contract

```python
from pathlib import Path
from private_headless import PrivateHeadlessSession, result_receipt
import os

root = Path("/work/run")
with PrivateHeadlessSession(
    root, Path("/weston"), Path("/inputs/mywm"),
    parent_mnt=os.environ["MYWM_TEST_PARENT_MNT_NS"],
    parent_pid=os.environ["MYWM_TEST_PARENT_PID_NS"],
    executables=[Path("/inputs/test-client")],
) as session:
    ready = root / "client-ready.json"
    client, window = session.new_window(
        ["/inputs/test-client", str(ready)], "client", ready)
    rects, points = session.settled_points([(window, ready, ("point",))])
    point = points[window, "point"]
    session.assert_hit(rects, window, point)
    # Perform real native pointer/key interactions, then assert the
    # application's actual protocol, visual and state outcomes here.
    # Never derive success merely from a rendered icon or window created.

# Only the application's independently checked booleans drive passed.
# Include actual named evidence files and verified input artifact hashes.
# result_receipt(root, "example", checks, pins, evidence)
```

The module verifies socket credentials against its exact spawned owner,
uses bounded JSON IPC/readiness (absolute monotonic response deadline,
nonblocking readiness-file admission), and resolves global coordinates from one
stable native window snapshot. It stops only processes it actually
started; the outer namespace/cgroup retires descendants. No arbitrary
host PID, desktop input, or live compositor capture is permitted.

`private_capture=True` enables Weston's privileged capture protocol only
on the synthetic headless output. A dedicated caller helper must validate
actual private outer ownership, bounded crop/pixel evidence, and the
presence/absence of the expected content. The general module does not
pretend an ARGB buffer, event counter or a screenshot proves a visual
result.

`result_receipt` records explicitly named app assertions, exact artifact hashes,
and bounded private regular-file/link evidence without following links.
It fsyncs a new receipt and its containing directory and never overwrites
prior results. Use a new
fixture root for each independent run; preserve partial failures.

## Integration

Keep MyFM's actual URI/copy/move/link/cancel/ghost and synthetic
FileTransfer assertions in MyFM. Keep MyWM's workspace/popup/input/capture
policy fixtures in MyWM. Reuse session startup, socket admission, geometry
and cleanup instead of copying orchestration for each project. Adopt in
the next touched native fixture after independent review; do not repeat
previous accepted product tests just to exercise the extraction.

The implementation was factored from the actually qualified MyFM57
incoming/raw-out/stock-Qt private tests and their previous MyWM headless
harness contract. This source extraction is not itself a new native test
receipt or an authorization for real desktop/FUSE/portal access.

## SHM client lifecycle stress

Use `shm-client-lifecycle.py` for bounded SHM resource-retirement regression.
The outer runner builds only `shm-churn-client.c` with the pinned xdg-shell
client header and protocol C from wayland-scanner (stock Wayland client
libraries). The accounting fixture requires a debug MyWM executable and official signed
Weston headless/pixman runtime; verify the runtime archive contents and linked
ABI before execution. Inside the isolated runner, invoke:

```text
python3 shm-client-lifecycle.py /work/run /weston /inputs/mywm /inputs/client /inputs/pins.json
```

The Python module must be beside `private_headless.py`. The final argument is
a JSON object mapping artifact names to SHA-256 hex strings, including `mywm`
and `client`; also pin the test source, runtime manifest, toolchain and runner.
The runner provides the actual parent mount/PID namespace identities using
`MYWM_TEST_PARENT_MNT_NS` and `MYWM_TEST_PARENT_PID_NS`, the exact inherited
soft/hard 16 MiB file-size limit, and at most 1.5 GiB memory, two CPU cores
and a five-minute deadline. Keep the private disk-backed root empty and mode
0700; never expose the host root, home, runtime sockets or real devices.

A stable sentinel remains while four warmup and 64 independent clients exercise
visible and hidden windows, actual frame/release callbacks, and graceful or
abrupt disconnection. The test checks all ten resource-accounting classes,
window/surface ownership, synthetic SHM mappings, file descriptors and ten
seconds of quiet after retirement. Process RSS and PSS are recorded separately
from handle lifetimes; allocator RSS is not a physical VRAM or leak measure.
The nested Winit/software GL result is not native KMS, VT, scanout or idle CPU
qualification. The outer runner must retire its private cgroup and preserve
the generated receipt and bounded logs outside Git.

## Raw cross-workspace data-device and frame callbacks

`raw-workspace-client.c` and `raw-workspace-smoke.py` exercise the actual
standard Wayland `wl_data_device` v3 protocol from separate native clients,
without Qt, document portals or FUSE. The origin uses its received pointer
press serial and an ordinary SHM drag icon. Both Normal-to-Special and the
reverse transfers require the old offer's leave, an accepted current offer,
one drop, actual URI-list fd transfer, byte equality and the same offer's
finish. Escape cancellation and source disconnection must not deliver a drop.
For a client drag from Normal 1 to Normal 2, test both direct workspace
IPC and Super+2. Also test direct IPC from Normal 1 to Special 1. Each
path must retain the original source and deliver the same bytes once.
Only shortcuts can carry a compositor-owned window move. Automatic
workspace changes still retire active grabs.
An independent Super-left window move crosses banks and workspace slots
while preserving its held pointer offset. Callback-only commits test an
unfocused visible window, hidden suppression and the pending callback on
reveal without replacing attachment content.
An unmapped client also requires four pairs of Wayland round trips while
the fixture pauses its own private Weston child. This verifies protocol
replies can reach the client without a parent redraw.

The outer runner supplies the same authenticated private session, exact
verified product and Weston runtime, and isolated resource guard described
above. Build only the fixture with the pinned xdg-shell client header and
protocol C from `wayland-scanner`, using the stock Wayland client library:

```sh
cc -std=c11 -O2 -Wformat=2 -Werror=format -I "$protocol_build" \
    tests/raw-workspace-client.c "$protocol_build/xdg-shell.c" \
    -lwayland-client -o "$private_build/raw-workspace-client"
```

Bind the exact compiled fixture, `raw-workspace-smoke.py`, adjacent
`private_headless.py`, and the exact MyWM executable read-only into the
private namespace. The fixture uses the strictly synthetic `/work/run/`
root for its URI payloads; the outer runner must create that empty,
caller-owned mode-0700 disk-backed directory and mount it at `/work/run`.
Supply the parent mount/PID namespace identities and a JSON artifact hash
map, including the executable, fixture, source, shared helper and verified
runtime manifest. Invoke inside the isolated runner (not on a live desktop):

```text
python3 raw-workspace-smoke.py /work/run /weston /inputs/mywm /inputs/client /inputs/pins.json
```

Apply the memory/CPU/deadline guard and exact inherited 16 MiB file-size
limit from the SHM lifecycle fixture. Keep real `/home`, `/run/user`,
DRM, audio, USB, `/dev/fuse`, live display sockets and network unavailable.
A successful run records the six explicitly named checks and hashes the
bounded actual client wire logs and synthetic files. Never infer success
from a process exit alone; validate `raw-workspace.result.json` and both
successful output files, then retire the unit and namespace.

## Ordinary release keyboard repeat across focus domains

Compile `keyboard-repeat-qt.cpp` as an ordinary Qt Widgets executable without
the timestamp fixture define. Bind it, the exact stripped MyWM executable,
`keyboard-repeat-release-smoke.py`, and `private_headless.py` read-only into
the same private nested session. Run each of `on` and `off` separately:

```text
python3 keyboard-repeat-release-smoke.py /work/run /weston /inputs/mywm /inputs/qt-keys on
```

The ordinary release compositor's private session input is routed to actual
Qt Wayland key events, not a diagnostic IPC hook. The fixture requires
native repeat before release, no repeat for two seconds afterward, a held
key crossing both a same-bank slot boundary and the bank boundary without leaking to another application,
and another successful key/release on reacquisition. The isolated mode
also requires release at the original hidden owner without keyboard leave;
ordinary mode requires its legitimate keyboard leave. Both modes must use
the exact same release ELF and must not expose a diagnostics socket.

This covers the compositor's raw Wayland URI transfer and callback/ownership
semantics under nested software GL. It does not establish stock Qt URL
drag-and-drop through the document FileTransfer portal, browser/file-manager
integration, drag-icon pixel appearance, native DRM/KMS or physical VRAM.
The separate Qt fixture retains its own explicit portal prerequisites; this
fixture does not bypass those checks.

### Fixed-path synthetic local-service fixtures

The normal isolation guard still rejects any existing `/run/user`. For a
test client whose production local socket path is fixed there, the caller may
explicitly mount a **fresh** `--tmpfs /run --chmod 0700 /run` in its private
bubblewrap namespace (never bind the host runtime). Capture the host `/run`
device identity as `major:minor` before entering the namespace, along with the
parent mount and PID namespace identities. After starting the private MyWM
session, use:

```python
with synthetic_user_runtime(root, parent_mnt=parent_mnt, parent_pid=parent_pid,
        parent_run_device=parent_run_device, marker_name="owned-fixture",
        marker=b"synthetic-only\n") as runtime:
    # Launch an exact approved fixture; it may create only its own local socket.
    # Wait for it to retire and remove its socket before leaving the context.
    ...
```

The factory verifies that this is a distinct owner-only writable tmpfs with
no subordinate mounts and no existing files or host runtime, then creates
only `/run/user/<fixture uid>` and the supplied bounded marker. It checks
mount, namespace, directory and marker identities on exit and removes only
those exact owned entries. Any remaining fixture socket is a failure, not
permission for broad cleanup. This does not change normal isolation
admission or permit access to the host's runtime directory.

The checked-in `private-user-runtime-negative.py` is a fixture assertion
script, not a host command. Bind it and the helper read-only under
`/inputs`, supply the same parent namespace and host-run-device environment
variables, and invoke `python3 /inputs/private-user-runtime-negative.py normal`
inside an otherwise empty private bwrap with `/work/run` owned mode 0700 and
fresh private `/run`. It verifies host-device alias, bad mode, pre-existing
marker/runtime and leftover socket rejection (including retaining the latter
exactly). Run the separate `subordinate` argument in another fresh bwrap
with an additional synthetic `--tmpfs /run/subordinate` to verify subordinate
mount rejection. The negative units intentionally leave only their owned
synthetic test artifacts in a disposable private namespace; never use the
host runtime for these tests.

## Release instrumentation boundary

Run `raw-workspace-smoke.py` in the same private runner with its existing
root/Weston/MyWM/raw-client/pins arguments and a final `release` or `debug`
profile argument (default `debug`). The release profile asserts absence of the
diagnostics socket, debug-only binary markers and fixture IPC/CLI admission,
while preserving runtime dynamic symbols, unwind metadata and the build ID.
Both variants exercise actual client frame delivery, cross-bank URI drag/drop,
cancel/disconnect and multi-hop physical window movement. Release assertions
use actual client protocol receipts rather than private instrumentation.
Debug retains the additional internal counter/lifetime observations.

## Synthetic repeat and render latency

Run these with a private test home and the nested Weston fixture. The debug
test uses two independent Qt clients, two synthetic device IDs and the
private IME endpoint. It covers duplicate downs, removing a nonfinal owner,
switching workspaces while held, final up/removal/seat pause, and a fresh
press in the other bank. Run both focus settings. Repeat with
`MYWM_TEST_DUAL_SLOT=1` to switch between normal slots 1 and 2.

```sh
for mode in 1 0; do
  MYWM_TEST_KEYBOARD_REPEAT=dual-qt MYWM_TEST_FOCUS_CONFIG=$mode \
    tests/run-ime-lifecycle.sh target/debug/mywm
done
```

The release stress test drives ordinary IPC with three continuously updating
SHM clients. No private input endpoint is required.

```sh
for mode in latency focus-latency; do
  MYWM_TEST_KEYBOARD_REPEAT=$mode MYWM_TEST_RELEASE_LATENCY=1 \
    tests/run-ime-lifecycle.sh target/release/mywm
done
```

The hold starts at the Qt key-down callback. The test logs repeats after
sending the key-up or focus request and separately after its IPC acknowledgment.
The first count includes the second. Acknowledgment does not establish when
Qt processed keyboard leave. These timings describe synthetic IPC and Qt
delivery under load and cannot establish physical input latency.

For Qt builds exposing the public Wayland application interface, add
`MYWM_TEST_KEYBOARD_OBSERVER=1` to either latency run. A second keyboard
binding on the same Wayland connection records monotonic client dispatch
timestamps and serials. The fixture requires exactly one down and one up
or leave per trial and checks for repeats after that dispatch. Dispatch
can trail socket arrival and precede the Qt widget callback. This option
leaves the compositor and its release flags unchanged.

Run `MYWM_TEST_KEYBOARD_REPEAT=delivery tests/run-ime-lifecycle.sh target/release/mywm`
to gate the Qt event loop after key-down. The private driver sends key-up or
focuses a second client, waits 350 ms after the acknowledged request and
then resumes the first client over its stdin pipe. Each of four pairs
must deliver exactly one expected stop with no extra Qt press. This
controlled client delay is separate from the loaded timing runs.

Add `MYWM_TEST_KEYBOARD_QUEUE=1` to delivery or either latency run to
compare two keyboard bindings by event and serial. An independent queue
dispatches only events Qt already read on the same connection. It never
reads the socket itself. In the gated case the stop must reach that queue
before the widget thread resumes. A queue timestamp bounds receipt from
above and can be later than the ordinary observer due to scheduling. The
ordinary observer records a sibling binding, not Qt's internal keyboard
handler. Keep post-ack and post-dispatch assertions enabled. A repeat after
receipt does not establish that the compositor sent another key-down.

For a private synthetic editor only, add `MYWM_TEST_KEYBOARD_NATIVE=1`
to a latency run with Qt's public Wayland application interface and
libwayland client debugging available. The runner enables the sibling
observer and restricts `WAYLAND_DEBUG=client` to that editor. No host
keyboard or session should be accessible. Keep its temporary log private.

The test matches the Qt-owned keyboard proxy to the observer serials.
It requires one wire press and reports whether a repeat reached the widget
after the actual keyboard's terminal dispatch began. This measures dispatch
order in the shared log, without replacing any listener. It also reports
whether the repeat kept the original key timestamp, widget focus and the
nearest 190 or 25 ms Qt timer before the callback. A matching interval
does not identify a timer by itself. A queued repeat can precede the
keyboard stop in timer order but follow it in widget order. All three
timing assertions remain enabled. Use separate untraced runs for performance
comparisons because protocol logging perturbs event scheduling.

## Nested keyboard focus loss under render load

With Xvfb, libXtst and the Qt Wayland plugin installed, run the following
against the release ELF. The runner creates a private parent server inside
the device-free network namespace. It ignores any inherited display.

```sh
for mode in 0 1; do
  MYWM_TEST_XVFB="$(command -v Xvfb)" MYWM_TEST_FOCUS_CONFIG="$mode" \
  MYWM_TEST_KEYBOARD_REPEAT=parent-loss MYWM_TEST_RELEASE_LATENCY=1 \
    bash tests/run-ime-lifecycle.sh target/release/mywm || exit 1
done
```

Three SHM clients must each replace their buffers twice before the first
synthetic press. The test waits for genuine Qt repeat, moves parent focus
to None and releases there. The original editor must receive exactly one
ordinary up without an internal focus switch. After a quiet period and
reacquisition it must accept a fresh key pair. The test does not address
physical libinput or the separate IPC timing assertion above.

## Launcher responsiveness during disk reads

Run `run-private-drag-frame-smoke.sh --launcher-stall` with the usual
five arguments. Use the default light theme, a
1280×720 synthetic output and a filesystem supporting Linux file leases.
The fixture holds a write lease on its own new desktop entry. A SIGIO
notification proves discovery reached the file. Startup, Super+A and
typing must work before the lease is released. Four bounded scene probes
check desktop, search bar, changed query and populated results. Timings
include IPC and pixel readback, so they bound observed feedback and do
not measure physical display latency.
