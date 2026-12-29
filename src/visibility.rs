//! Protocol visibility is independent of keyboard focus. Only an actual
//! absence from presentation permits a suspended hint; a translucent
//! overlapping window does not prove the pixels below it are invisible.
use crate::MyWm;
use smithay::{
    desktop::Window,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::State, wayland_server::Resource,
    },
};
use std::{collections::HashSet, sync::{Arc, Weak}};

/// The single physical output may present a frozen raster independently
/// of the mapped desktop. Track only weak identity, never its pixel bytes.
/// A desired freeze or a failed/stale queue does not establish presentation.
#[derive(Default)]
pub(crate) struct FrozenPresentation {
    pending: Option<(u64, Option<Weak<Vec<u8>>>)>,
    presented: Option<Weak<Vec<u8>>>,
    live_fallback: bool,
}
impl FrozenPresentation {
    pub(crate) fn queued(&mut self, serial: u64, raster: Option<Weak<Vec<u8>>>) {
        self.pending = Some((serial, raster));
    }
    pub(crate) fn completed(&mut self, serial: u64) {
        if self.pending.as_ref().is_some_and(|(expected, _)| *expected == serial) {
            let (_, raster) = self.pending.take().unwrap();
            self.presented(raster);
        }
    }
    pub(crate) fn cancel_pending(&mut self) { self.pending = None; }
    pub(crate) fn presented(&mut self, raster: Option<Weak<Vec<u8>>>) {
        self.presented = raster;
        self.live_fallback = false;
    }
    pub(crate) fn clear(&mut self) {
        self.cancel_pending();
        self.presented(None);
    }
    pub(crate) fn live_fallback(&mut self, needed: bool) { self.live_fallback = needed; }
    fn matches(&self, current: Option<&Arc<Vec<u8>>>) -> bool {
        !self.live_fallback && self.presented.as_ref().zip(current)
            .is_some_and(|(raster, current)| raster.as_ptr() == Arc::as_ptr(current))
    }
}


/// A live desktop capture may target an inactive workspace without mapping
/// it on the physical output. Only the exact selected absolute workspace
/// participates; other workspaces in the same bank are not visible. A frozen
/// or fail-closed stream reports None and owns no live window imports.
pub(crate) fn workspace_captures<T: PartialEq, L>(
    captured_workspace: Option<usize>, active_workspace: usize, mapped: bool,
    workspaces: &[Vec<(T, L)>], window: &T,
) -> bool {
    let Some(workspace) = captured_workspace.filter(|&index| index < workspaces.len()) else {
        return false;
    };
    if workspace == active_workspace {
        mapped
    } else {
        workspaces[workspace].iter().any(|(member, _)| member == window)
    }
}

fn suspended(mapped: bool, captured: bool, blocked: bool, frozen_presented: bool) -> bool {
    blocked || !((mapped && !frozen_presented) || captured)
}

/// Cache requested state, not the last acknowledged client state: an older
/// ACK must never cause a duplicate configure or revert the newer intent.
pub(crate) struct Visibility {
    dirty: bool,
    output_active: bool,
    blocked: bool,
    frozen_presented: bool,
    pub(crate) frozen_scene: FrozenPresentation,
    captured: Option<Window>,
    captured_workspace: Option<usize>,
    suspended: HashSet<Window>,
}
impl Default for Visibility {
    fn default() -> Self {
        Self {
            dirty: true,
            output_active: true,
            blocked: false,
            frozen_presented: false,
            frozen_scene: FrozenPresentation::default(),
            captured: None,
            captured_workspace: None,
            suspended: HashSet::new(),
        }
    }
}
impl Visibility {
    pub(crate) fn changed(&mut self) {
        self.dirty = true;
    }
    pub(crate) fn is_output_active(&self) -> bool { self.output_active }
    fn desktop_changed(&self, blocked: bool, frozen_presented: bool) -> bool {
        self.dirty || self.blocked != blocked || self.frozen_presented != frozen_presented
    }
    pub(crate) fn output_active(&mut self, active: bool) {
        if !active { self.frozen_scene.clear(); }
        if self.output_active != active {
            self.output_active = active;
            self.changed();
        }
    }
    pub(crate) fn forget(&mut self, window: &Window) {
        self.suspended.remove(window);
        self.changed();
    }
    /// Also used before the first legal initial configure. A client on a
    /// hidden workspace may defer attaching a buffer until we unsuspend.
    fn set(&mut self, w: &Window, want: bool, initial: bool) -> bool {
        let Some(toplevel) = w.toplevel().filter(|t| t.alive()) else {
            return false;
        };
        if toplevel.xdg_toplevel().version() < 6 {
            return false;
        }
        if !initial && self.suspended.contains(w) == want {
            return false;
        }
        if want {
            self.suspended.insert(w.clone());
        } else {
            self.suspended.remove(w);
        }
        toplevel.with_pending_state(|state| {
            if want {
                state.states.set(State::Suspended);
            } else {
                state.states.unset(State::Suspended);
            }
        });
        // Do not send before the initial empty wl_surface.commit.
        !initial
            && toplevel.is_initial_configure_sent()
            && toplevel.send_pending_configure().is_some()
    }
}
// A cosmetic shutter is never retained through an actual inactive-output
// transition, even when no overlay traversal occurs (DPMS/VT or nested off).
fn retire_flash_on_output_inactive(flash:&mut Option<std::time::Instant>,active:bool){
    if !active {*flash=None;}
}
impl MyWm {
    pub(crate) fn set_output_active(&mut self,active:bool){
        retire_flash_on_output_inactive(&mut self.capture_flash,active);
        self.visibility.output_active(active);
    }
    pub(crate) fn frozen_desktop_presented(&self) -> bool {
        // Both current backends own one physical output. If that changes,
        // a single raster receipt cannot establish that every output has
        // stopped displaying a mapped client.
        self.space.outputs().count() == 1
            && self.visibility.frozen_scene.matches(self.frozen.as_ref().map(|f| &f.0))
    }
    pub(crate) fn initial_visibility(&mut self, w: &Window) {
        let mapped = self.space.element_location(w).is_some();
        let captured = self.share.window() == Some(w) || workspace_captures(
            self.share.captured_workspace(), self.active_workspace, mapped, &self.workspaces, w,
        );
        let want = suspended(mapped, captured, self.locked || !self.visibility.output_active, self.frozen_desktop_presented());
        self.visibility.set(w, want, true);
        self.visibility.changed();
    }

    /// Called after the event batch, and after native rendering can begin or
    /// stop a window cast/lock/DPMS transition. Membership changes mark dirty;
    /// the common frame-commit path only checks the cached small flags.
    /// No polling timer, no configuration for focus changes, no buffer
    /// release: Wayland owns the last committed attachment until replaced.
    pub(crate) fn sync_visibility(&mut self) -> bool {
        // Event-batch boundary covers non-input modal/DPMS transitions too;
        // the IME checks actual ownership again on incoming requests.
        let ime_changed=self.sync_ime_input_owner();
        let blocked = self.locked || !self.visibility.output_active;
        let idle_visibility_changed=self.visibility.dirty||self.visibility.blocked!=blocked;
        if self.isolation_enabled()&&idle_visibility_changed{self.domain_outputs.refresh_scene(&self.space);}
        self.sync_idle_inhibition(idle_visibility_changed);
        let captured = self.share.window();
        let captured_workspace = self.share.captured_workspace();
        let frozen_presented = self.frozen_desktop_presented();
        let visibility = &mut self.visibility;
        if !visibility.desktop_changed(blocked, frozen_presented)
            && visibility.captured.as_ref() == captured
            && visibility.captured_workspace == captured_workspace
        {
            return ime_changed;
        }
        if let Some(qos)=self.foreground_qos.as_mut() {qos.changed();}
        visibility.dirty = false;
        visibility.blocked = blocked;
        visibility.frozen_presented = frozen_presented;
        visibility.captured = captured.cloned();
        visibility.captured_workspace = captured_workspace;
        visibility
            .suspended
            .retain(|w| self.window_order.contains(w));
        let mut sent = false;
        for w in &self.window_order {
            // Space contains every active desktop window including visible
            // unfocused/side-by-side windows, subsurfaces and their popups.
            // Do not infer occlusion from a rectangle or opaque decoration.
            let mapped = self.space.element_location(w).is_some();
            let live_capture = captured == Some(w) || workspace_captures(
                captured_workspace, self.active_workspace, mapped, &self.workspaces, w,
            );
            let want = suspended(mapped, live_capture, blocked, frozen_presented);
            sent |= visibility.set(w, want, false);
        }
        if visibility.suspended.capacity() > 64
            && visibility.suspended.capacity() > visibility.suspended.len().saturating_mul(4)
        {
            visibility.suspended.shrink_to_fit();
        }
        sent||ime_changed
    }
}
#[cfg(test)]
mod tests {
    use super::{suspended, workspace_captures};
    #[test]
    fn exact_captured_workspace_not_whole_bank_is_protected() {
        let mut workspaces = vec![Vec::<(u32, ())>::new(); 10];
        workspaces[1].push((11, ()));
        workspaces[6].push((66, ()));
        workspaces[7].push((77, ()));
        assert!(workspace_captures(Some(6), 0, false, &workspaces, &66));
        assert!(!workspace_captures(Some(6), 0, true, &workspaces, &11));
        assert!(!workspace_captures(Some(6), 0, false, &workspaces, &77));
        assert!(workspace_captures(Some(0), 0, true, &workspaces, &1));
        assert!(!workspace_captures(Some(0), 0, false, &workspaces, &11));
        assert!(!workspace_captures(None, 0, true, &workspaces, &66));
        assert!(!workspace_captures(Some(10), 0, false, &workspaces, &66));
    }
    #[test]
    fn output_inactive_retires_cosmetic_flash_without_an_overlay_draw(){
        let at=std::time::Instant::now();let mut flash=Some(at);
        super::retire_flash_on_output_inactive(&mut flash,true);assert_eq!(flash,Some(at));
        super::retire_flash_on_output_inactive(&mut flash,false);assert_eq!(flash,None);
        // A rapid actual resume cannot resurrect the old mark.
        super::retire_flash_on_output_inactive(&mut flash,true);assert_eq!(flash,None);
        flash=Some(at);super::retire_flash_on_output_inactive(&mut flash,false);
        super::retire_flash_on_output_inactive(&mut flash,false);assert_eq!(flash,None);
    }
    #[test]
    fn freeze_receipt_is_exact_weak_and_fallback_resumes_live_demand() {
        use super::{Arc,FrozenPresentation,Visibility};
        let first=Arc::new(vec![1]);
        let second=Arc::new(vec![1]); // byte-equal, different screenshot
        let mut v=Visibility::default();
        v.dirty=false;
        let mut f=FrozenPresentation::default();
        assert!(!f.matches(Some(&first))); // requested freeze, live first sample
        f.queued(11,Some(Arc::downgrade(&first)));
        assert_eq!(Arc::strong_count(&first),1);
        assert!(!f.matches(Some(&first)));
        f.completed(10); // stale receipt
        assert!(!f.matches(Some(&first)));
        f.completed(11);
        assert!(f.matches(Some(&first)));
        assert!(!f.matches(Some(&second)));
        assert!(!f.matches(None));
        assert!(v.desktop_changed(false,f.matches(Some(&first))));
        v.frozen_presented=true;
        assert!(!v.desktop_changed(false,f.matches(Some(&first))));
        assert!(v.desktop_changed(false,f.matches(None))); // unfreeze restores
        assert!(suspended(true,false,false,true));
        assert!(!suspended(true,true,false,true)); // exact capture survives
        assert!(!suspended(false,true,false,true));
        assert!(suspended(false,true,true,true)); // lock/inactive blocks
        f.live_fallback(true);
        assert!(!f.matches(Some(&first)));
        assert!(!suspended(true,false,false,f.matches(Some(&first))));
        assert!(v.desktop_changed(false,f.matches(Some(&first))));
        // Existing accepted raster can resume with an unchanged/empty frame;
        // import success alone never admits a different requested snapshot.
        f.live_fallback(false);
        assert!(f.matches(Some(&first)));
        assert!(!f.matches(Some(&second)));
        f.queued(12,None);
        f.cancel_pending(); // failed queue/receipt can't remove accepted raster
        f.completed(12);
        assert!(f.matches(Some(&first)));
        f.queued(13,None);
        f.completed(13);
        assert!(!f.matches(Some(&first)));
        f.queued(14,Some(Arc::downgrade(&second)));
        f.clear(); // output inactive
        f.completed(14);
        assert!(!f.matches(Some(&second)));
        f.presented(Some(Arc::downgrade(&second))); // nested accepted submit
        assert!(f.matches(Some(&second)));
        assert_eq!(Arc::strong_count(&second),1);
        drop(second);
        assert!(f.presented.as_ref().unwrap().upgrade().is_none());
    }
    #[test]
    fn genuine_visibility_not_focus() {
        assert!(!suspended(true, false, false, false));
        assert!(suspended(false, false, false, false));
        assert!(!suspended(false, true, false, false)); // hidden selected window cast
        assert!(!suspended(true, true, false, false));
        assert!(suspended(true, false, true, false)); // lock, inactive display
        assert!(suspended(false, true, true, false)); // capture halted when locked/off
    }
}
