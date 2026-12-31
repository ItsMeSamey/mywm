#!/bin/sh
# Build-time patch of a pinned crate; no edits to Cargo's shared registry.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
work="$root/.tmp"
crate=smithay-0.7.0
archive="$work/$crate.crate"
sha=740cea6927892bc182d5bf70c8f79806c8bc9f68f2fb96e55a30be171b63af98
patch="$root/patches/smithay-reuse-swapchain.patch"
accounting="$root/patches/smithay-gpu-accounting.patch"
popup="$root/patches/smithay-popup-ownership.patch"
primary="$root/patches/smithay-primary-selection.patch"
lock="$root/patches/smithay-session-lock-ownership.patch"
clipboard="$root/patches/smithay-core-clipboard-epoch.patch"
sampling="$root/patches/smithay-region-sampling.patch"
idle="$root/patches/smithay-idle-imports.patch"
dpms="$root/patches/smithay-dpms-cleanup.patch"
retired="$root/patches/smithay-retired-texture-events.patch"
scoped="$root/patches/smithay-scoped-data-control.patch"
gui_scoped="$root/patches/smithay-gui-scoped-data-control.patch"
passive_owner="$root/patches/smithay-passive-selection-owner.patch"
pointer="$root/patches/smithay-pointer-constraint-lifetime.patch"
ime="$root/patches/smithay-ime-lifecycle.patch"
key_release="$root/patches/smithay-keyboard-release-ownership.patch"
dnd="$root/patches/smithay-dnd-target-feedback.patch"
subsurface="$root/patches/smithay-subsurface-detach.patch"
primary_fence="$root/patches/smithay-primary-fence-admission.patch"
readback="$root/patches/smithay-shared-readback.patch"
role_retirement="$root/patches/smithay-role-retirement.patch"
readback_pbo="$root/patches/smithay-readback-pbo-errors.patch"
release_instrumentation="$root/patches/smithay-release-instrumentation.patch"
cross_display_dnd="$root/patches/smithay-cross-display-dnd.patch"
display_render_id="$root/patches/smithay-display-qualified-render-id.patch"
seat_retirement="$root/patches/smithay-seat-retirement.patch"
selection_liveness="$root/patches/smithay-selection-source-liveness.patch"
ime_domain_route="$root/patches/smithay-input-method-domain-route.patch"
xdg_foreign_identity="$root/patches/smithay-xdg-foreign-domain-identity.patch"
cross_display_delivery="$root/patches/smithay-cross-display-event-delivery.patch"
selection_domain_retirement="$root/patches/smithay-selection-domain-retirement.patch"
scoped_domain_route="$root/patches/smithay-scoped-selection-domain-route.patch"
ime_repeat_config="$root/patches/smithay-ime-repeat-config.patch"
late_pointer="$root/patches/smithay-late-pointer-enter.patch"
rejected_selection="$root/patches/smithay-rejected-selection.patch"
key=$(sha256sum "$patch" "$accounting" "$popup" "$primary" "$lock" "$clipboard" "$sampling" "$idle" "$dpms" "$retired" "$scoped" "$gui_scoped" "$passive_owner" "$pointer" "$ime" "$dnd" "$key_release" "$subsurface" "$primary_fence" "$readback" "$role_retirement" "$readback_pbo" "$release_instrumentation" "$cross_display_dnd" "$display_render_id" "$seat_retirement" "$selection_liveness" "$ime_domain_route" "$xdg_foreign_identity" "$cross_display_delivery" "$selection_domain_retirement" "$scoped_domain_route" "$ime_repeat_config" "$late_pointer" "$rejected_selection" | cut -d' ' -f1 | sha256sum | cut -d' ' -f1)
mkdir -p "$work"
if [ -f "$work/$crate/.mywm-patch" ] && [ "$(cat "$work/$crate/.mywm-patch")" = "$key" ]; then exit 0; fi
valid() { [ -f "$1" ] && printf '%s  %s\n' "$sha" "$1" | sha256sum -c --status -; }
if ! valid "$archive"; then
    temp=$(mktemp "$work/$crate.download.XXXXXX")
    found=0
    for f in "${CARGO_HOME:-$HOME/.cargo}"/registry/cache/*/"$crate.crate"; do
        if valid "$f"; then cp "$f" "$temp"; found=1; break; fi
    done
    if [ "$found" = 0 ]; then curl -fL --retry 2 "https://static.crates.io/crates/smithay/$crate.crate" -o "$temp"; fi
    valid "$temp" || { rm -f "$temp"; echo 'Smithay checksum mismatch' >&2; exit 1; }
    mv "$temp" "$archive"
fi
stage=$(mktemp -d "$work/$crate.stage.XXXXXX")
tar -xzf "$archive" --no-same-owner --no-same-permissions -C "$stage"
patch -d "$stage/$crate" --batch -p1 < "$patch"
patch -d "$stage/$crate" --batch -p1 < "$accounting"
patch -d "$stage/$crate" --batch -p1 < "$popup"
patch -d "$stage/$crate" --batch -p1 < "$primary"
patch -d "$stage/$crate" --batch -p1 < "$lock"
patch -d "$stage/$crate" --batch -p1 < "$clipboard"
patch -d "$stage/$crate" --batch -p1 < "$sampling"
patch -d "$stage/$crate" --batch -p1 < "$idle"
patch -d "$stage/$crate" --batch -p1 < "$dpms"
patch -d "$stage/$crate" --batch -p1 < "$retired"
patch -d "$stage/$crate" --batch -p1 < "$scoped"
patch -d "$stage/$crate" --batch -p1 < "$gui_scoped"
patch -d "$stage/$crate" --batch -p1 < "$passive_owner"
patch -d "$stage/$crate" --batch -p1 < "$pointer"
patch -d "$stage/$crate" --batch -p1 < "$ime"
patch -d "$stage/$crate" --batch -p1 < "$dnd"
patch -d "$stage/$crate" --batch -p1 < "$subsurface"
patch -d "$stage/$crate" --batch -p1 < "$primary_fence"
patch -d "$stage/$crate" --batch -p1 < "$readback"
patch -d "$stage/$crate" --batch -p1 < "$role_retirement"
patch -d "$stage/$crate" --batch -p1 < "$readback_pbo"
patch -d "$stage/$crate" --batch -p1 < "$key_release"
patch -d "$stage/$crate" --batch -p1 < "$release_instrumentation"
patch -d "$stage/$crate" --batch -p1 < "$cross_display_dnd"
patch -d "$stage/$crate" --batch -p1 < "$display_render_id"
patch -d "$stage/$crate" --batch -p1 < "$seat_retirement"
patch -d "$stage/$crate" --batch -p1 < "$selection_liveness"
patch -d "$stage/$crate" --batch -p1 < "$ime_domain_route"
patch -d "$stage/$crate" --batch -p1 < "$xdg_foreign_identity"
patch -d "$stage/$crate" --batch -p1 < "$cross_display_delivery"
patch -d "$stage/$crate" --batch -p1 < "$selection_domain_retirement"
patch -d "$stage/$crate" --batch -p1 < "$scoped_domain_route"
patch -d "$stage/$crate" --batch -p1 < "$ime_repeat_config"
patch -d "$stage/$crate" --batch -p1 < "$late_pointer"
patch -d "$stage/$crate" --batch -p1 < "$rejected_selection"
printf '%s\n' "$key" > "$stage/$crate/.mywm-patch"
if [ -e "$work/$crate" ]; then mv "$work/$crate" "$work/$crate.old.$$"; fi
mv "$stage/$crate" "$work/$crate"
rmdir "$stage"
