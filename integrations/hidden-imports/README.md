# Hidden import regression tests

Run only against an extracted candidate binary, a project-local Weston
distribution, and (for DMA-BUF) an explicit **render node**, not a DRM card.

```sh
integrations/hidden-imports/run.sh /path/to/extracted/mywm /path/to/weston/usr
MYWM_TEST_EGL_VENDOR=/usr/share/glvnd/egl_vendor.d/50_mesa.json \
  integrations/hidden-imports/run-dmabuf.sh /path/to/extracted/mywm /path/to/weston/usr /dev/dri/renderD128
```

The nested tests verify actual screenshots, no-redraw restoration, short
workspace-switch cache hits, adaptive reclamation, destroyed client-buffer
retention, and shared DMA-BUF imports. Exit 77 means DMA-BUF unsupported, not
a pass. The nested compositor may use software rendering; these tests do
not establish native VRAM savings or native PipeWire window-capture behavior.
No test uses an active desktop socket.
