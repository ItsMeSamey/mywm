# Private composed drag-frame smoke

This is a diagnostic-only test of the actual nested compositor render target. It does not use the normal screenshot path (which intentionally excludes drag/cursor overlays) or read a live display. The only input is a synthetic Wayland SHM source/target: patterned opaque windows and a real premultiplied ARGB drag icon. The compositor accepts `--test-drag-frame` only with debug assertions and an explicitly inherited same-UID pinned private socket, isolated non-root process with no capabilities, no real home/session/device access. Requests are bounded to 16 small physical regions. Readback is after normal render and synchronization, using the same nested bottom-origin crop conversion as capture. The caller verifies native serial/admission, actual surface-tree count, frame callbacks, colors, alpha, pointer-relative offset, real workspace transition, drop bytes/terminal, and exact background return. A black or unknown baseline fails rather than producing a visual success claim.

Build the ordinary locked release with debug assertions enabled **only** for the final crate and, if desired for diagnostic counters, Smithay; use the usual verified dependency preparation and a separate test artifact directory. For example, with the existing toolchain and dependency cache:

```sh
cargo rustc --offline --release --locked --bin mywm \
  --target-dir "$test_target" \
  --config 'profile.release.package.smithay.debug-assertions=true' \
  -- -C debug-assertions=yes
```

Run on Linux with existing Wayland client headers, `wayland-scanner`, Python 3, bubblewrap, a verified Weston prefix containing the headless/Pixman/kiosk modules, and the locked `xdg-shell.xml`. Provide a new empty mode-0700 **durable** artifact directory and the exact debug executable digest:

```sh
tests/run-private-drag-frame-smoke.sh "$artifact_dir" "$debug_mywm" "$expected_sha256" "$weston_prefix" "$xdg_shell_xml"
```

The runner logs exact input and generated client hashes, opens only a private session bus and embedded Weston, and retains bounded lossless synthetic ROI PNGs only after the pixel and wire assertions pass. The raw workspace test keeps its original default behavior; its pattern and surface-offset command are explicitly enabled only for this test. Production apps, host documents, general screenshot routes, hardware and package installation are out of scope. Verify the normal nondebug artifact separately rejects the private flag and contains no diagnostic reader; never ship the debug fixture binary.
