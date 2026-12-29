use crate::resource_identity::{same_object,same_optional,same_toplevel};
use smithay::{
    delegate_xdg_shell,
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, PopupKind, PopupManager, Window,
    },
    input::{
        pointer::{Focus, GrabStartData as PointerGrabStartData},
        Seat,
    },
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            protocol::{wl_seat, wl_surface::WlSurface},
            Resource,
        },
    },
    utils::{IsAlive, Rectangle, Serial},
    wayland::shell::xdg::{
        PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    },
};

use crate::{
    grabs::{MoveSurfaceGrab, ResizeSurfaceGrab},
    MyWm,
};

// An independent toplevel from an already-running client should not
// surprise the user by appearing in the other bank when the client is
// hidden. Known windows constrain bank only, not the normal within-bank
// placement policy. A client with windows in both banks is ambiguous and
// deliberately gets the original launch/current workspace policy.
fn placement_for_client(
    active: usize,
    selection: &mywm::policy::WorkspaceSelection,
    launch: Option<usize>,
    known: impl Iterator<Item = usize>,
) -> usize {
    use mywm::policy::WorkspaceBank;
    let launch = launch.filter(|&ws| WorkspaceBank::of(ws).is_some());
    let mut bank = None;
    for owner in known.filter_map(WorkspaceBank::of) {
        if bank.is_some_and(|previous| previous != owner) {
            return launch.unwrap_or(active);
        }
        bank = Some(owner);
    }
    let Some(bank) = bank else { return launch.unwrap_or(active); };
    launch.filter(|&ws| WorkspaceBank::of(ws) == Some(bank))
        .unwrap_or_else(|| {
            if WorkspaceBank::of(active) == Some(bank) { active }
            else { selection.selected(bank) }
        })
}

impl XdgShellHandler for MyWm {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.protocols_mut().xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        #[cfg(debug_assertions)]
        { self.stats.opened += 1; }
        // Surface role creation precedes set_parent and the first commit.
        // Capture placement intent but do not assign tile/group geometry yet.
        let mut restore_float = None;
        let launch = surface
            .wl_surface()
            .client()
            .and_then(|c| {
                let owner=crate::session_domain::client_id(&c)?;
                let handle=self.domain_displays.handle(owner.domain)?;
                c.get_credentials(handle).ok()
            })
            .and_then(|c| std::fs::read(format!("/proc/{}/environ", c.pid)).ok())
            .and_then(|env| {
                restore_float = env.split(|b| *b == 0).find_map(|e| {
                    let size = e.strip_prefix(b"MYWM_LAUNCH_FLOAT=")?;
                    let output = self.space.outputs().next()?;
                    crate::transient::launch_float(size, self.space.output_geometry(output)?)
                });
                env.split(|b| *b == 0).find_map(|e| {
                    std::str::from_utf8(e.strip_prefix(b"MYWM_LAUNCH_WORKSPACE=")?)
                        .ok()?
                        .parse::<usize>()
                        .ok()
                })
            })
            .filter(|ws| *ws < self.workspaces.len());
        let new_surface = surface.wl_surface();
        // Borrow the existing workspace lists once (including minimized and
        // concurrently-created pending surfaces). No copied window lists,
        // processes, application IDs, or separate per-client caches.
        let known = self.space.elements().map(|w| (w, self.active_workspace))
            .chain(self.workspaces.iter().enumerate().flat_map(|(ws, list)|
                list.iter().map(move |(w, _)| (w, ws))))
            .chain(self.minimized.iter().map(|(w, ws, _)| (w, *ws)))
            .chain(self.pending_toplevels.iter().map(|p| (&p.window, p.workspace)))
            .filter_map(|(window, ws)| window.toplevel()
                .filter(|t| t.alive() && crate::session_domain::same_client(t.wl_surface(),new_surface))
                .map(|_| ws));
        let workspace = placement_for_client(self.active_workspace, &self.workspace_selection, launch, known);
        let group = (workspace == self.active_workspace).then(|| self.hovered_group()).flatten();
        let Some(domain)=crate::session_domain::object_id(new_surface).map(|owner|owner.domain) else{return;};
        let window = Window::new_wayland_window(surface);
        window.user_data().insert_if_missing_threadsafe(||domain);
        self.ipc_ids.push((window.clone(), self.ipc_next_id));
        self.ipc_next_id += 1;
        self.pending_toplevels
            .push(crate::transient::PendingToplevel {
                window,
                workspace,
                group,
                restore_float,
                reclaim_imports: false,
            });
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        self.sync_transient_parent(&surface);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        smithay::wayland::xdg_foreign::revoke_surface(self,surface.wl_surface());
        // An XDG role can be destroyed while its wl_surface and wl_buffer
        // stay alive. Role destruction is an actual protocol unmap, not
        // mere workspace hiding. Retire the old root's attachment now.
        self.retire_xdg_role_buffer(surface.wl_surface());
        let focused_popup = self.dismiss_tracked_popup_grab(Some(surface.wl_surface())).is_some();
        let closed = self
            .window_order
            .iter()
            .find(|w| w.toplevel().is_some_and(|t|same_toplevel(t,&surface)))
            .cloned();
        let Some(w) = closed else {
            if let Some(i) = self
                .pending_toplevels
                .iter()
                .position(|p| p.window.toplevel().is_some_and(|t|same_toplevel(t,&surface)))
            {
                let pending = self.pending_toplevels.remove(i);
                self.retired_buffers |= self.share.retire_window_source(&pending.window);
                self.ipc_ids.retain(|(v, _)| v != &pending.window);
                #[cfg(debug_assertions)]
                { self.stats.closed += 1; }
            }
            return;
        };
        self.retired_buffers |= self.share.retire_window_source(&w);
        let was_visible = self.space.element_location(&w).is_some();
        let parent = self.parent_window(&w);
        self.cancel_window_grabs(&w);
        self.reparent_children(&surface);
        #[cfg(debug_assertions)]
        { self.stats.closed += 1; }
        self.ipc_ids.retain(|(v, _)| v != &w);
        if self.drag.as_ref().is_some_and(|d| d.window == w) {
            self.drag = None;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let focused = focused_popup || same_optional(keyboard.current_focus().as_ref(),Some(surface.wl_surface()));
        self.minimized.retain(|(v, _, _)| v != &w);
        self.restore_rects.retain(|(v, _)| v != &w);
        self.detach(&w);
        crate::hidden_imports::retire_window_membership(
            &mut self.window_order, &mut self.hidden_import_dirty, &w,
        );
        self.floating.retain(|v| v != &w);
        self.center_dialogs.retain(|v| v != &w);
        for workspace in &mut self.workspaces {
            workspace.retain(|(v, _)| v != &w);
        }
        self.space.unmap_elem(&w);
        self.retile_with_hover_focus(was_visible);
        if focused && !self.locked {
            let next = self.replacement_focus(parent);
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            if let Some(next) = next {
                self.focus_client(&next, serial, true);
            } else {
                keyboard.set_focus(self, None, serial);
            }
        }
        if was_visible { self.refresh_hover_focus(); }
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        if self.protocol_transient(&surface) {
            // xdg_toplevel requires a configure response even when policy
            // denies the requested mode and the pending state is unchanged.
            // Before the first legal empty commit, prepare_toplevel sends
            // the natural-size initial configure instead.
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
            return;
        }
        surface.with_pending_state(|s| s.fullscreen_output = output);
        if self
            .pending_toplevels
            .iter()
            .any(|p| p.window.toplevel().is_some_and(|t|same_toplevel(t,&surface)))
        {
            surface.with_pending_state(|s| {
                s.states.set(State::Fullscreen);
                clear_tiles(&mut s.states);
            });
            return;
        }
        self.set_window_mode(&surface, xdg_toplevel::State::Fullscreen, true);
    }
    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if self
            .pending_toplevels
            .iter()
            .any(|p| p.window.toplevel().is_some_and(|t|same_toplevel(t,&surface)))
        {
            surface.with_pending_state(|s| {
                s.states.unset(State::Fullscreen);
                s.fullscreen_output = None;
            });
            return;
        }
        self.set_window_mode(&surface, xdg_toplevel::State::Fullscreen, false);
    }
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if self.protocol_transient(&surface) {
            // xdg_toplevel requires a configure response even when policy
            // denies the requested mode and the pending state is unchanged.
            // Before the first legal empty commit, prepare_toplevel sends
            // the natural-size initial configure instead.
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
            return;
        }
        // A saved "maximized" preference is not a request to cover existing tiles at launch.
        let mapped = self
            .space
            .elements()
            .any(|w| w.toplevel().is_some_and(|t|same_toplevel(t,&surface)) && !w.geometry().size.is_empty());
        if !mapped {
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
            return;
        }
        self.set_window_mode(&surface, xdg_toplevel::State::Maximized, true);
    }
    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.set_window_mode(&surface, xdg_toplevel::State::Maximized, false);
    }
    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if self.locked {
            return;
        }
        let Some(w) = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t|same_toplevel(t,&surface)))
            .cloned()
        else {
            return;
        };
        if self.space.element_location(&w).is_none() {
            return;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let members = self.workspace_members(&w);
        // Both grab origin and ordinary current focus matter. A plain
        // stationary pointer needs a leave even without a grab. Smithay
        // keeps a DnD target separately from ordinary pointer focus.
        let pointer = self.pointer_seat().get_pointer();
        let owns_surface = |surface: &WlSurface| {
            members.iter().any(|member| {
                if self.space.element_location(member).is_none() { return false; }
                let mut owned = member.toplevel().is_some_and(|top| same_object(top.wl_surface(),surface));
                member.with_surfaces(|s, _| owned |= same_object(s,surface));
                owned
            })
        };
        let pointer_departing = pointer.as_ref().and_then(|p| p.current_focus())
            .as_ref().is_some_and(|surface| owns_surface(surface));
        let departing_grab = pointer.as_ref().filter(|p| p.is_grabbed()
            && !crate::drag::cancel_drain_active(p)).and_then(|p| {
            let start = p.grab_start_data()?;
            let explicit_owner = p.with_grab(|_, grab| members.iter().any(|member|
                grab.downcast_ref::<MoveSurfaceGrab>().is_some_and(|g| &g.window == member)
                || grab.downcast_ref::<ResizeSurfaceGrab>().is_some_and(|g| g.owns_window(member))
            )).unwrap_or(false);
            (pointer_departing || explicit_owner || start.focus.as_ref()
                .is_some_and(|(surface, _)| owns_surface(surface))).then_some(start)
        });
        if pointer_departing || departing_grab.is_some() {
            self.cancel_client_gesture();
        }
        // A popup keyboard grab ignores other focus requests until ended.
        // Retire only grabs whose owning window is about to become hidden.
        let focused_popup = members.iter().any(|member| self.dismiss_window_popup_grab(member));
        let focused = focused_popup || keyboard.current_focus().is_some_and(|f| {
            members
                .iter()
                .any(|m| m.toplevel().is_some_and(|t| same_object(t.wl_surface(),&f)))
        });
        let refresh_pointer = pointer_departing || departing_grab.is_some();
        if let (Some(pointer), Some(start)) = (pointer.as_ref(), departing_grab) {
            // A resize unset must not leave an invisible client waiting for
            // a final geometry commit. Preserve its ordinary unset configure.
            for member in &members {
                if let Some(top) = member.toplevel() {
                    crate::grabs::resize_grab::cancel(top.wl_surface());
                }
            }
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            let time = self.start_time.elapsed().as_millis() as u32;
            crate::drag::cancel_hidden_pointer_grab(self, pointer, start, serial, time);
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|d| members.contains(&d.window)
                || d.members.iter().any(|(member, _)| members.contains(member)))
        {
            self.drag = None;
        }
        for member in members {
            let Some(member_loc) = self.space.element_location(&member) else {
                continue;
            };
            self.cancel_window_grabs(&member);
            member.set_activated(false);
            self.space.unmap_elem(&member);
            if let Some(t) = member.toplevel() {
                t.send_pending_configure();
            }
            self.minimized
                .push((member, self.active_workspace, member_loc));
        }
        self.retile();
        if focused {
            let next = self.replacement_focus(None);
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            if let Some(next) = next {
                self.focus_client(&next, serial, true);
            } else {
                keyboard.set_focus(self, None, serial);
            }
        }
        // A surviving DnD source can hold an accepted offer for a target
        // that was just hidden, even though ordinary current_focus is None.
        // Re-hit-test after unmapping/retiling; do not cancel the unrelated
        // source. Smithay sends leave/enter only for changed DnD targets.
        if refresh_pointer || pointer.as_ref().is_some_and(crate::drag::pointer_grab_active) {
            self.refresh_workspace_pointer();
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.idle_inhibition_hierarchy_changed();
        self.unconstrain_popup(&surface);
        let _ = self.protocols_mut().popups.track_popup(PopupKind::Xdg(surface));
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.retire_xdg_role_buffer(surface.wl_surface());
        self.idle_inhibition_hierarchy_changed();
        // xdg_popup destruction is independent of wl_surface destruction.
        // Smithay has marked the role dead before delivering this callback.
        self.popup_resources_changed(Some(surface.wl_surface()));
        self.retired_buffers = true;
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        if self.locked || surface.with_pending_state(|s| expanded(&s.states)) {
            return;
        }
        let Some(seat) = Seat::<MyWm>::from_resource(&seat) else {
            return;
        };

        let wl_surface = surface.wl_surface();

        if let Some(start_data) = check_grab(&seat, wl_surface, serial) {
            let pointer = seat.get_pointer().unwrap();

            let Some(window) = self
                .space
                .elements()
                .find(|w| same_object(w.toplevel().unwrap().wl_surface(),wl_surface))
                .cloned()
            else {
                return;
            };
            let Some(initial_window_location) = self.space.element_location(&window) else {
                return;
            };
            if !self.floating.contains(&window) {
                // Use the compositor's normal tiled drag path for client title bars too.
                self.drag = Some(crate::layout::Drag {
                    client_drag: true,
                    members: self.drag_members(&window),
                    window: window.clone(),
                    button: start_data.button,
                    resize: false,
                    start: start_data.location,
                    rect: self.space.element_geometry(&window).unwrap(),
                    moved: false,
                    workspace_transferred: false,
                    initial_splits: self.splits[self.active_workspace].clone(),
                });
                return;
            }

            let grab = MoveSurfaceGrab {
                start_data,
                window,
                initial_window_location,
            };

            pointer.set_grab(self, grab, serial, Focus::Clear);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        if self.locked || surface.with_pending_state(|s| expanded(&s.states)) {
            return;
        }
        let Some(seat) = Seat::<MyWm>::from_resource(&seat) else {
            return;
        };

        let wl_surface = surface.wl_surface();

        if let Some(start_data) = check_grab(&seat, wl_surface, serial) {
            let pointer = seat.get_pointer().unwrap();

            let Some(window) = self
                .space
                .elements()
                .find(|w| same_object(w.toplevel().unwrap().wl_surface(),wl_surface))
                .cloned()
            else {
                return;
            };
            let Some(initial_window_location) = self.space.element_location(&window) else {
                return;
            };
            if !self.floating.contains(&window) {
                return;
            }
            let initial_window_size = window.geometry().size;
            if self.resize_floating_group(&window,initial_window_size,true).is_none(){return;}

            let grab = ResizeSurfaceGrab::start(
                start_data,
                window,
                edges.into(),
                Rectangle::new(initial_window_location, initial_window_size),
            );

            pointer.set_grab(self, grab, serial, Focus::Clear);
        }
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        use smithay::desktop::{PopupKeyboardGrab, PopupPointerGrab, PopupUngrabStrategy};
        let popup = PopupKind::Xdg(surface.clone());
        let Ok(root) = find_popup_root_surface(&popup) else {
            // No known root can own this role. Preserve the locked denial
            // event; a rooted role is instead dismissed from its tree below.
            if self.locked {
                surface.send_popup_done();
            }
            return;
        };
        // The initial click grab is keyed by its first held button. A real
        // second right press can have a newer serial; accept only the exact
        // ordinary click owner of that delivered press, on this actual seat
        // and within this popup's mapped root. Consume the receipt once.
        let secondary_right = self.implicit_popup_press.as_ref().is_some_and(|press| {
            press.has_right(serial)
                && Seat::<MyWm>::from_resource(&seat).filter(|s| s == &self.seat)
                    .and_then(|s| s.get_pointer())
                    .and_then(|p| crate::input::implicit_popup_owner(&p, press))
                    .is_some_and(|mut owner| {
                        while let Some(parent) = smithay::wayland::compositor::get_parent(&owner) {
                            owner = parent;
                        }
                        same_object(&owner,&root) || same_optional(self.find_popup(&owner)
                            .and_then(|popup| find_popup_root_surface(&popup).ok()).as_ref(),Some(&root))
                    })
        });
        if secondary_right { self.implicit_popup_press = None; }
        // A protocol-mapped surface can still be hidden on another
        // compositor workspace. Another focused toplevel of that same
        // client must not grant keyboard ownership to the hidden root.
        let Some((seat, k, p)) = crate::focus_policy::admit_popup(
            self.locked,
            self.popup_root_is_mapped(&root),
            || {
                let seat = Seat::<MyWm>::from_resource(&seat)?;
                let k = seat.get_keyboard()?;
                let p = seat.get_pointer()?;
                let focused = k.current_focus().is_some_and(|f| crate::session_domain::same_client(&f,&root));
                (focused || secondary_right || check_grab(&seat, &root, serial).is_some()).then_some((seat, k, p))
            },
            || {
                // Smithay sends popup_done while removing the registered subtree.
                if PopupManager::dismiss_popup(&root, &popup).is_err() {
                    surface.send_popup_done();
                }
                self.cleanup_domain_popups();
                self.retired_buffers = true;
            },
        ) else {
            return;
        };
        let Ok(mut grab) = self.protocols_mut().popups.grab_popup(root, popup, &seat, serial) else {
            return;
        };
        let previous = grab.previous_serial().unwrap_or(serial);
        // An active trusted input method follows the editor and has its own
        // keyboard serial. It cannot veto an authenticated popup pointer press.
        // Exclusive grabs still require exact current/previous serial ownership.
        if (self.grab_owns_focus() && !k.has_grab(serial) && !k.has_grab(previous))
            || (p.is_grabbed() && !p.has_grab(serial) && !p.has_grab(previous) && !secondary_right)
        {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        // Replacing an older popup pointer grab can unset its keyboard grab.
        // Install the new keyboard grab afterwards so a nested popup cannot
        // lose its focus to that cleanup (current/previous serial can coincide).
        replace_popup_grabs(self,
            |state| p.set_grab(state, PopupPointerGrab::new(&grab), serial, Focus::Keep),
            |state| {
                k.set_focus(state, grab.current_grab(), serial);
                k.set_grab(state, PopupKeyboardGrab::new(&grab), serial);
            });
        self.active_popup_grab = Some(grab);
        self.implicit_popup_press = None;
    }
}

impl MyWm {
    /// Retire only the destroyed role root. A submitted render element
    /// retains its own Buffer/Texture Arc, just as on a null-buffer commit.
    /// The renderer's existing cleanup path drains last-owner GL releases.
    fn retire_xdg_role_buffer(&mut self, surface: &WlSurface) {
        let retired = smithay::backend::renderer::utils::retire_role_surface_buffer(surface);
        let copied_shm = crate::shm::release(surface);
        self.retired_buffers |= retired || copied_shm;
    }
}

// The pointer setter can synchronously run the previous grab's unset hook,
// which can clear keyboard ownership and focus. Complete it before publishing
// the newly focused keyboard grab.
fn replace_popup_grabs<T>(state: &mut T,
    pointer: impl FnOnce(&mut T), keyboard: impl FnOnce(&mut T)) {
    pointer(state);
    keyboard(state);
}

#[test]
fn nested_popup_install_survives_previous_pointer_unset() {
    #[derive(Default)]
    struct Fake { pointer: Option<u32>, keyboard: Option<u32>, focus: u32 }
    for old in [None, Some(1)] {
        let mut state = Fake { pointer: old, keyboard: old, focus: old.unwrap_or(0) };
        replace_popup_grabs(&mut state,
            |s| {
                if s.pointer.is_some() {
                    // Model synchronous cleanup for an old popup with the
                    // same input serial/root/stack, before new focus.
                    s.keyboard = None; s.focus = 0;
                }
                s.pointer = Some(2);
            },
            |s| { s.keyboard = Some(2); s.focus = 2; });
        assert_eq!((state.pointer, state.keyboard, state.focus), (Some(2),Some(2),2));
    }
}

impl MyWm {
    // Only release the grabs installed by our last successful xdg_popup
    // request. Another grab may have replaced either one, even at a reused
    // input serial. Check its concrete type as well as the recorded serial.
    fn popup_grab_owners(&self, grab: &smithay::desktop::PopupGrab<MyWm>) -> (bool, bool) {
        let keyboard = self.seat.get_keyboard().is_some_and(|k|grab.owns_keyboard_grab(&k));
        let pointer = self.pointer_seat().get_pointer().is_some_and(|p|grab.owns_pointer_grab(&p));
        (keyboard, pointer)
    }

    fn popup_root_is_mapped(&self, root: &WlSurface) -> bool {
        self.space.elements().any(|w| w.toplevel().is_some_and(|t| t.alive() && same_object(t.wl_surface(),root)))
    }

    /// Restore the pointer to the newly visible surface, without replacing
    /// the workspace's remembered keyboard focus with an unrelated window
    /// merely because the stationary pointer happens to be over it.
    pub(crate) fn refresh_workspace_pointer(&mut self) {
        self.refresh_popup_pointer(true, smithay::utils::SERIAL_COUNTER.next_serial());
    }

    fn refresh_popup_pointer(&mut self, allow_client: bool, serial: Serial) {
        let Some(pointer) = self.pointer_seat().get_pointer() else {return;};
        if allow_client && self.popup_handoff.waiting() {return;}
        let pos = pointer.current_location();
        let focus = if allow_client && crate::drag::pointer_grab_active(&pointer) {
            // A geometry/workspace refresh must not issue a spurious leave
            // on an otherwise unchanged, accepted DnD target.
            crate::drag::pointer_target(self,pos)
        } else if allow_client && !self.locked && !self.selecting
            && !crate::render::drawer_open(self) && self.share.prompt().is_none()
            && self.drag.is_none() && self.dnd.is_none() {self.surface_under(pos)} else {None};
        let time = self.start_time.elapsed().as_millis() as u32;
        self.route_domain_pointer_motion(focus,&smithay::input::pointer::MotionEvent{location:pos,serial,time});
        self.refresh_pointer_protocol();
    }

    fn release_popup_grab(&mut self, grab: &smithay::desktop::PopupGrab<MyWm>, restore: bool) -> Option<WlSurface> {
        let (owns_keyboard, owns_pointer) = self.popup_grab_owners(grab);
        let root = grab.keyboard_grab_start_data().focus.clone();
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        let allow_client = restore && !self.locked && !self.selecting;
        if owns_keyboard {
            if let Some(k) = self.seat.get_keyboard() {
                k.unset_grab(self);
                let focus = root.as_ref().filter(|r| allow_client && self.popup_root_is_mapped(r)).cloned();
                k.set_focus(self,focus,serial);
            }
        }
        if owns_pointer {
            if let Some(p) = self.pointer_seat().get_pointer() {
                let time=self.start_time.elapsed().as_millis() as u32;
                p.unset_grab(self,serial,time);
                self.refresh_popup_pointer(allow_client,serial);
            }
        }
        if owns_keyboard {root} else {None}
    }

    pub(crate) fn popup_resources_changed(&mut self, destroyed: Option<&WlSurface>) {
        // Remove dead role references before testing whether the shared grab
        // stack is empty. No periodic wake or scan is required.
        self.cleanup_domain_popups();
        let Some(grab)=self.active_popup_grab.take() else {return;};
        let (owns_keyboard,owns_pointer)=self.popup_grab_owners(&grab);
        if !owns_keyboard && !owns_pointer {return;}
        let mapped = grab.keyboard_grab_start_data().focus.as_ref().is_some_and(|r|self.popup_root_is_mapped(r));
        if grab.has_ended() || !mapped || self.locked {
            self.release_popup_grab(&grab,mapped && !self.locked);
            return;
        }
        let serial=smithay::utils::SERIAL_COUNTER.next_serial();
        if owns_keyboard {
            if let Some(k)=self.seat.get_keyboard() {
                let focus=grab.current_grab();
                if !same_optional(k.current_focus().as_ref(),focus.as_ref()) {k.set_focus(self,focus,serial);}
            }
        }
        if owns_pointer && destroyed.is_some_and(|surface| same_optional(self.pointer_seat().get_pointer().and_then(|p|p.current_focus()).as_ref(),Some(surface))) {
            self.refresh_popup_pointer(true,serial);
        }
        self.active_popup_grab=Some(grab);
    }

    /// Resolve a keyboard grab to its mapped toplevel for compositor actions.
    /// Ignore stale tracking if another keyboard grab replaced this one.
    pub(crate) fn popup_keyboard_root(&self) -> Option<WlSurface> {
        let grab = self.active_popup_grab.as_ref()?;
        let root = grab.keyboard_grab_start_data().focus.as_ref()?;
        let keyboard = self.seat.get_keyboard()?;
        (grab.owns_keyboard_grab(&keyboard) && self.popup_root_is_mapped(root)).then(|| root.clone())
    }

    /// A focus-changing action may retire only the exact live popup
    /// currently holding real keyboard focus. Stale tracking, a dead root,
    /// ended stack or unrelated grab is not authority to interrupt it.
    pub(crate) fn current_popup_keyboard_root(&self) -> Option<WlSurface> {
        let grab = self.active_popup_grab.as_ref()?;
        if grab.has_ended() { return None; }
        let root = self.popup_keyboard_root()?;
        let keyboard = self.seat.get_keyboard()?;
        let current = grab.current_grab()?;
        (current.alive() && same_optional(keyboard.current_focus().as_ref(),Some(&current))).then_some(root)
    }

    fn tracked_popup_branch_roles(&self, root: &WlSurface) -> Vec<PopupSurface> {
        self.active_popup_grab.as_ref().and_then(|g| g.current_grab())
            .and_then(|mut current| {
                loop {
                    let PopupKind::Xdg(p) = self.find_popup(&current)? else { return None; };
                    let parent = p.get_parent_surface()?;
                    if same_object(&parent,root) { break; }
                    current = parent;
                }
                Some(PopupManager::popups_for_surface(root).filter_map(|(candidate, _)| {
                    let PopupKind::Xdg(p) = candidate else { return None; };
                    let mut surface = p.wl_surface().clone();
                    loop {
                        if same_object(&surface,&current) { return Some(p); }
                        let PopupKind::Xdg(ancestor) = self.find_popup(&surface)? else { return None; };
                        surface = ancestor.get_parent_surface()?;
                        if same_object(&surface,root) { return None; }
                    }
                }).collect())
            }).unwrap_or_default()
    }

    /// A genuine, fresh Super button is a compositor gesture, not a click
    /// destined for the active menu. Retire only its verified popup grab;
    /// an unrelated or still-held pointer stream keeps its normal owner.
    pub(crate) fn dismiss_popup_for_compositor_drag(&mut self,
        pointer: &smithay::input::pointer::PointerHandle<MyWm>) -> bool {
        let Some(root) = self.current_popup_keyboard_root() else { return false; };
        if pointer.has_pressed_buttons() || !self.active_popup_grab.as_ref()
            .is_some_and(|grab| grab.owns_pointer_grab(pointer)) {
            return false;
        }
        let Some(window) = self.space.element_under(pointer.current_location()).map(|(w, _)| w.clone()) else {
            return false;
        };
        if self.modal_focus(&window) != window { return false; }
        let roles = self.tracked_popup_branch_roles(&root);
        if self.dismiss_tracked_popup_grab(Some(&root)).is_none() { return false; }
        // No initiating client button is sent, so the compositor can start
        // while the old role acknowledges popup_done. Keep its exact receipt
        // for any later ordinary same-client right press.
        self.remember_popup_retirement(roles);
        true
    }

    /// Transfer a fresh outside right press or drain a still-held stream.
    /// The target is the actual input-region hit, not the keyboard focus
    /// or a guessed popup parent. Never steal an unrelated pointer grab.
    pub(crate) fn route_outside_popup_press(&mut self,
        pointer: &smithay::input::pointer::PointerHandle<MyWm>, button: u32,
        device:&str,time:u32,ordinary:bool)
        -> crate::focus_policy::OutsidePopupPress {
        use crate::focus_policy::{OutsidePopupPress, PopupPressHit};
        let Some(root) = self.current_popup_keyboard_root() else {return OutsidePopupPress::Ignore;};
        let owns_popup = self.active_popup_grab.as_ref()
            .is_some_and(|grab| grab.owns_pointer_grab(pointer));
        if !owns_popup { return OutsidePopupPress::Ignore; }
        let pos=pointer.current_location();
        let actual_hit=self.surface_under(pos).filter(|(hit,_)|hit.is_alive());
        let hit = match actual_hit.clone() {
            None => PopupPressHit::InsideOrAbsent,
            Some((hit, _)) if !crate::session_domain::same_client(&hit,&root) => PopupPressHit::DifferentClient,
            Some((mut hit, _)) => {
                // Subsurfaces inherit the containing popup's ownership.
                // Every actual popup in this root's hierarchy, including
                // a parent menu underneath a nested submenu, remains
                // client-owned. A hit on the root's own content is outside.
                while let Some(parent) = smithay::wayland::compositor::get_parent(&hit) {
                    hit = parent;
                }
                if same_optional(self.find_popup(&hit)
                    .and_then(|popup| find_popup_root_surface(&popup).ok()).as_ref(),Some(&root)) {
                    PopupPressHit::InsideOrAbsent
                } else { PopupPressHit::SameClientOutside }
            }
        };
        let route = crate::focus_policy::outside_popup_press(
            owns_popup, pointer.has_pressed_buttons(), hit, button == 273);
        if route == OutsidePopupPress::Ignore { return route; }
        // Snapshot only the actual dismissed XDG branch. A tooltip or
        // unrelated popup on another toplevel of this client is not an
        // authority to delay the genuine input.
        let wait_roles=if route==OutsidePopupPress::Handoff && hit==PopupPressHit::SameClientOutside && ordinary {
            self.tracked_popup_branch_roles(&root)
        }else{Vec::new()};
        if self.dismiss_tracked_popup_grab(Some(&root)).is_none() { return OutsidePopupPress::Ignore; }
        if route == OutsidePopupPress::Handoff {
            if let Some(actual)=actual_hit {
                if self.begin_popup_handoff(root,wait_roles,actual,pos,device,button,time) {
                    return OutsidePopupPress::Deferred;
                }
            }
            // Teardown may send a leave. Re-enter the actual current hit
            // before ordinary dispatch allocates its fresh serial.
            self.refresh_workspace_pointer();
        } else {
            // Compositor dismissal captured the exact old held stream and
            // installed its cancellation drain. The new press joins this
            // drain, not the peer; both physical releases are absorbed.
            debug_assert!(crate::drag::cancel_drain_active(pointer));
            self.implicit_popup_press = None;
        }
        route
    }

    /// Dismiss only a popup grab owned by this window. Return whether it
    /// held keyboard focus, before teardown clears that focus.
    pub(crate) fn dismiss_window_popup_grab(&mut self, window: &Window) -> bool {
        window.toplevel().is_some_and(|top| {
            self.dismiss_tracked_popup_grab(Some(top.wl_surface())).is_some()
        })
    }

    /// Root role teardown and session lock must not hand focus back to a
    /// client popup. Return the original root only if we owned the keyboard,
    /// so unlock can restore the real toplevel instead of its destroyed role.
    pub(crate) fn dismiss_tracked_popup_grab(&mut self, root_filter: Option<&WlSurface>) -> Option<WlSurface> {
        let Some(mut grab)=self.active_popup_grab.take() else {return None;};
        if root_filter.is_some_and(|r|!same_optional(grab.keyboard_grab_start_data().focus.as_ref(),Some(r))) {
            self.active_popup_grab=Some(grab);return None;
        }
        // Compositor-driven dismissal can preempt a held popup click,
        // e.g. the drawer opens before its physical release. Capture only
        // this exact pointer grab and actual held-seat stream. Do not send
        // its remaining release to a new window or let a modal swallow it.
        let drain = self.pointer_seat().get_pointer()
            .filter(|p| grab.owns_pointer_grab(p) && p.has_pressed_buttons())
            .and_then(|p| p.grab_start_data().map(|start| (p, start)));
        grab.ungrab(smithay::desktop::PopupUngrabStrategy::All);
        self.cleanup_domain_popups();
        let root = self.release_popup_grab(&grab,false);
        if let Some((pointer, start)) = drain {
            let time = self.start_time.elapsed().as_millis() as u32;
            crate::drag::cancel_hidden_pointer_grab(self, &pointer, start,
                smithay::utils::SERIAL_COUNTER.next_serial(), time);
        }
        root
    }
}

// Xdg Shell
delegate_xdg_shell!(MyWm);

fn check_grab(
    seat: &Seat<MyWm>,
    surface: &WlSurface,
    serial: Serial,
) -> Option<PointerGrabStartData<MyWm>> {
    let pointer = seat.get_pointer()?;

    // Check that this surface has a click grab.
    if !pointer.has_grab(serial) {
        return None;
    }

    let start_data = pointer.grab_start_data()?;

    let (focus, _) = start_data.focus.as_ref()?;
    // If the focus was for a different surface, ignore the request.
    if !crate::session_domain::same_client(focus,surface) {
        return None;
    }

    Some(start_data)
}

/// Should be called on `WlSurface::commit`
pub fn handle_commit(popups: &mut PopupManager, surface: &WlSurface) {
    // Handle popup commits.
    popups.commit(surface);
    if let Some(popup) = popups.find_popup(surface) {
        match popup {
            PopupKind::Xdg(ref xdg) => {
                if !xdg.is_initial_configure_sent() {
                    // NOTE: This should never fail as the initial configure is always
                    // allowed.
                    xdg.send_configure().expect("initial configure failed");
                }
            }
            PopupKind::InputMethod(ref _input_method) => {}
        }
    }
}

impl MyWm {
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some(window) = self
            .space
            .elements()
            .find(|w| same_object(w.toplevel().unwrap().wl_surface(),&root))
        else {
            return;
        };

        let output = self.space.outputs().next().unwrap();
        let output_geo = self.space.output_geometry(output).unwrap();
        let window_geo = self.space.element_geometry(window).unwrap();

        // The target geometry for the positioner should be relative to its parent's geometry, so
        // we will compute that here.
        let mut target = output_geo;
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= window_geo.loc;

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;

impl XdgDecorationHandler for MyWm {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(Mode::ServerSide));
        // Do not send an initial configure before initial wl_surface.commit:
        // set_parent can follow this decoration request.
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
    fn request_mode(&mut self, toplevel: ToplevelSurface, _: Mode) {
        XdgDecorationHandler::new_decoration(self, toplevel);
    }
    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        XdgDecorationHandler::new_decoration(self, toplevel);
    }
}
smithay::delegate_xdg_decoration!(MyWm);

// GTK 3 uses the legacy KDE protocol to decide whether to draw a title bar.
use smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration as kde;
use smithay::wayland::shell::kde::decoration::{KdeDecorationHandler, KdeDecorationState};
impl KdeDecorationHandler for MyWm {
    fn kde_decoration_state(&self) -> &KdeDecorationState {
        &self.protocols().kde_decoration
    }
    fn request_mode(
        &mut self,
        _: &WlSurface,
        decoration: &kde::OrgKdeKwinServerDecoration,
        _: smithay::reexports::wayland_server::WEnum<kde::Mode>,
    ) {
        decoration.mode(kde::Mode::Server);
    }
}
smithay::delegate_kde_decoration!(MyWm);

use smithay::wayland::shell::xdg::ToplevelStateSet;
use xdg_toplevel::State;
fn expanded(states: &ToplevelStateSet) -> bool {
    states.contains(State::Fullscreen) || states.contains(State::Maximized)
}
fn clear_tiles(states: &mut ToplevelStateSet) {
    for flag in [
        State::TiledLeft,
        State::TiledRight,
        State::TiledTop,
        State::TiledBottom,
    ] {
        states.unset(flag);
    }
}
impl MyWm {
    pub fn set_window_mode(&mut self, t: &ToplevelSurface, mode: State, on: bool) {
        let Some(w) = self
            .window_order
            .iter()
            .find(|w| w.toplevel().is_some_and(|top|same_toplevel(top,t)))
            .cloned()
        else {
            return;
        };
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        let mut retile = false;
        for member in self.group_members(&w) {
            let primary = member == w;
            let w = member;
            let Some(t) = w.toplevel() else { continue };
            let visible = self.space.element_location(&w).is_some();
            let (was, now) = t.with_pending_state(|s| {
                let result = change_mode(&mut s.states, mode, on);
                if !s.states.contains(State::Fullscreen) {
                    s.fullscreen_output = None;
                }
                if result.1 {
                    s.size = Some(area.size);
                }
                result
            });
            if now {
                if !was && self.floating.contains(&w) {
                    if let Some(rect) = self.space.element_geometry(&w) {
                        self.restore_rects.push((w.clone(), rect));
                    }
                }
                if visible && !self.locked {
                    let k = self.seat.get_keyboard().unwrap();
                    let may_raise = k.current_focus().is_none_or(|f| same_object(&f,t.wl_surface()))
                        || !t.is_initial_configure_sent();
                    if self.space.element_location(&w) != Some(area.loc) {
                        self.space.map_element(w.clone(), area.loc, false);
                    }
                    if primary
                        && may_raise
                        && !crate::render::drawer_open(self)
                        && !self.grab_owns_focus()
                    {
                        self.space.raise_element(&w, true);
                        self.seat.get_keyboard().unwrap().set_focus(
                            self,
                            Some(t.wl_surface().clone()),
                            smithay::utils::SERIAL_COUNTER.next_serial(),
                        );
                    }
                }
            } else if was {
                if let Some(i) = self.restore_rects.iter().position(|(v, _)| v == &w) {
                    let (_, rect) = self.restore_rects.swap_remove(i);
                    t.with_pending_state(|s| s.size = Some(rect.size));
                    if visible {
                        self.space.map_element(w.clone(), rect.loc, false);
                    }
                    for (v, _, loc) in &mut self.minimized {
                        if *v == w {
                            *loc = rect.loc;
                        }
                    }
                    for (v, loc) in self.workspaces.iter_mut().flatten() {
                        if *v == w {
                            *loc = rect.loc;
                        }
                    }
                } else {
                    t.with_pending_state(|s| s.size = None);
                }
                retile = true;
            }
            // Even a repeated request requires a configure. Initial state is sent on first commit.
            if t.is_initial_configure_sent() {
                t.send_configure();
            }
        }
        if retile {
            self.retile();
        }
    }
}

use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
const ACTIVATION_TTL: std::time::Duration = std::time::Duration::from_secs(5);
// An activation token is a short-lived launch capability, not a persistent
// record. Bound focused-client bursts (app_id/surface are retained by Smithay).
const MAX_ACTIVATION_TOKENS: usize = 64;
fn activation_expires(at: std::time::Instant) -> std::time::Instant { at + ACTIVATION_TTL }

impl MyWm {
    fn arm_activation_expiry(&mut self, at: std::time::Instant) -> bool {
        use smithay::reexports::calloop::timer::{Timer, TimeoutAction};
        // New timestamps are monotonic, so an existing earliest deadline
        // never needs to move earlier. The callback recomputes remaining TTLs.
        if self.activation_expiry.is_some() { return true; }
        self.activation_expiry = self.loop_handle.insert_source(Timer::from_deadline(at), |_, _, data: &mut crate::CalloopData| {
            let now = std::time::Instant::now();
            let state = &mut data.state;
            // Source windows may close after launching an app. Retain the
            // accepted transferable token until its real TTL, not until the
            // source surface dies, then release all its protocol references.
            #[cfg(debug_assertions)]
            let before = state.activation.tokens().count();
            state.activation.retain_tokens(|_, t| activation_expires(t.timestamp) > now);
            #[cfg(debug_assertions)]
            { state.stats.activation_expired += (before - state.activation.tokens().count()) as u64; }
            #[cfg(debug_assertions)]
            { state.stats.activation_expiry_wakes += 1; }
            match state.activation.tokens().map(|(_, t)| activation_expires(t.timestamp)).min() {
                Some(next) => TimeoutAction::ToInstant(next),
                None => {
                    state.activation_expiry = None;
                    TimeoutAction::Drop
                }
            }
        }).ok();
        self.activation_expiry.is_some()
    }
    /// Trusted user click in the compositor; recipient gets the capability only
    /// on its unique DBus connection. Normal client tokens retain their focus checks.
    pub(crate) fn notification_activation_token(&mut self) -> Option<String> {
        let now = std::time::Instant::now();
        self.prune_activation_tokens(now);
        if self.locked || self.selecting || crate::render::drawer_open(self)
            || self.activation.tokens().count() >= MAX_ACTIVATION_TOKENS
            || !self.arm_activation_expiry(activation_expires(now)) {
            return None;
        }
        let data = XdgActivationTokenData { timestamp: now, ..Default::default() };
        Some(self.activation.create_external_token(data).0.as_str().to_owned())
    }
    fn cancel_activation_expiry(&mut self) {
        if let Some(token) = self.activation_expiry.take() { self.loop_handle.remove(token); }
    }
    pub(crate) fn clear_activation_tokens(&mut self) {
        self.activation.retain_tokens(|_, _| false);
        self.cancel_activation_expiry();
    }
    fn prune_activation_tokens(&mut self, now: std::time::Instant) {
        #[cfg(debug_assertions)]
        let before = self.activation.tokens().count();
        self.activation.retain_tokens(|_, t| activation_expires(t.timestamp) > now);
        #[cfg(debug_assertions)]
        { self.stats.activation_expired += (before - self.activation.tokens().count()) as u64; }
        if self.activation.tokens().next().is_none() { self.cancel_activation_expiry(); }
    }
}

impl XdgActivationHandler for MyWm {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation
    }
    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let now = std::time::Instant::now();
        self.prune_activation_tokens(now);
        if self.activation.tokens().count() >= MAX_ACTIVATION_TOKENS { return false; }
        if self.locked || self.selecting {
            return false;
        }
        let Some(k) = self.seat.get_keyboard() else {
            return false;
        };
        let Some(focus) = k.current_focus() else {
            return false;
        };
        let Some(focused_client)=focus.client().as_ref().and_then(crate::session_domain::client_id) else {return false;};
        if Some(focused_client.domain)!=self.dispatch_domain || Some(focused_client.client)!=data.client_id {
            return false;
        }
        if let Some((serial, seat)) = data.serial {
            if Seat::<Self>::from_resource(&seat).as_ref() != Some(&self.seat)
                || k.last_enter().is_some_and(|e| !serial.is_no_older_than(&e))
            {
                return false;
            }
        }
        data.surface.as_ref().is_none_or(|s| crate::session_domain::same_client(s,&focus))
            && self.arm_activation_expiry(activation_expires(data.timestamp))
    }
    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        let known = self.activation.remove_token(&token);
        if self.activation.tokens().next().is_none() { self.cancel_activation_expiry(); }
        if !known
            || self.locked
            || self.selecting
            || crate::render::drawer_open(self)
            || activation_expires(data.timestamp) <= std::time::Instant::now()
        {
            return;
        }
        let Some(w) = self
            .window_order
            .iter()
            .find(|w| w.toplevel().is_some_and(|t| same_object(t.wl_surface(),&surface)))
            .cloned()
        else {
            return;
        };
        // Ordinary client activation tokens cannot bring a window from the
        // other bank into view. A token created from a real notification
        // click is external (no client id) and represents user intent.
        if data.client_id.is_some() &&
            self.window_workspace(&w).is_none_or(|ws| {
                mywm::policy::WorkspaceBank::of(ws)
                    != mywm::policy::WorkspaceBank::of(self.active_workspace)
            }) {
            return;
        }
        self.activate_window(&w, smithay::utils::SERIAL_COUNTER.next_serial());
    }
}
smithay::delegate_xdg_activation!(MyWm);

impl MyWm {
    pub fn activate_window(&mut self, w: &Window, serial: Serial) {
        let Some(k) = self.seat.get_keyboard() else {
            return;
        };
        if self.locked || !crate::transient::client_mapped(w)
            || (self.grab_owns_focus() && self.current_popup_keyboard_root().is_none()) {
            return;
        }
        if let Some(i) = self.minimized.iter().position(|(v, _, _)| v == w) {
            let ws = self.minimized[i].1;
            self.switch_workspace(ws);
            for member in self.workspace_members(w) {
                if let Some(i) = self.minimized.iter().position(|(v, _, _)| v == &member) {
                    let (_, _, loc) = self.minimized.remove(i);
                    self.space.map_element(member, loc, false);
                }
            }
            self.retile();
        } else if let Some(ws) = self
            .workspaces
            .iter()
            .position(|list| list.iter().any(|(v, _)| v == w))
        {
            self.switch_workspace(ws);
        }
        if self.space.element_location(w).is_none() {
            return;
        }
        self.focus_client(w, serial, true);
    }
}

fn change_mode(states: &mut ToplevelStateSet, mode: State, on: bool) -> (bool, bool) {
    let was = expanded(states);
    if on {
        states.set(mode);
    } else {
        states.unset(mode);
    }
    let now = expanded(states);
    if now {
        clear_tiles(states);
    }
    (was, now)
}
#[test]
fn fullscreen_over_maximized_restores_in_order() {
    let mut states = ToplevelStateSet::default();
    states.set(State::TiledLeft);
    states.set(State::Activated);
    assert_eq!(
        change_mode(&mut states, State::Maximized, true),
        (false, true)
    );
    assert!(!states.contains(State::TiledLeft));
    for _ in 0..2 {
        assert_eq!(
            change_mode(&mut states, State::Fullscreen, true),
            (true, true)
        );
    }
    assert_eq!(
        change_mode(&mut states, State::Fullscreen, false),
        (true, true)
    );
    assert!(states.contains(State::Maximized));
    assert_eq!(
        change_mode(&mut states, State::Maximized, false),
        (true, false)
    );
    assert!(states.contains(State::Activated));
}

impl smithay::wayland::shell::xdg::dialog::XdgDialogHandler for MyWm {
    fn modal_changed(&mut self, toplevel: ToplevelSurface, is_modal: bool) {
        self.transient_modal_changed(&toplevel, is_modal);
    }
}
smithay::delegate_xdg_dialog!(MyWm);

use smithay::wayland::xdg_foreign::{XdgForeignHandler, XdgForeignState};
impl XdgForeignHandler for MyWm {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.foreign
    }
    fn foreign_toplevel(&mut self,surface:&WlSurface)->Option<ToplevelSurface>{
        let owner=crate::session_domain::object_id(surface)?;
        self.domain_protocols.get(&owner.domain)?.xdg_shell_state.toplevel_surfaces()
            .iter().find(|t|same_object(t.wl_surface(),surface)).cloned()
    }
}
smithay::delegate_xdg_foreign!(MyWm);

#[cfg(test)]
#[test]
fn independent_client_window_placement_preserves_unambiguous_bank() {
    use mywm::policy::WorkspaceSelection;
    let mut selection = WorkspaceSelection::default();
    assert!(selection.select(2));
    assert!(selection.select(8));
    let choose = |active, launch, known: &[usize]| {
        placement_for_client(active, &selection, launch, known.iter().copied())
    };
    // First window retains its explicit process launch hint or normal active.
    assert_eq!(choose(8, Some(1), &[]), 1);
    assert_eq!(choose(8, None, &[]), 8);
    // Existing single-bank windows use its remembered slot, not stale hint
    // from when the process was initially launched in the other bank.
    assert_eq!(choose(2, Some(1), &[5, 7]), 8);
    assert_eq!(choose(8, Some(5), &[0, 1]), 2);
    assert_eq!(choose(2, None, &[5]), 8);
    // Explicit launch hint from the same bank keeps old same-bank policy.
    assert_eq!(choose(2, Some(7), &[5]), 7);
    assert_eq!(choose(2, Some(1), &[0, 1]), 1);
    assert_eq!(choose(2, None, &[0]), 2);
    // Multiple known banks are genuinely ambiguous; don't guess based on
    // whichever surface happened to be encountered first.
    assert_eq!(choose(2, None, &[5, 0]), 2);
    assert_eq!(choose(2, Some(6), &[0, 8]), 6);
    assert_eq!(choose(2, Some(99), &[99]), 2);
}
