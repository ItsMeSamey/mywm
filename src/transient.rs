//! xdg-shell transient placement. A parent is a protocol relationship, not
//! a window title, application identity, fixed-size hint or modal flag.
use crate::resource_identity::{same_object,same_optional};
use crate::MyWm;
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    desktop::Window,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::State,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, Rectangle, Serial, Size},
    wayland::{
        compositor::with_states,
        shell::xdg::{ToplevelSurface, XdgToplevelSurfaceData},
    },
};

pub(crate) struct PendingToplevel {
    pub window: Window,
    pub workspace: usize,
    pub group: Option<Window>,
    pub restore_float: Option<Rectangle<i32, Logical>>,
    // A previously managed root may retain imported descendant textures
    // across null-buffer unmap. Fresh, never-mapped roles need no scan.
    pub reclaim_imports: bool,
}

pub(crate) fn launch_float(
    value: &[u8],
    output: Rectangle<i32, Logical>,
) -> Option<Rectangle<i32, Logical>> {
    let (w, h) = std::str::from_utf8(value).ok()?.split_once('x')?;
    let width = w.parse::<i32>().ok()?.min(output.size.w);
    let height = h.parse::<i32>().ok()?.min(output.size.h);
    if width <= 0 || height <= 0 {
        return None;
    }
    let x = output.loc.x + (output.size.w - width) / 2;
    let y = output.loc.y + (output.size.h - height) / 2;
    Some(Rectangle::new((x, y).into(), (width, height).into()))
}

#[test]
fn launch_float_is_centered_and_fits_the_output() {
    let output = Rectangle::new((-200, 40).into(), (800, 600).into());
    let rect = launch_float(b"440x320", output).unwrap();
    assert_eq!(rect.loc, (-20, 180).into());
    assert_eq!(rect.size, (440, 320).into());
    assert_eq!(launch_float(b"900x800", output), Some(output));
    assert!(launch_float(b"0x0", output).is_none());
    assert!(launch_float(b"bad", output).is_none());
}

fn protocol_parent(t: &ToplevelSurface) -> Option<WlSurface> {
    with_states(t.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok()?.parent.clone())
    })
}
fn set_parent(t: &ToplevelSurface, parent: Option<WlSurface>) {
    if !t.alive() {
        return;
    }
    with_states(t.wl_surface(), |states| {
        if let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() {
            data.lock().unwrap().parent = parent;
        }
    });
}
fn modal(t: &ToplevelSurface) -> bool {
    with_states(t.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .is_some_and(|data| data.lock().unwrap().modal)
    })
}
pub(crate) fn client_mapped(w: &Window) -> bool {
    w.toplevel().is_some_and(|t| {
        t.alive()
            && with_renderer_surface_state(t.wl_surface(), |s| s.buffer().is_some())
                .unwrap_or(false)
    })
}

// Decide before changing either visual activation or physical keyboard
// focus. A same-root popup is still the actual target; never replace its
// focus with the parent merely to raise that parent.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum FocusAdmission { Ordinary, PreservePopup, RetirePopup, Refuse }
fn focus_admission<T: PartialEq>(grabbed: bool, owned_popup_root: Option<&T>, target: &T) -> FocusAdmission {
    if !grabbed { return FocusAdmission::Ordinary; }
    match owned_popup_root {
        Some(root) if root == target => FocusAdmission::PreservePopup,
        Some(_) => FocusAdmission::RetirePopup,
        None => FocusAdmission::Refuse,
    }
}
fn preferred_geometry(
    output: Rectangle<i32, Logical>,
    anchor: Rectangle<i32, Logical>,
    size: Size<i32, Logical>,
) -> Point<i32, Logical> {
    // Width/height are the client's chosen dimensions, even if larger than
    // the parent. Keep its origin reachable on the output; no forced size.
    let axis = |origin: i32, extent: i32, anchor_origin: i32, anchor_extent: i32, chosen: i32| {
        anchor_origin
            .saturating_add(anchor_extent.saturating_sub(chosen) / 2)
            .clamp(
                origin,
                origin.saturating_add(extent.saturating_sub(chosen).max(0)),
            )
    };
    (
        axis(
            output.loc.x,
            output.size.w,
            anchor.loc.x,
            anchor.size.w,
            size.w,
        ),
        axis(
            output.loc.y,
            output.size.h,
            anchor.loc.y,
            anchor.size.h,
            size.h,
        ),
    )
        .into()
}
fn clear_tile_state(t: &ToplevelSurface, bounds: Option<Size<i32, Logical>>, natural: bool) {
    t.with_pending_state(|s| {
        for flag in [
            State::TiledLeft,
            State::TiledRight,
            State::TiledTop,
            State::TiledBottom,
        ] {
            s.states.unset(flag);
        }
        if natural {
            s.states.unset(State::Fullscreen);
            s.states.unset(State::Maximized);
            s.fullscreen_output = None;
            s.size = None;
        }
        s.bounds = bounds;
    });
}
impl MyWm {
    pub(crate) fn replacement_focus(&self, preferred: Option<Window>) -> Option<Window> {
        let visible = preferred.as_ref().filter(|w| self.space.element_location(w).is_some());
        crate::focus_policy::replacement(visible, self.space.elements(), client_mapped).cloned()
    }

    fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        self.window_order
            .iter()
            .find(|w| w.toplevel().is_some_and(|t| same_object(t.wl_surface(),surface)))
            .cloned()
    }
    pub(crate) fn parent_window(&self, w: &Window) -> Option<Window> {
        let p = protocol_parent(w.toplevel()?)?;
        self.window_for_surface(&p).filter(client_mapped)
    }
    pub(crate) fn protocol_transient(&self, t: &ToplevelSurface) -> bool {
        protocol_parent(t)
            .and_then(|p| self.window_for_surface(&p))
            .is_some_and(|p| client_mapped(&p))
    }
    pub(crate) fn is_modal_dialog(&self, w: &Window) -> bool {
        self.is_transient(w) && w.toplevel().is_some_and(modal)
    }
    pub(crate) fn is_transient(&self, w: &Window) -> bool {
        self.parent_window(w).is_some()
    }
    pub(crate) fn window_workspace(&self, w: &Window) -> Option<usize> {
        if self.space.element_location(w).is_some() {
            Some(self.active_workspace)
        } else if let Some((_, ws, _)) = self.minimized.iter().find(|(v, _, _)| v == w) {
            Some(*ws)
        } else {
            self.workspaces
                .iter()
                .position(|list| list.iter().any(|(v, _)| v == w))
        }
    }
    fn window_rect(&self, w: &Window) -> Option<Rectangle<i32, Logical>> {
        self.space.element_geometry(w).or_else(|| {
            let loc = self
                .workspaces
                .iter()
                .flatten()
                .find_map(|(v, p)| (v == w).then_some(*p))
                .or_else(|| {
                    self.minimized
                        .iter()
                        .find_map(|(v, _, p)| (v == w).then_some(*p))
                })?;
            let size = w.geometry().size;
            (!size.is_empty()).then_some(Rectangle::new(loc, size))
        })
    }
    fn output_bounds(&self) -> Option<Rectangle<i32, Logical>> {
        self.space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
    }
    /// Defer policy until the first xdg-surface commit. Clients send
    /// set_parent and decoration requests after creating the toplevel.
    pub(crate) fn prepare_toplevel(&mut self, surface: &WlSurface) {
        let Some(i) = self.pending_toplevels.iter().position(|p| {
            p.window
                .toplevel()
                .is_some_and(|t| same_object(t.wl_surface(),surface))
        }) else {
            return;
        };
        let PendingToplevel {
            window,
            workspace,
            group,
            restore_float,
            reclaim_imports: _,
        } = self.pending_toplevels.remove(i);
        let Some(t) = window.toplevel().cloned() else {
            return;
        };
        let parent = self.parent_window(&window);
        if parent.is_none() && protocol_parent(&t).is_some() {
            set_parent(&t, None);
        }
        let ws = parent
            .as_ref()
            .and_then(|p| self.window_workspace(p))
            .unwrap_or(workspace);
        if let Some(parent) = &parent {
            self.floating.push(window.clone());
            self.center_dialogs.push(window.clone());
            clear_tile_state(&t, self.output_bounds().map(|r| r.size), true);
            self.window_order.push(window.clone());
            if let Some((_, _, loc)) = self.minimized.iter().find(|(v, _, _)| v == parent) {
                self.minimized.push((window.clone(), ws, *loc));
            } else if ws == self.active_workspace {
                self.space.map_element(window.clone(), (0, 0), false);
                self.retile();
            } else {
                self.workspaces[ws].push((window.clone(), (0, 0).into()));
            }
        } else if let Some(rect) = restore_float.or_else(|| {
            // A direct --quick launch has no shortcut environment. Wayland
            // has no xdg_toplevel equivalent of Qt::WindowStaysOnTopHint.
            with_states(surface, |states| {
                let data = states.data_map.get::<XdgToplevelSurfaceData>()?.lock().ok()?;
                (data.app_id.as_deref() == Some("org.smallthingz.wikidict.quick")).then_some(())
            })?;
            launch_float(mywm::launcher::QUICK_SIZE.as_bytes(), self.output_bounds()?)
        }) {
            self.floating.push(window.clone());
            self.window_order.push(window.clone());
            t.with_pending_state(|s| {
                s.size = Some(rect.size);
            });
            clear_tile_state(&t, self.output_bounds().map(|r| r.size), false);
            if ws == self.active_workspace {
                self.space.map_element(window.clone(), rect.loc, false);
                self.retile();
            } else {
                self.workspaces[ws].push((window.clone(), rect.loc));
            }
        } else if ws != self.active_workspace {
            self.window_order.push(window.clone());
            self.workspaces[ws].push((window.clone(), (0, 0).into()));
        } else if !group
            .as_ref()
            .is_some_and(|target| self.spawn_in_group(window.clone(), target))
        {
            self.insert_tiled_window(window.clone());
            self.space.map_element(window.clone(), (0, 0), false);
            self.retile();
        }
        self.initial_visibility(&window);
        if !t.is_initial_configure_sent() {
            t.send_configure();
        }
    }
    pub(crate) fn sync_transient_parent(&mut self, t: &ToplevelSurface) {
        // The protocol says an unmapped parent is equivalent to a null parent.
        let parent = protocol_parent(t)
            .and_then(|p| self.window_for_surface(&p))
            .filter(client_mapped);
        if parent.is_none() {
            if protocol_parent(t).is_some() {
                set_parent(t, None);
            }
            // Losing a parent removes the relationship/modal constraint, not
            // the user's current geometry. The now-independent float can tile.
            if let Some(w) = self.window_for_surface(t.wl_surface()) {
                self.center_dialogs.retain(|v| v != &w);
            }
            return;
        }
        // Pending toplevel gets its natural-size initial configure on commit.
        let Some(w) = self.window_for_surface(t.wl_surface()) else {
            return;
        };
        let parent = parent.unwrap();
        let natural = !self.floating.contains(&w)
            || t.with_pending_state(|s| {
                s.states.contains(State::Fullscreen) || s.states.contains(State::Maximized)
            });
        // Reparent only this protocol subtree, never the new parent's
        // tile group or unrelated siblings. Descendants must move with it.
        let mut branch: smallvec::SmallVec<[(usize, Window); 4]> = smallvec::smallvec![(0, w.clone())];
        for v in &self.window_order {
            if let Some(depth) = self.descendant_depth(v, &w) {
                branch.push((depth, v.clone()));
            }
        }
        branch.sort_by_key(|(depth, _)| *depth);
        let visible_before = branch.iter().any(|(_, member)| self.space.element_location(member).is_some());
        if let Some(drag) = self.drag.as_ref().filter(|d| {
            branch.iter().any(|(_, member)| {
                d.window == *member || d.members.iter().any(|(v, _)| v == member)
            })
        }) {
            // Finish against the original group so every live member exits
            // Resizing. The resize path ignores the drop position. A move
            // must be cancelled without running any drop or join policy.
            if drag.resize && drag.moved {
                let start = drag.start;
                self.finish_drag(start);
            } else {
                self.drag = None;
            }
        }
        self.detach(&w);
        if !self.floating.contains(&w) {
            self.floating.push(w.clone());
        }
        if natural {
            self.restore_rects.retain(|(v, _)| v != &w);
            if !self.center_dialogs.contains(&w) {
                self.center_dialogs.push(w.clone());
            }
        }
        clear_tile_state(t, self.output_bounds().map(|r| r.size), natural);
        let mut focused_popup = false;
        if let Some(ws) = self.window_workspace(&parent) {
            // A child belongs on the same workspace as its parent.
            let minimized = self.minimized.iter().any(|(v, _, _)| v == &parent);
            for (_, member) in &branch {
                if self.space.element_location(member).is_some()
                    && (minimized || ws != self.active_workspace) {
                    focused_popup |= self.dismiss_window_popup_grab(member);
                }
                if self.window_workspace(member) != Some(ws)
                    || (minimized && self.space.element_location(member).is_some())
                {
                    self.cancel_window_grabs(member);
                }
                // Preserve an already minimized member's explicit state;
                // a minimized new parent hides the whole branch.
                self.place_transient_workspace(member, ws, minimized);
            }
        }
        let visible_after = branch.iter().any(|(_, member)| self.space.element_location(member).is_some());
        self.retile_with_hover_focus(visible_before && visible_after);
        if t.is_initial_configure_sent() {
            t.send_pending_configure();
        }
        if self.space.element_location(&w).is_some() {
            self.raise_transient_family(&w);
            // A relocated descendant may be the modal, even when the
            // toplevel whose parent changed is not.
            let target = self.modal_focus(&w);
            if target.toplevel().is_some_and(modal) {
                self.focus_modal_if_related(&target);
            }
        } else if !self.locked {
            // A late parent can also move the focused branch *out* of
            // this workspace or beneath a minimized parent. Never leave
            // the keyboard on a window no longer in the active space.
            let keyboard = self.seat.get_keyboard().unwrap();
            if focused_popup || keyboard.current_focus().as_ref().is_some_and(|focus| {
                branch.iter().any(|(_, member)| {
                    member.toplevel().is_some_and(|t| same_object(t.wl_surface(),focus))
                        && self.space.element_location(member).is_none()
                })
            }) {
                let next = self.space.elements().rev().find(|v| client_mapped(v)).cloned();
                let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                if let Some(next) = next {
                    self.focus_client(&next, serial, true);
                } else {
                    keyboard.set_focus(self, None, serial);
                }
            }
        }
    }
    fn place_transient_workspace(&mut self, w: &Window, ws: usize, minimized: bool) {
        if let Some(entry) = self.minimized.iter_mut().find(|(v, _, _)| v == w) {
            entry.1 = ws;
            return;
        }
        if self.window_workspace(w) == Some(ws) && !minimized {
            return;
        }
        let mut loc = self.space.element_location(w);
        self.space.unmap_elem(w);
        for list in &mut self.workspaces {
            if let Some(i) = list.iter().position(|(v, _)| v == w) {
                loc = Some(list.remove(i).1);
            }
        }
        let loc = loc.unwrap_or_default();
        if minimized {
            self.minimized.push((w.clone(), ws, loc));
        } else if ws == self.active_workspace {
            self.space.map_element(w.clone(), loc, false);
        } else {
            self.workspaces[ws].push((w.clone(), loc));
        }
    }
    /// A client null-buffer unmap is distinct from compositor hiding it on
    /// another workspace. Preserve only independent float geometry on remap.
    pub(crate) fn cancel_window_grabs(&mut self, w: &Window) {
        if let Some(t) = w.toplevel() {
            crate::grabs::resize_grab::cancel(t.wl_surface());
        }
        if let Some(pointer) = self.pointer_seat().get_pointer() {
            let owns = pointer
                .with_grab(|_, g| {
                    g.downcast_ref::<crate::grabs::MoveSurfaceGrab>()
                        .is_some_and(|m| &m.window == w)
                        || g.downcast_ref::<crate::grabs::ResizeSurfaceGrab>()
                            .is_some_and(|r| r.owns_window(w))
                })
                .unwrap_or(false);
            if owns {
                pointer.unset_grab(
                    self,
                    smithay::utils::SERIAL_COUNTER.next_serial(),
                    self.start_time.elapsed().as_millis() as u32,
                );
            }
        }
    }
    pub(crate) fn client_unmapped(
        &mut self,
        w: &Window,
        previous: Rectangle<i32, Logical>,
        root_mapped: bool,
    ) -> bool {
        // The root commit already observed exact buffer ownership for QoS.
        // Reuse that snapshot instead of acquiring renderer state twice.
        if root_mapped {
            return false;
        }
        crate::window_control::retire_mapping(w);
        // A null root attachment is a terminal source transition, even if
        // an ordinary render cannot progress (e.g. a pending KMS receipt).
        self.retired_buffers |= self.share.retire_window_source(w);
        if previous.size.is_empty() {
            return false;
        }
        let Some(t) = w.toplevel().cloned() else {
            return false;
        };
        let was_visible = self.space.element_location(w).is_some();
        let ws = self.window_workspace(w).unwrap_or(self.active_workspace);
        let parent = self.parent_window(w);
        let restore_float = if parent.is_none() && self.floating.contains(w) {
            let loc = self
                .space
                .element_location(w)
                .or_else(|| {
                    self.workspaces
                        .iter()
                        .flatten()
                        .find_map(|(v, p)| (v == w).then_some(*p))
                })
                .or_else(|| {
                    self.minimized
                        .iter()
                        .find_map(|(v, _, p)| (v == w).then_some(*p))
                })
                .unwrap_or_default();
            Some(Rectangle::new(loc, previous.size))
        } else {
            None
        };
        let focused_popup = self.dismiss_window_popup_grab(w);
        self.cancel_window_grabs(w);
        self.detach(w);
        self.space.unmap_elem(w);
        crate::hidden_imports::retire_window_membership(
            &mut self.window_order, &mut self.hidden_import_dirty, w,
        );
        self.reparent_children(&t);
        set_parent(&t, None);
        self.visibility.forget(w);
        t.reset_initial_configure_sent();
        self.floating.retain(|v| v != w);
        self.center_dialogs.retain(|v| v != w);
        self.restore_rects.retain(|(v, _)| v != w);
        self.minimized.retain(|(v, _, _)| v != w);
        for list in &mut self.workspaces {
            list.retain(|(v, _)| v != w);
        }
        // A null root attachment does not destroy the client's wl_buffers.
        // Keep their weak identities until HiddenImports can retire unused
        // imports after the submitted display/capture protection is gone.
        self.retired_surfaces = true;
        if self
            .drag
            .as_ref()
            .is_some_and(|d| d.window == *w || d.members.iter().any(|(v, _)| v == w))
        {
            self.drag = None;
        }
        self.pending_toplevels.push(PendingToplevel {
            window: w.clone(),
            workspace: ws,
            group: None,
            restore_float,
            reclaim_imports: true,
        });
        self.retile_with_hover_focus(was_visible);
        if !self.locked {
            let keyboard = self.seat.get_keyboard().unwrap();
            if focused_popup || same_optional(keyboard.current_focus().as_ref(),Some(t.wl_surface())) {
                let next = self.replacement_focus(parent);
                let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                if let Some(next) = next {
                    self.focus_client(&next, serial, true);
                } else {
                    keyboard.set_focus(self, None, serial);
                }
            }
        }
        if was_visible { self.refresh_hover_focus(); }
        true
    }
    pub(crate) fn center_transient_commit(&mut self, w: &Window) {
        if !self.center_dialogs.contains(w) {
            return;
        }
        let Some(t) = w.toplevel() else {
            return;
        };
        let size = w.geometry().size;
        if size.is_empty() {
            return;
        }
        let current = t.current_state();
        // Wait for the client to acknowledge the natural-size configure,
        // not its previous tiled commit during a late parent transition.
        if current.states.contains(State::TiledLeft)
            || current.states.contains(State::TiledRight)
            || current.states.contains(State::TiledTop)
            || current.states.contains(State::TiledBottom)
            || current.states.contains(State::Fullscreen)
            || current.states.contains(State::Maximized)
        {
            return;
        }
        let Some(output) = self.output_bounds() else {
            return;
        };
        let anchor = self
            .parent_window(w)
            .and_then(|p| self.window_rect(&p))
            .unwrap_or(output);
        let location = preferred_geometry(output, anchor, size);
        if self.space.element_location(w).is_some() {
            self.space.map_element(w.clone(), location, false);
            // Space::map_element raises the remapped ancestor. Restore
            // descendant stacking even when focus did not change.
            self.raise_transient_family(w);
        }
        for (v, loc) in self.workspaces.iter_mut().flatten() {
            if v == w {
                *loc = location;
            }
        }
        for (v, _, loc) in &mut self.minimized {
            if v == w {
                *loc = location;
            }
        }
        self.center_dialogs.retain(|v| v != w);
    }
    /// xdg-shell requires children of an unmapped parent to move to its
    /// own parent, or become independent. Never restore the old link on remap.
    pub(crate) fn reparent_children(&mut self, t: &ToplevelSurface) {
        let parent = protocol_parent(t)
            .and_then(|s| self.window_for_surface(&s))
            .filter(client_mapped)
            .and_then(|w| w.toplevel().map(|v| v.wl_surface().clone()));
        let children: smallvec::SmallVec<[ToplevelSurface; 4]> = self
            .window_order
            .iter()
            .chain(self.pending_toplevels.iter().map(|p| &p.window))
            .filter_map(|w| {
                w.toplevel()
                    .filter(|v| v.alive() && same_optional(protocol_parent(v).as_ref(),Some(t.wl_surface())))
                    .cloned()
            })
            .collect();
        for child in children {
            set_parent(&child, parent.clone());
            self.sync_transient_parent(&child);
        }
    }
    fn descendant_depth(&self, w: &Window, parent: &Window) -> Option<usize> {
        let mut next = self.parent_window(w);
        // Smithay rejects cycles; keep the traversal bounded by live windows
        // even if a client disconnects during a parent transition.
        for depth in 1..=self.window_order.len() {
            let v = next?;
            if &v == parent {
                return Some(depth);
            }
            next = self.parent_window(&v);
        }
        None
    }
    fn descendant_of(&self, w: &Window, parent: &Window) -> bool {
        self.descendant_depth(w, parent).is_some()
    }
    fn family_root(&self, w: &Window) -> Window {
        let mut root = w.clone();
        for _ in 0..self.window_order.len() {
            let Some(p) = self.parent_window(&root) else {
                break;
            };
            root = p;
        }
        root
    }
    pub(crate) fn workspace_members(&self, w: &Window) -> Vec<Window> {
        let root = self.family_root(w);
        let mut members = self.group_members(&root);
        let bases = members.clone();
        for v in &self.window_order {
            if !members.contains(v) && bases.iter().any(|p| self.descendant_of(v, p)) {
                members.push(v.clone());
            }
        }
        members
    }
    pub(crate) fn raise_transient_family(&mut self, w: &Window) {
        let root = self.family_root(w);
        let mut family: smallvec::SmallVec<[(usize, bool, Window); 8]> = smallvec::SmallVec::new();
        for v in self.space.elements() {
            if v == &root {
                family.push((0, v == w, v.clone()));
            } else if self.descendant_of(v, &root) {
                let mut depth = 1;
                let mut p = self.parent_window(v);
                for _ in 0..self.window_order.len() {
                    let Some(parent) = p else {
                        break;
                    };
                    if parent == root {
                        break;
                    }
                    depth += 1;
                    p = self.parent_window(&parent);
                }
                family.push((depth, v == w, v.clone()));
            }
        }
        if family.len() < 2 {
            return;
        }
        family.sort_by_key(|(depth, selected, _)| (*depth, *selected));
        for (_, _, v) in family {
            self.space.raise_element(&v, false);
        }
    }
    pub(crate) fn modal_focus(&self, w: &Window) -> Window {
        self.space
            .elements()
            .rev()
            .find(|v| {
                *v != w
                    && client_mapped(v)
                    && v.toplevel().is_some_and(modal)
                    && self.descendant_of(v, w)
            })
            .cloned()
            .unwrap_or_else(|| w.clone())
    }
    fn focus_modal_if_related(&mut self, w: &Window) {
        if self.locked || self.space.element_location(w).is_none() {
            return;
        }
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        if self.grab_owns_focus() {
            return;
        }
        let focus = keyboard
            .current_focus()
            .and_then(|s| self.window_for_surface(&s));
        if focus
            .as_ref()
            .is_some_and(|f| f == w || self.descendant_of(w, f))
        {
            self.focus_client(w, smithay::utils::SERIAL_COUNTER.next_serial(), true);
        }
    }
    pub(crate) fn transient_modal_changed(&mut self, t: &ToplevelSurface, is_modal: bool) {
        // The dialog protocol explicitly has no effect on parentless
        // toplevels. Modality is focus policy, not an independent float hint.
        if is_modal {
            if let Some(w) = self
                .window_for_surface(t.wl_surface())
                .filter(|w| self.is_transient(w))
            {
                self.focus_modal_if_related(&w);
            }
        }
    }
    pub(crate) fn focus_client(&mut self, w: &Window, serial: Serial, raise: bool) -> bool {
        let w = self.modal_focus(w);
        if self.locked || self.space.element_location(&w).is_none() || !client_mapped(&w) {
            return false;
        }
        let Some(t) = w.toplevel().filter(|t| t.alive()) else {
            return false;
        };
        let focus = t.wl_surface().clone();
        if !self.select_isolated_keyboard_focus(Some(&focus),serial){return false;}
        let Some(keyboard) = self.seat.get_keyboard() else { return false; };
        let Some(target)=crate::resource_identity::ScopedResource::new(focus.clone()) else {return false;};
        let popup_root=self.current_popup_keyboard_root().and_then(crate::resource_identity::ScopedResource::new);
        let admission = focus_admission(self.grab_owns_focus(),popup_root.as_ref(),&target);
        let mut serial = serial;
        match admission {
            FocusAdmission::Refuse => return false,
            FocusAdmission::RetirePopup => {
                // Only the exact, currently owned popup stack is eligible.
                // Smithay otherwise ignores a new focus while the old
                // grab is active, leaving visual activation and input split.
                self.dismiss_tracked_popup_grab(None);
                if self.grab_owns_focus() { return false; }
                // Popup teardown itself emits newer seat serials.
                serial = smithay::utils::SERIAL_COUNTER.next_serial();
            }
            FocusAdmission::PreservePopup | FocusAdmission::Ordinary => {}
        }
        if self.locked || self.space.element_location(&w).is_none() || !client_mapped(&w) {
            return false;
        }
        if admission == FocusAdmission::PreservePopup {
            if !same_optional(self.current_popup_keyboard_root().as_ref(),Some(&focus)) { return false; }
        } else {
            keyboard.set_focus(self, Some(focus.clone()), serial);
            if !same_optional(keyboard.current_focus().as_ref(), Some(&focus)) { return false; }
        }
        self.popup_handoff_focus(&focus);
        if raise {
            self.space.raise_element(&w, true);
        } else {
            for v in self.space.elements() {
                v.set_activated(v == &w);
            }
        }
        if admission != FocusAdmission::PreservePopup {
            self.raise_transient_family(&w);
        }
        // Popup retirement explicitly cleared pointer focus. With no
        // unrelated pointer grab, re-enter the real surface under the
        // stationary pointer without changing remembered keyboard focus.
        if admission == FocusAdmission::RetirePopup
            && self.pointer_seat().get_pointer().is_some_and(|p| !p.is_grabbed()) {
            self.refresh_workspace_pointer();
        } else {
            self.refresh_pointer_protocol();
        }
        for v in self.space.elements() {
            if let Some(t) = v.toplevel() {
                if t.is_initial_configure_sent() {
                    t.send_pending_configure();
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_focus_keeps_same_popup_and_refuses_unowned_grabs() {
        use FocusAdmission::*;
        // Shared production decision after cycle/directional/IPC/
        // activation has resolved the *final* modal root.
        let old_root=1; let next_root=2; let modal_descendant=3;
        assert_eq!(focus_admission(true, Some(&old_root), &old_root), PreservePopup);
        assert_eq!(focus_admission(true, Some(&old_root), &next_root), RetirePopup);
        assert_eq!(focus_admission(true, Some(&old_root), &modal_descendant), RetirePopup);
        // Unknown, destroyed, replaced or stale tracking produces no
        // verified root. No different visual active target is admitted.
        assert_eq!(focus_admission(true, None, &next_root), Refuse);
        assert_eq!(focus_admission(false, None, &next_root), Ordinary);
        assert_eq!(focus_admission(false, Some(&old_root), &next_root), Ordinary);
    }
    #[test]
    fn natural_dialog_center_is_parent_relative_and_output_safe() {
        let output = Rectangle::new((100, 200).into(), (800, 600).into());
        let parent = Rectangle::new((200, 300).into(), (400, 250).into());
        assert_eq!(
            preferred_geometry(output, parent, (200, 100).into()),
            (300, 375).into()
        );
        assert_eq!(
            preferred_geometry(output, parent, (1000, 900).into()),
            output.loc
        );
        // Larger than the parent but still within the output: center,
        // rather than aligning the dialog's leading edge to its parent.
        let small = Rectangle::new((400, 450).into(), (200, 100).into());
        assert_eq!(
            preferred_geometry(output, small, (400, 300).into()),
            (300, 350).into()
        );
        let edge = Rectangle::new((800, 700).into(), (100, 100).into());
        assert_eq!(
            preferred_geometry(output, edge, (300, 300).into()),
            (600, 500).into()
        );
    }
}
