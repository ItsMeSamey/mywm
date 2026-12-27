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
