use crate::resource_identity::{same_object,same_optional};
use crate::{grabs::resize_grab, state::ClientState, MyWm};
use smithay::{
    backend::renderer::utils::{on_commit_buffer_handler_with,with_renderer_surface_state},
    delegate_compositor, delegate_shm,
    reexports::wayland_server::{
        protocol::{wl_buffer, wl_surface::WlSurface},
        Client,
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            get_parent, is_sync_subsurface, CompositorClientState, CompositorHandler,
            CompositorState,
        },
        shm::{ShmHandler, ShmState},
    },
};

use super::xdg_shell;

// Smithay merges xdg cached state before invoking CompositorHandler::commit.
// Window::geometry() before on_commit() can therefore already see a new
// geometry origin, even though the cached buffer bbox is still the old one.
// Keep the previously observed effective geometry with its exact Window
// (no extra surface owner, global map, timer, or per-frame allocation).
#[derive(Default)]
struct CommittedGeometry {
    geometry: std::cell::Cell<Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>>>,
    root_mapped: std::cell::Cell<bool>,
}

// Only an actual root commit can change root-buffer ownership. A subsurface
// commit must not overwrite it, even if it changes the cached window bounds.
fn remember_root_mapping(previous: &std::cell::Cell<bool>, actual: Option<bool>) -> bool {
    actual.is_some_and(|mapped| previous.replace(mapped) != mapped)
}

fn remember_committed_geometry(window: &smithay::desktop::Window,
    geometry: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    root_mapped: Option<bool>,
) -> (Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>>, bool) {
    let data = window.user_data();
    if let Some(last) = data.get::<CommittedGeometry>() {
        return (last.geometry.replace(Some(geometry)), remember_root_mapping(&last.root_mapped, root_mapped));
    }
    let initial = CommittedGeometry {
        geometry: std::cell::Cell::new(Some(geometry)),
        root_mapped: std::cell::Cell::new(false),
    };
    let changed = remember_root_mapping(&initial.root_mapped, root_mapped);
    data.insert_if_missing(|| initial);
    (None, changed)
}

#[test]
fn root_mapping_changes_independently_of_geometry_and_ignores_subsurface_commits() {
    let mapped = std::cell::Cell::new(false);
    assert!(!remember_root_mapping(&mapped, None));
    assert!(!remember_root_mapping(&mapped, Some(false)));
    // A real root attachment may leave the effective bounds unchanged.
    assert!(remember_root_mapping(&mapped, Some(true)));
    assert!(mapped.get());
    assert!(!remember_root_mapping(&mapped, None));
    assert!(mapped.get());
    assert!(!remember_root_mapping(&mapped, Some(true)));
    assert!(remember_root_mapping(&mapped, Some(false)));
    assert!(!mapped.get());
    assert!(!remember_root_mapping(&mapped, None));
    assert!(!remember_root_mapping(&mapped, Some(false)));
    // Remap of the same retained Window re-arms the transition.
    assert!(remember_root_mapping(&mapped, Some(true)));
}

// Suppress only confirmed hidden toplevel roots. Unknown roots, popup
// owners, visible roots and capture/special scenes keep conservative admission.
// A genuine remap/retile or display resume independently sets shm_dirty.
fn root_shm_preparation_needed(
    direct_owner: bool, mapped: bool, known_placement: bool, special_scene: bool,
) -> bool {
    !direct_owner || mapped || !known_placement || special_scene
}

#[test]
fn hidden_root_shm_preparation_preserves_ambiguous_and_capture_routes() {
    assert!(!root_shm_preparation_needed(true, false, true, false));
    for (direct, mapped, placed, special) in [
        (false, false, true, false), // popup, unknown/non-toplevel root
        (true, true, true, false),   // visible
        (true, false, false, false), // placement not proven
        (true, false, true, true),   // live/parked share or special scene
        (false, false, false, false),
    ] {
        assert!(root_shm_preparation_needed(direct, mapped, placed, special));
    }
}

// The custom GBM SHM slot can be the last texture owner after a hidden
// root detaches on an otherwise awake desktop. Request the existing guarded
// GL cleanup only when a real cache owner was released, not every commit.
// Do not release a slot still backing the current SHM attachment.
fn retire_root_shm_release(root_shm: bool, retired: &mut bool, release: impl FnOnce() -> bool) {
    if !root_shm && release() {
        *retired = true;
    }
}

#[test]
fn root_shm_release_retires_actual_owner_only() {
    let mut retired = false;
    retire_root_shm_release(true, &mut retired, || panic!("current SHM slot retained"));
    assert!(!retired);
    retire_root_shm_release(false, &mut retired, || false);
    assert!(!retired);
    // No screen-state input: an actual release is an obligation on awake
    // and sleeping outputs alike, serviced later under the native guards.
    retire_root_shm_release(false, &mut retired, || true);
    assert!(retired);
    retire_root_shm_release(false, &mut retired, || false);
    assert!(retired); // Never erase another already-pending cleanup.
}

impl CompositorHandler for MyWm {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.protocols_mut().compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        #[cfg(debug_assertions)]
        { self.stats.destroyed += 1; }
        smithay::wayland::xdg_foreign::revoke_surface(self,surface);
        self.forget_protocol_surface(surface);
        self.lock_surface_retired(surface);
        if let Some(icon) = self.dnd.as_mut().filter(|d| same_optional(d.surface.as_ref(),Some(surface))) {
            // The drag icon may disappear independently of the data-device
            // grab; preserve the drag and its fallback outline until drop.
            icon.surface = None;
        }
        if self.active_popup_grab.is_some() {
            self.dismiss_tracked_popup_grab(Some(surface));
            if self.active_popup_grab.is_some() {self.popup_resources_changed(Some(surface));}
        }
        // Defer renderer cleanup until Smithay has finished tearing down the tree.
        crate::shm::release(surface);
        self.retired_surfaces = true;
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        #[cfg(debug_assertions)]
        { self.stats.created += 1; }
        smithay::wayland::compositor::add_pre_commit_hook::<Self, _>(surface, wait_for_buffer);
    }

    fn new_subsurface(&mut self,_surface:&WlSurface,_parent:&WlSurface){
        self.idle_inhibition_hierarchy_changed();
    }

    fn subsurface_destroyed(&mut self, _surface: &WlSurface) {
        // wl_subsurface.destroy unmaps immediately without requiring a
        // subsequent wl_surface commit or destruction.
        self.idle_inhibition_hierarchy_changed();
    }

    fn commit(&mut self, surface: &WlSurface) {
        #[cfg(debug_assertions)]
        { self.stats.commits += 1; }
        self.presentation_feedback.committed(surface);
        let observe_idle_attachment=self.begin_idle_inhibition_commit(surface);
        self.update_surface_scale(surface);
        // Smithay already traverses the committed subtree. Capture DMA
        // identities there; no extra tree walk for ordinary visible frames.
        let mut attached = smallvec::SmallVec::<[_; 4]>::new();
        let mut direct_attachment_seen=false;
        let changes = on_commit_buffer_handler_with::<Self>(surface, |committed, buffer| {
            if observe_idle_attachment&&same_object(committed,surface){direct_attachment_seen=true;}
            if let Ok(dmabuf) = smithay::wayland::dmabuf::get_dmabuf(buffer) {
                attached.push(dmabuf.weak());
            }
        });
        if observe_idle_attachment{
            // New valid video buffers are already observed inside Smithay's
            // subtree walk. Only damage/null/invalid-buffer commits need a
            // single post-commit state check, never another ancestry walk.
            let attached=direct_attachment_seen||with_renderer_surface_state(surface,|s|s.buffer().is_some()).unwrap_or(false);
            self.observe_idle_attachment(surface,attached);
        }
        // Visible rendering already observes cache ownership during its
        // renderer cleanup. A sleeping output has no next frame: preserve
        // this exact release event until the safe off-screen GL drain.
        // A null detach can also be the last frame on an awake desktop.
        if changes.detached_shm || (changes.retired && self.screen_off_due()) {
            self.retired_buffers = true;
        }
        if let Some(d) = self
            .dnd
            .as_mut()
            .filter(|d| same_optional(d.surface.as_ref(),Some(surface)))
        {
            d.committed(surface);
        }
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            let mut root_shm = false;
            if same_object(surface,&root) {
                use smithay::{
                    backend::renderer::utils::with_renderer_surface_state,
                    reexports::wayland_server::Resource, wayland::shm::ShmBufferUserData,
                };
                root_shm = with_renderer_surface_state(surface, |state| {
                    state
                        .buffer()
                        .is_some_and(|b| b.data::<ShmBufferUserData>().is_some())
                })
                .unwrap_or(false);
                retire_root_shm_release(root_shm, &mut self.retired_buffers, || {
                    crate::shm::release(surface)
                });
            }
            if same_object(surface,&root) {
                self.prepare_toplevel(&root);
            }
            let mapped = self
                .space
                .elements()
                .find(|w| same_object(w.toplevel().unwrap().wl_surface(),&root))
                .cloned();
            // A popup's root is separate from its toplevel; synchronized
            // subsurface attachments were collected with their parent commit.
            let owner = mapped
                .clone()
                .or_else(|| {
                    self.window_order
                        .iter()
                        .find(|w| w.toplevel().is_some_and(|t| same_object(t.wl_surface(),&root)))
                        .cloned()
                })
                .or_else(|| {
                    let top = self
                        .find_popup(&root)
                        .and_then(|popup| smithay::desktop::find_popup_root_surface(&popup).ok())?;
                    self.window_order
                        .iter()
                        .find(|w| w.toplevel().is_some_and(|t| same_object(t.wl_surface(),&top)))
                        .cloned()
                });
            if root_shm {
                // Ownership is resolved after initial toplevel placement.
                // A hidden client's root commit does not require preparing
                // unrelated visible windows. Retile marks the next reveal.
                // Keep the old flag for ambiguous placement and all capture
                // or special scene demand, including a parked stream.
                let direct_owner = owner.as_ref().filter(|w| {
                    w.toplevel().is_some_and(|t| same_object(t.wl_surface(),&root))
                });
                let known_placement = mapped.is_some() || direct_owner
                    .is_some_and(|w| self.window_workspace(w).is_some());
                let special_scene = self.share.any_active() || self.locked
                    || self.selecting || self.screenshot || self.frozen.is_some()
                    || self.full_shots != 0 || self.ipc_capture.is_some()
                    || self.ipc_capture_inflight || self.pending_frame.is_some()
                    || self.drag.is_some() || self.dnd.is_some();
                if root_shm_preparation_needed(
                    direct_owner.is_some(), mapped.is_some(), known_placement, special_scene,
                ) {
                    self.shm_dirty = true;
                }
            }
            if let Some(owner) = owner {
                let hidden = self.space.element_location(&owner).is_none();
                if hidden {
                    if owner.toplevel().is_some_and(|t| same_object(t.wl_surface(),&root)) {
                        let previous = owner.geometry();
                        owner.on_commit();
                        // Hidden owners may commit before they are revealed.
                        // Record the new effective rect without any input work.
                        let committed = owner.geometry();
                        let root_mapped = (same_object(surface,&root)).then(|| crate::transient::client_mapped(&owner));
                        let (last_effective, root_changed) = remember_committed_geometry(&owner, committed, root_mapped);
                        // Geometry and root attachment are distinct. A
                        // same-bounds root attach/detach can change QoS too.
                        if root_changed || last_effective.unwrap_or(previous).size.is_empty() != committed.size.is_empty() {
                            self.qos_changed();
                        }
                        if root_mapped.is_some_and(|mapped| self.client_unmapped(&owner, previous, mapped)) {
                            // The pending toplevel will be configured on its
                            // next initial commit, not this null-buffer unmap.
                            xdg_shell::handle_commit(&mut self.protocols_mut().popups, surface);
                            return;
                        }
                        self.center_transient_commit(&owner);
                        if self.idle_inhibition_direct(&root){self.idle_inhibition_geometry(&root,previous.size.is_empty(),committed.size.is_empty());}
                    }
                }
                // A cleared output or independently composed frozen
                // screenshot has no live regular mapped presentation either.
                // Record actual assignments so a candidate already reclaimed
                // once can retire new imports without unrelated rescans.
                // The first grace scan is unconditional. Damage and callback
                // commits alone cannot introduce a new import to retire.
                if changes.assigned && (hidden || self.screen_off_due() || self.frozen.is_some()) {
                    self.hidden_import_dirty.insert(owner.clone());
                }
                if !attached.is_empty() {
                    if let Some(id) = crate::hidden_imports::dma_owner(&owner) {
                        let history = self.dma_history.entry(id).or_default();
                        for key in attached {
                            history.record(key);
                        }
                    }
                }
            }
            if let Some(window) = mapped {
                let previous_geometry = window.geometry();
                let empty = previous_geometry.size.is_empty();
                window.on_commit();
                // Remember even an unmap: client_unmapped retains the same
                // Window in pending_toplevels for a later initial configure.
                // Transient centering below changes only the Space location,
                // not this surface-local rectangle. Reuse the one read.
                let committed_geometry=window.geometry();
                let root_mapped = (same_object(surface,&root)).then(|| crate::transient::client_mapped(&window));
                let (last_effective, root_changed) = remember_committed_geometry(&window, committed_geometry, root_mapped);
                if root_changed || last_effective.unwrap_or(previous_geometry).size.is_empty() != committed_geometry.size.is_empty() {
                    self.qos_changed();
                }
                if root_mapped.is_some_and(|mapped| self.client_unmapped(&window, previous_geometry, mapped)) {
                    xdg_shell::handle_commit(&mut self.protocols_mut().popups, surface);
                    return;
                }
                if same_object(surface,&root) {
                    self.center_transient_commit(&window);
                }
                self.idle_inhibition_geometry(&root,empty,committed_geometry.size.is_empty());
                if empty
                    && !committed_geometry.size.is_empty()
                    && !self.locked
                    && self.drag.is_none()
                    // A background first-map is not an explicit request to
                    // dismiss the user's current menu or another grab.
                    && !self.grab_owns_focus()
                {
                    self.focus_client(&window, smithay::utils::SERIAL_COUNTER.next_serial(), true);
                }
                if (committed_geometry != previous_geometry
                    || last_effective.is_some_and(|old| old != committed_geometry))
                    && !(empty && self.is_transient(&window))
                {
                    // A configure response (including one arriving after a
                    // workspace return) is not real pointer input. Reconcile
                    // pointer geometry without stealing explicit keyboard focus.
                    self.refresh_committed_geometry_pointer(&window);
                }
            }
        };

        xdg_shell::handle_commit(&mut self.protocols_mut().popups, surface);
        if let Some(smithay::desktop::PopupKind::InputMethod(popup))=self.find_popup(surface){
            if !self.position_ime_popup(&popup){smithay::wayland::input_method::InputMethodHandler::dismiss_popup(self,popup);}else{self.refresh_ime_popup_pointer(Some(surface));}
        }
        resize_grab::handle_commit(self, surface);
        // Region/input changes are double buffered; refresh only if the
        // actual pointer-focus surface committed, not every video frame.
        if same_optional(self.pointer_seat().get_pointer().and_then(|p|p.current_focus()).as_ref(),Some(surface)) {self.refresh_pointer_protocol();}
    }
}

impl BufferHandler for MyWm {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {
        #[cfg(debug_assertions)]
        { self.stats.buffers_destroyed += 1; }
        self.retired_buffers = true;
    }
}

impl ShmHandler for MyWm {
    fn shm_state(&self) -> &ShmState {
        &self.protocols().shm_state
    }
}

delegate_compositor!(MyWm);
delegate_shm!(MyWm);

impl MyWm {
    /// Existing IME candidates need the new output density even without a
    /// keystroke or a commit from the provider. This runs only on output changes.
    pub(crate) fn update_mapped_surface_scales(&self) {
        use smithay::desktop::{PopupKind, PopupManager};
        for window in self.space.elements() {
            let Some(top) = window.toplevel() else { continue; };
            let root = top.wl_surface();
            self.update_surface_scale(root);
            for (kind, _) in PopupManager::popups_for_surface(root) {
                if let PopupKind::InputMethod(popup) = kind {
                    if self.position_ime_popup(&popup) {
                        self.update_surface_scale(popup.wl_surface());
                    }
                }
            }
        }
    }

    pub fn update_surface_scale(&self, surface: &WlSurface) {
        let scale = self
            .space
            .outputs()
            .next()
            .map(|o| o.current_scale().fractional_scale())
            .unwrap_or(1.);
        smithay::wayland::compositor::with_states(surface, |states| {
            smithay::wayland::fractional_scale::with_fractional_scale(states, |data| {
                data.set_preferred_scale(scale)
            });
            smithay::wayland::compositor::send_surface_state(
                surface,
                states,
                scale.ceil() as i32,
                smithay::utils::Transform::Normal,
            );
        });
    }
}
impl smithay::wayland::fractional_scale::FractionalScaleHandler for MyWm {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        self.update_surface_scale(&surface);
    }
}
smithay::delegate_fractional_scale!(MyWm);
smithay::delegate_viewporter!(MyWm);
smithay::delegate_content_type!(MyWm);
smithay::delegate_single_pixel_buffer!(MyWm);

impl smithay::wayland::dmabuf::DmabufHandler for MyWm {
    fn dmabuf_state(&mut self) -> &mut smithay::wayland::dmabuf::DmabufState {
        &mut self.protocols_mut().dmabuf_state
    }
    fn dmabuf_imported(
        &mut self,
        _: &smithay::wayland::dmabuf::DmabufGlobal,
        buffer: smithay::backend::allocator::dmabuf::Dmabuf,
        notifier: smithay::wayland::dmabuf::ImportNotifier,
    ) {
        if !self.dmabuf_imports.admit(buffer,notifier) {
            #[cfg(debug_assertions)]
            { self.stats.dmabuf_import_rejected=self.stats.dmabuf_import_rejected.saturating_add(1); }
        }
    }
}
smithay::delegate_dmabuf!(MyWm);

use smithay::wayland::drm_syncobj::{DrmSyncobjCachedState, DrmSyncobjHandler, DrmSyncobjState};
impl DrmSyncobjHandler for MyWm {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.protocols_mut().syncobj.as_mut()
    }
}
smithay::delegate_drm_syncobj!(MyWm);

// Hold only the committing client's transaction. Input and other windows stay live.
fn wait_for_buffer(
    state: &mut MyWm,
    _: &smithay::reexports::wayland_server::DisplayHandle,
    surface: &WlSurface,
) {
    use smithay::{
        reexports::{calloop::Interest, wayland_server::Resource},
        wayland::{
            compositor::{with_states, BufferAssignment, SurfaceAttributes},
            dmabuf::get_dmabuf,
        },
    };
    let Some(client) = surface.client() else {
        return;
    };
    let Some(dmabuf) = with_states(surface, |attrs| {
        let mut buffers = attrs.cached_state.get::<SurfaceAttributes>();
        match &buffers.pending().buffer {
            Some(BufferAssignment::NewBuffer(buffer)) => get_dmabuf(buffer).ok().cloned(),
            _ => None,
        }
    }) else {
        return;
    };
    if state.protocols().syncobj.is_some() {
        let point = with_states(surface, |attrs| {
            attrs
                .cached_state
                .get::<DrmSyncobjCachedState>()
                .pending()
                .acquire_point
                .clone()
        });
        if let Some(point) = point {
            if let Ok((blocker, source)) = point.generate_blocker() {
                if !register_fence(state, surface, client, blocker, source) {
                    eprintln!("failed to register explicit GPU fence");
                }
                return;
            }
        }
    }
    // Legacy clients signal readiness through the DMA-BUF reservation fence.
    if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) {
        register_fence(state, surface, client, blocker, source);
    }
}


// Preserve exact per-client fence ownership. The closure and the loop source
// can hold GPU and ClientState resources until readiness; disconnect must
// dispose of sources even if the GPU never signals. Never cancel just because
// a wl_surface dies: a pending synchronized transaction may own live siblings.
fn register_fence<S>(
    state: &mut MyWm,
    surface: &WlSurface,
    client: Client,
    blocker: impl smithay::wayland::compositor::Blocker + Send + 'static,
    source: S,
) -> bool
where
    S: smithay::reexports::calloop::EventSource<Event=(), Ret=std::io::Result<()>> + 'static,
{
    let Some(owner) = client.get_data::<ClientState>() else { return false; };
    let domain=owner.domain;
    let Some(handle)=state.domain_displays.handle(domain).cloned() else { return false; };
    let Some(slot) = owner.reserve_fence() else { return false; };
    // Insertion and callback dispatch share the compositor event thread.
    // The per-client slot avoids allocating an extra token cell per fence.
    let callback_client = client.clone();
    let Ok(registration) = state.loop_handle.insert_source(source, move |_, _, data| {
        if let Some(owner) = callback_client.get_data::<ClientState>() {
            if owner.finish_fence(slot) {
                let before=data.state.dispatch_domain.replace(domain);
                owner.compositor_state.blocker_cleared(&mut data.state, &handle);
                data.state.dispatch_domain=before;
            }
        }
        Ok(())
    }) else { return false; };
    if owner.track_fence(slot, registration) {
        smithay::wayland::compositor::add_blocker(surface, blocker);
        true
    } else {
        state.loop_handle.remove(registration);
        false
    }
}
