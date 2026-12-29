//! Native client idle inhibition and presentation feedback. Neither protocol
//! authorizes background capture, simulated input, or bypassing a manual lock.
use crate::MyWm;
use crate::session_domain::{ScopedResource, same_object};
type ScopedSurface=ScopedResource<WlSurface>;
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
struct Inhibitor {
    references:usize,
    // Some only for an exact known live toplevel root. Popup/subsurface
    // or not-yet-mapped unknown roles stay on the conservative path.
    direct_attachment:Option<bool>,
}
#[derive(Default)]
pub(crate) struct IdleInhibition {
    surfaces: HashMap<ScopedSurface, Inhibitor>,
    dirty: bool,
    active: bool,
    complex:bool,
}
fn adjust_count<T: Eq + std::hash::Hash>(counts:&mut HashMap<T,Inhibitor>,item:T,inhibit:bool)->bool{
    if inhibit{
        let entry=counts.entry(item).or_default();
        let added=entry.references==0;
        entry.references=entry.references.saturating_add(1);
        added
    }else if let Some(entry)=counts.get_mut(&item){
        entry.references=entry.references.saturating_sub(1);
        if entry.references==0{counts.remove(&item);return true;}
        false
    }else{false}
}
fn attachment_changed(entry:&mut Inhibitor,attached:bool)->bool{
    if let Some(previous)=entry.direct_attachment{
        entry.direct_attachment=Some(attached);
        return previous!=attached;
    }
    false
}
fn observe_commit<T:Eq+std::hash::Hash>(surfaces:&HashMap<T,Inhibitor>,complex:bool,dirty:&mut bool,surface:&T)->bool{
    if surfaces.is_empty(){return false;}
    if complex{
        // Hierarchy/mapping of non-toplevel roles can change on their
        // parent commits. Do not optimize away the conservative scan.
        *dirty=true;
        return false;
    }
    !*dirty&&surfaces.get(surface).is_some_and(|entry|entry.direct_attachment.is_some())
}
impl IdleInhibition {
    fn forget(&mut self, surface: &WlSurface) {
        if ScopedSurface::new(surface.clone()).is_some_and(|s|self.surfaces.remove(&s).is_some())||self.complex {
            // An ancestor of a complex inhibitor may be destroyed before
            // the inhibitor object itself is released.
            self.dirty = true;
        }
    }
    fn observe_commit(&mut self,surface:&WlSurface)->bool{
        ScopedSurface::new(surface.clone()).is_some_and(|s|observe_commit(&self.surfaces,self.complex,&mut self.dirty,&s))
    }
    fn observe_attachment(&mut self,surface:&WlSurface,attached:bool){
        if ScopedSurface::new(surface.clone()).is_some_and(|s|self.surfaces.get_mut(&s).is_some_and(|entry|attachment_changed(entry,attached))){
            self.dirty=true;
        }
    }
}
// Match Smithay's render tree: any ancestor lacking a surface view prunes
// the entire subtree, even if the leaf keeps its own attached buffer.
// Only run this on complex inhibitors; ordinary root frames retain the
// direct attachment cache. The Wayland subsurface graph is acyclic.
fn rendered_subsurface_root<T>(
    mut surface: T,
    mut parent: impl FnMut(&T) -> Option<T>,
    mut has_view: impl FnMut(&T) -> bool,
) -> Option<T> {
    loop {
        if !has_view(&surface) {
            return None;
        }
        match parent(&surface) {
            Some(next) => surface = next,
            None => return Some(surface),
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
        let Some(surface)=ScopedSurface::new(surface) else {return;};
        if adjust_count(&mut self.idle_inhibition.surfaces,surface,true){
            // Unknown until the next visibility sync classifies this role.
            self.idle_inhibition.complex=true;
            self.idle_inhibition.dirty=true;
        }
    }
    fn uninhibit(&mut self, surface: WlSurface) {
        let Some(surface)=ScopedSurface::new(surface) else {return;};
        if adjust_count(&mut self.idle_inhibition.surfaces,surface,false){
            self.idle_inhibition.dirty=true;
        }
    }
}
smithay::delegate_idle_inhibit!(MyWm);

impl MyWm {
    pub(crate) fn idle_inhibited(&self) -> bool {
        !self.locked && self.visibility.is_output_active() && self.idle_inhibition.active
    }
    pub(crate) fn begin_idle_inhibition_commit(&mut self,surface:&WlSurface)->bool{
        self.idle_inhibition.observe_commit(surface)
    }
    pub(crate) fn observe_idle_attachment(&mut self,surface:&WlSurface,attached:bool){
        self.idle_inhibition.observe_attachment(surface,attached);
    }
    pub(crate) fn idle_inhibition_direct(&self,surface:&WlSurface)->bool{
        ScopedSurface::new(surface.clone()).is_some_and(|s|self.idle_inhibition.surfaces.get(&s).is_some_and(|entry|entry.direct_attachment.is_some()))
    }
    pub(crate) fn idle_inhibition_geometry(&mut self,root:&WlSurface,was_empty:bool,is_empty:bool){
        if was_empty!=is_empty&&ScopedSurface::new(root.clone()).is_some_and(|s|self.idle_inhibition.surfaces.contains_key(&s)){
            self.idle_inhibition.dirty=true;
        }
    }
    pub(crate) fn idle_inhibition_hierarchy_changed(&mut self){
        if self.idle_inhibition.complex{self.idle_inhibition.dirty=true;}
    }
    pub(crate) fn forget_protocol_surface(&mut self, surface: &WlSurface) {
        self.idle_inhibition.forget(surface);
        if let Some(surface)=ScopedSurface::new(surface.clone()){self.presentation_feedback.pending.remove(&surface);}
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
        let mut active=false;
        let mut complex=false;
        let output_active=self.visibility.is_output_active();
        let locked=self.locked;
        for (surface,entry) in &mut self.idle_inhibition.surfaces{
            let attached=with_renderer_surface_state(surface,|s|s.buffer().is_some()).unwrap_or(false);
            // A real xdg-toplevel root has no mutable parent relation.
            // Membership/geometry changes already invalidate visibility.
            let direct=if get_parent(surface).is_none(){
                self.window_order.iter().find(|w|w.toplevel().is_some_and(|t|t.alive()&&same_object(t.wl_surface(),surface.resource())))
            }else{None};
            let mapped=if let Some(window)=direct{
                entry.direct_attachment=Some(attached);
                self.space.element_location(window).is_some()&&!window.geometry().size.is_empty()
            }else{
                entry.direct_attachment=None;
                complex=true;
                // Preserve the old conservative ancestry logic for roles
                // whose actual attachment can change in a parent commit.
                let root=rendered_subsurface_root(surface.resource().clone(),get_parent,|ancestor| {
                    ancestor.is_alive() && with_renderer_surface_state(ancestor,|s|s.view().is_some()).unwrap_or(false)
                });
                root.is_some_and(|root| {
                    let top=crate::state::find_domain_popup(&self.domain_protocols,&root)
                        .and_then(|popup|smithay::desktop::find_popup_root_surface(&popup).ok()).unwrap_or(root);
                    self.space.elements().any(|w|w.toplevel().is_some_and(|t|same_object(t.wl_surface(),&top))
                        && self.space.element_location(w).is_some()&&!w.geometry().size.is_empty())
                })
            };
            active|=admitted_inhibitor(output_active,locked,mapped,attached);
        }
        self.idle_inhibition.complex=complex;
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
    pending: HashSet<ScopedSurface>,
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
            if let Some(surface)=ScopedSurface::new(surface.clone()){self.pending.insert(surface);}
        }
    }
    /// Collect only feedback for surfaces the renderer reports as presented
    /// in this specific frame. All skipped/hidden/unmapped callbacks drop
    /// as discarded; a frozen/captured-only surface does not claim scanout.
    pub(crate) fn collect(
        &mut self,
        states: &RenderElementStates,
    ) -> Vec<(crate::session_domain::DomainId,SurfacePresentationFeedback)> {
        let mut presented = Vec::new();
        for surface in self.pending.drain() {
            if !surface.is_alive() {
                continue;
            }
            let visible = states.element_was_presented(surface.resource());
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
                    if let Some(owner)=crate::session_domain::object_id(surface.resource()){presented.push((owner.domain,feedback));}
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
    feedback: Option<(u64, Vec<(crate::session_domain::DomainId,SurfacePresentationFeedback)>)>,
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
    pub(crate) fn queued(&mut self, serial: u64, feedback: Vec<(crate::session_domain::DomainId,SurfacePresentationFeedback)>) {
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
    pub(crate) fn presented(&mut self, serial: u64, output: &Output, event: Option<EventMetadata>,mirrors:Option<&crate::domain_outputs::DomainOutputs>) {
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
        for (domain,feedback) in &mut callbacks {
            // Actual hardware receipt is shared, but sync_output is a
            // backend-local wl_output on the callback's genuine display.
            let advertised=match mirrors{Some(m)=>{let Some(out)=m.advertised(*domain,output)else{continue;};out},None=>output};
            feedback.presented(
                advertised,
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
        assert_eq!(counts.get(&7).map(|entry|entry.references),Some(1));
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
    fn hidden_intermediate_or_detached_subsurface_cannot_inhibit() {
        // The leaf remains attached throughout. The intermediate ancestor
        // may lose its renderer view or be detached without a leaf commit.
        let mut parents = [None, None, Some(1usize), Some(2usize)];
        let mut views = [false, true, true, true];
        let root = |parents: &[Option<usize>], views: &[bool]|
            rendered_subsurface_root(3, |surface| parents[*surface], |surface| views[*surface]);
        let allowed = |root| admitted_inhibitor(true, false, root == Some(1), true);
        assert!(allowed(root(&parents, &views)));
        views[2] = false;
        assert!(!allowed(root(&parents, &views)));
        views[2] = true;
        assert!(allowed(root(&parents, &views)));
        parents[2] = None;
        assert!(!allowed(root(&parents, &views)));
        parents[2] = Some(1);
        assert!(allowed(root(&parents, &views)));
    }
    #[test]
    fn direct_frame_attachment_cache_changes_only_on_real_transition(){
        let mut direct=Inhibitor{references:1,direct_attachment:Some(true)};
        for _ in 0..1000{assert!(!attachment_changed(&mut direct,true));}
        assert!(attachment_changed(&mut direct,false));
        assert!(!attachment_changed(&mut direct,false));
        assert!(attachment_changed(&mut direct,true));
        let mut unknown=Inhibitor{references:1,direct_attachment:None};
        assert!(!attachment_changed(&mut unknown,true));
        assert!(unknown.direct_attachment.is_none()); // conservative only
        let mut counts=HashMap::new();
        assert!(adjust_count(&mut counts,1,true));
        counts.get_mut(&1).unwrap().direct_attachment=Some(true);
        assert!(!adjust_count(&mut counts,1,true));
        assert!(!adjust_count(&mut counts,1,false));
        assert_eq!(counts.get(&1).unwrap().direct_attachment,Some(true));
        let mut dirty=false;
        for _ in 0..1000{
            assert!(!observe_commit(&counts,false,&mut dirty,&99)); // unrelated frame
            assert!(observe_commit(&counts,false,&mut dirty,&1)); // direct root
            assert!(!dirty);
        }
        assert!(!observe_commit(&counts,true,&mut dirty,&99)); // complex fallback
        assert!(dirty);
        assert!(!observe_commit(&counts,false,&mut dirty,&1)); // already dirty, no extra check
        assert!(adjust_count(&mut counts,1,false));
        assert!(counts.is_empty());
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
