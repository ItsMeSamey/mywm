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
use std::collections::HashSet;

fn suspended(mapped: bool, captured: bool, blocked: bool) -> bool {
    blocked || !(mapped || captured)
}

/// Cache requested state, not the last acknowledged client state: an older
/// ACK must never cause a duplicate configure or revert the newer intent.
pub(crate) struct Visibility {
    dirty: bool,
    output_active: bool,
    blocked: bool,
    captured: Option<Window>,
    suspended: HashSet<Window>,
}
impl Default for Visibility {
    fn default() -> Self {
        Self {
            dirty: true,
            output_active: true,
            blocked: false,
            captured: None,
            suspended: HashSet::new(),
        }
    }
}
impl Visibility {
    pub(crate) fn changed(&mut self) {
        self.dirty = true;
    }
    pub(crate) fn output_active(&mut self, active: bool) {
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
impl MyWm {
    pub(crate) fn initial_visibility(&mut self, w: &Window) {
        let want = suspended(
            self.space.element_location(w).is_some(),
            self.share.window() == Some(w),
            self.locked || !self.visibility.output_active,
        );
        self.visibility.set(w, want, true);
        self.visibility.changed();
    }

    /// Called after the event batch, and after native rendering can begin or
    /// stop a window cast/lock/DPMS transition. Membership changes mark dirty;
    /// the common frame-commit path only checks the cached small flags.
    /// No polling timer, no configuration for focus changes, no buffer
    /// release: Wayland owns the last committed attachment until replaced.
    pub(crate) fn sync_visibility(&mut self) -> bool {
        let blocked = self.locked || !self.visibility.output_active;
        let captured = self.share.window();
        let visibility = &mut self.visibility;
        if !visibility.dirty
            && visibility.blocked == blocked
            && visibility.captured.as_ref() == captured
        {
            return false;
        }
        visibility.dirty = false;
        visibility.blocked = blocked;
        visibility.captured = captured.cloned();
        visibility
            .suspended
            .retain(|w| self.window_order.contains(w));
        let mut sent = false;
        for w in &self.window_order {
            // Space contains every active desktop window including visible
            // unfocused/side-by-side windows, subsurfaces and their popups.
            // Do not infer occlusion from a rectangle or opaque decoration.
            let want = suspended(
                self.space.element_location(w).is_some(),
                captured == Some(w),
                blocked,
            );
            sent |= visibility.set(w, want, false);
        }
        if visibility.suspended.capacity() > 64
            && visibility.suspended.capacity() > visibility.suspended.len().saturating_mul(4)
        {
            visibility.suspended.shrink_to_fit();
        }
        sent
    }
}
#[cfg(test)]
mod tests {
    use super::suspended;
    #[test]
    fn genuine_visibility_not_focus() {
        assert!(!suspended(true, false, false));
        assert!(suspended(false, false, false));
        assert!(!suspended(false, true, false)); // hidden selected window cast
        assert!(!suspended(true, true, false));
        assert!(suspended(true, false, true)); // lock, inactive display
        assert!(suspended(false, true, true)); // capture halted when locked/off
    }
}
