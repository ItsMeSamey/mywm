//! Native client idle inhibition and presentation feedback. Neither protocol
//! authorizes background capture, simulated input, or bypassing a manual lock.
use crate::MyWm;
use smithay::{
    backend::{
        drm::{DrmEventMetadata as EventMetadata, DrmEventTime as Time},
        renderer::{element::RenderElementStates, utils::with_renderer_surface_state},
    },
    desktop::utils::{
        SurfacePresentationFeedback, surface_presentation_feedback_flags_from_states,
    },
    output::Output,
    reexports::{
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
        wayland_server::{Resource, protocol::wl_surface::WlSurface},
    },
    wayland::{
        compositor::{get_parent, with_states},
        idle_inhibit::IdleInhibitHandler,
        presentation::{PresentationFeedbackCachedState, Refresh},
    },
};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct IdleInhibition {
    surfaces: HashMap<WlSurface, usize>,
    dirty: bool,
    active: bool,
}
fn adjust_count<T: Eq + std::hash::Hash>(counts: &mut HashMap<T, usize>, item: T, inhibit: bool) {
    if inhibit {
        let count = counts.entry(item).or_default();
        *count = count.saturating_add(1);
    } else if let Some(count) = counts.get_mut(&item) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            counts.remove(&item);
        }
    }
}
impl IdleInhibition {
    fn forget(&mut self, surface: &WlSurface) {
        if self.surfaces.remove(surface).is_some() {
            self.dirty = true;
        }
    }
}
fn admitted_inhibitor(output_active: bool, locked: bool, mapped: bool, attached: bool) -> bool {
    output_active && !locked && mapped && attached
}
fn restart_idle_after_inhibition(
    previous: bool,
    active: bool,
    locked: bool,
    output_active: bool,
) -> bool {
    previous && !active && !locked && output_active
}
impl IdleInhibitHandler for MyWm {
    fn inhibit(&mut self, surface: WlSurface) {
        adjust_count(&mut self.idle_inhibition.surfaces, surface, true);
        self.idle_inhibition.dirty = true;
    }
    fn uninhibit(&mut self, surface: WlSurface) {
        adjust_count(&mut self.idle_inhibition.surfaces, surface, false);
        self.idle_inhibition.dirty = true;
    }
}
smithay::delegate_idle_inhibit!(MyWm);

impl MyWm {
    pub(crate) fn idle_inhibited(&self) -> bool {
        !self.locked && self.visibility.is_output_active() && self.idle_inhibition.active
    }
    pub(crate) fn idle_inhibition_changed(&mut self) {
        if !self.idle_inhibition.surfaces.is_empty() {
            self.idle_inhibition.dirty = true;
        }
    }
    pub(crate) fn forget_protocol_surface(&mut self, surface: &WlSurface) {
        self.idle_inhibition.forget(surface);
        self.presentation_feedback.pending.remove(surface);
    }
    /// Only surfaces on the actually mapped current desktop can inhibit.
    /// A window capture does not make an off-workspace window display-visible.
    /// As in compositor visibility, do not infer opaque occlusion from a
    /// rectangle alone; mapped/translucently overlapping windows are admitted.
    pub(crate) fn sync_idle_inhibition(&mut self, visibility_changed: bool) {
        if !visibility_changed && !self.idle_inhibition.dirty {
            return;
        }
        self.idle_inhibition.dirty = false;
        self.idle_inhibition.surfaces.retain(|s, _| s.is_alive());
        let active = self.idle_inhibition.surfaces.keys().any(|surface| {
            let attached =
                with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false);
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            let top = self
                .popups
                .find_popup(&root)
                .and_then(|popup| smithay::desktop::find_popup_root_surface(&popup).ok())
                .unwrap_or(root);
            let mapped = self.space.elements().any(|w| {
                w.toplevel().is_some_and(|t| t.wl_surface() == &top)
                    && self.space.element_location(w).is_some()
                    && !w.geometry().size.is_empty()
            });
            admitted_inhibitor(
                self.visibility.is_output_active(),
                self.locked,
                mapped,
                attached,
            )
        });
        if restart_idle_after_inhibition(
            self.idle_inhibition.active,
            active,
            self.locked,
            self.visibility.is_output_active(),
        ) {
            // The idle countdown starts again when the visible inhibitor
            // leaves. A movie ending after hours must not instantly lock.
            self.last_activity = Instant::now();
        }
        self.idle_inhibition.active = active;
    }
}

/// Only surfaces that actually requested presentation create cached feedback
/// state. The normal commit path checks has<T> without allocating a cache.
#[derive(Default)]
pub(crate) struct PresentationPending {
    pub enabled: bool,
    pending: HashSet<WlSurface>,
}
impl PresentationPending {
    pub(crate) fn committed(&mut self, surface: &WlSurface) {
        if !self.enabled {
            return;
        }
        let requested = with_states(surface, |states| {
            states.cached_state.has::<PresentationFeedbackCachedState>()
                && !states
                    .cached_state
                    .get::<PresentationFeedbackCachedState>()
                    .current()
                    .callbacks
                    .is_empty()
        });
        if requested {
            self.pending.insert(surface.clone());
        }
    }
    /// Collect only feedback for surfaces the renderer reports as presented
    /// in this specific frame. All skipped/hidden/unmapped callbacks drop
    /// as discarded; a frozen/captured-only surface does not claim scanout.
    pub(crate) fn collect(
        &mut self,
        states: &RenderElementStates,
    ) -> Vec<SurfacePresentationFeedback> {
        let mut presented = Vec::new();
        for surface in self.pending.drain() {
            if !surface.is_alive() {
                continue;
            }
            let visible = states.element_was_presented(&surface);
            let flags = if visible {
                surface_presentation_feedback_flags_from_states(&surface, states)
            } else {
                Kind::empty()
            };
            let feedback = with_states(&surface, |s| {
                SurfacePresentationFeedback::from_states(s, flags)
            });
            if let Some(feedback) = feedback {
                if visible {
                    presented.push(feedback);
                }
                // SurfacePresentationFeedback::drop discards unpresented.
            }
        }
        presented
    }
    pub(crate) fn discard(&mut self) {
        for surface in self.pending.drain() {
            if surface.is_alive() {
                with_states(&surface, |s| {
                    drop(SurfacePresentationFeedback::from_states(s, Kind::empty()))
                });
            }
        }
    }
}
smithay::delegate_presentation!(MyWm);

/// One queue receipt at most; no allocations/collection when no client
/// requested feedback. Drop on error, device pause or replacement; Smithay
/// discards any remaining callback when SurfacePresentationFeedback drops.
#[derive(Default)]
pub(crate) struct PresentationReceipt {
    feedback: Option<(u64, Vec<SurfacePresentationFeedback>)>,
    sequence: Option<u64>,
}
fn extend_sequence(previous: Option<u64>, next: u32) -> u64 {
    let Some(previous) = previous else {
        return u64::from(next);
    };
    // Page flip sequence is the actual kernel counter with a 32-bit wrap.
    let hi = previous & !u64::from(u32::MAX);
    let low = previous as u32;
    let base = if next < low && low - next > u32::MAX / 2 {
        hi.saturating_add(1u64 << 32)
    } else {
        hi
    };
    base | u64::from(next)
}
fn monotonic_receipt(
    expected: u64,
    actual: u64,
    event: Option<EventMetadata>,
) -> Option<(Duration, u32)> {
    if expected != actual {
        return None;
    }
    match event {
        Some(EventMetadata {
            time: Time::Monotonic(time),
            sequence,
        }) => Some((time, sequence)),
        _ => None,
    }
}
impl PresentationReceipt {
    pub(crate) fn queued(&mut self, serial: u64, feedback: Vec<SurfacePresentationFeedback>) {
        debug_assert!(self.feedback.is_none());
        if !feedback.is_empty() {
            self.feedback = Some((serial, feedback));
        }
    }
    pub(crate) fn discard(&mut self) {
        self.feedback = None;
    }
    pub(crate) fn reset(&mut self) {
        self.discard();
        self.sequence = None;
    }
    pub(crate) fn presented(&mut self, serial: u64, output: &Output, event: Option<EventMetadata>) {
        // If this isn't the matching receipt, leave the actual outstanding
        // feedback alone. A monotonic hardware timestamp is mandatory.
        let Some((expected, _)) = self.feedback.as_ref() else {
            return;
        };
        if *expected != serial {
            return;
        }
        let (expected, mut callbacks) = self.feedback.take().unwrap();
        let Some((time, sequence)) = monotonic_receipt(expected, serial, event) else {
            return;
        };
        let seq = extend_sequence(self.sequence, sequence);
        self.sequence = Some(seq);
        let refresh = output
            .current_mode()
            .filter(|m| m.refresh > 0)
            .map(|m| {
                Refresh::Fixed(Duration::from_nanos(
                    1_000_000_000_000u64 / m.refresh as u64,
                ))
            })
            .unwrap_or(Refresh::Unknown);
        for feedback in &mut callbacks {
            feedback.presented(
                output,
                libc::CLOCK_MONOTONIC as u32,
                time,
                refresh,
                seq,
                Kind::Vsync,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_live_mapped_inhibitors_and_balanced_references() {
        let mut counts = HashMap::new();
        adjust_count(&mut counts, 7, true);
        adjust_count(&mut counts, 7, true);
        adjust_count(&mut counts, 7, false);
        assert_eq!(counts.get(&7), Some(&1));
        adjust_count(&mut counts, 7, false);
        assert!(!counts.contains_key(&7));
        assert!(admitted_inhibitor(true, false, true, true));
        for (a, b, c, d) in [
            (false, false, true, true),
            (true, true, true, true),
            (true, false, false, true),
            (true, false, true, false),
        ] {
            assert!(!admitted_inhibitor(a, b, c, d));
        }
    }
    #[test]
    fn losing_visible_inhibition_rearms_idle_but_lock_and_offscreen_do_not_wake() {
        assert!(restart_idle_after_inhibition(true, false, false, true));
        assert!(!restart_idle_after_inhibition(true, false, true, true));
        assert!(!restart_idle_after_inhibition(true, false, false, false));
        assert!(!restart_idle_after_inhibition(false, false, false, true));
        assert!(!restart_idle_after_inhibition(true, true, false, true));
    }
    #[test]
    fn only_matching_monotonic_kernel_receipt_can_present() {
        let time = Duration::from_micros(123456);
        let event = EventMetadata {
            time: Time::Monotonic(time),
            sequence: 37,
        };
        assert_eq!(monotonic_receipt(9, 9, Some(event)), Some((time, 37)));
        assert_eq!(monotonic_receipt(9, 8, Some(event)), None);
        assert_eq!(monotonic_receipt(9, 9, None), None);
        assert_eq!(
            monotonic_receipt(
                9,
                9,
                Some(EventMetadata {
                    time: Time::Realtime(std::time::SystemTime::UNIX_EPOCH),
                    sequence: 37
                })
            ),
            None
        );
    }
    #[test]
    fn extends_actual_kernel_sequence_without_inventing_frames() {
        assert_eq!(extend_sequence(None, 42), 42);
        assert_eq!(extend_sequence(Some(42), 44), 44);
        assert_eq!(
            extend_sequence(Some(u64::from(u32::MAX) - 1), 1),
            (1u64 << 32) + 1
        );
        assert_eq!(extend_sequence(Some((1u64 << 32) + 1), 3), (1u64 << 32) + 3);
    }
}
