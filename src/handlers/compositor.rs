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

impl CompositorHandler for MyWm {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        self.stats.destroyed += 1;
        self.forget_protocol_surface(surface);
        self.lock_surface_retired(surface);
        if let Some(icon) = self.dnd.as_mut().filter(|d| d.surface.as_ref() == Some(surface)) {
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
        self.stats.created += 1;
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
        self.stats.commits += 1;
        self.presentation_feedback.committed(surface);
        let observe_idle_attachment=self.begin_idle_inhibition_commit(surface);
        self.update_surface_scale(surface);
        // Smithay already traverses the committed subtree. Capture DMA
        // identities there; no extra tree walk for ordinary visible frames.
        let mut attached = smallvec::SmallVec::<[_; 4]>::new();
        let mut direct_attachment_seen=false;
        let texture_retired = on_commit_buffer_handler_with::<Self>(surface, |committed, buffer| {
            if observe_idle_attachment&&committed==surface{direct_attachment_seen=true;}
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
        if texture_retired && self.screen_off_due() {
            self.retired_buffers = true;
        }
        if let Some(d) = self
            .dnd
            .as_mut()
            .filter(|d| d.surface.as_ref() == Some(surface))
        {
            d.committed(surface);
        }
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if surface == &root {
                use smithay::{
                    backend::renderer::utils::with_renderer_surface_state,
                    reexports::wayland_server::Resource, wayland::shm::ShmBufferUserData,
                };
                if with_renderer_surface_state(surface, |state| {
                    state
                        .buffer()
                        .is_some_and(|b| b.data::<ShmBufferUserData>().is_some())
                })
                .unwrap_or(false)
                {
                    self.shm_dirty = true;
                } else {
                    if crate::shm::release(surface) && self.screen_off_due() {
                        self.retired_buffers = true;
                    }
                }
            }
            if surface == &root {
                self.prepare_toplevel(&root);
            }
            let mapped = self
                .space
                .elements()
                .find(|w| w.toplevel().unwrap().wl_surface() == &root)
                .cloned();
            // A popup's root is separate from its toplevel; synchronized
            // subsurface attachments were collected with their parent commit.
            let owner = mapped
                .clone()
                .or_else(|| {
                    self.window_order
                        .iter()
                        .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &root))
                        .cloned()
                })
                .or_else(|| {
                    let top = self
                        .popups
                        .find_popup(&root)
                        .and_then(|popup| smithay::desktop::find_popup_root_surface(&popup).ok())?;
                    self.window_order
                        .iter()
                        .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &top))
                        .cloned()
                });
            if let Some(owner) = owner {
                let hidden = self.space.element_location(&owner).is_none();
                if hidden {
                    if owner.toplevel().is_some_and(|t| t.wl_surface() == &root) {
                        let previous = owner.geometry();
                        owner.on_commit();
                        if surface == &root && self.client_unmapped(&owner, previous) {
                            // The pending toplevel will be configured on its
                            // next initial commit, not this null-buffer unmap.
                            xdg_shell::handle_commit(&mut self.popups, surface);
                            return;
                        }
                        self.center_transient_commit(&owner);
                        if self.idle_inhibition_direct(&root){self.idle_inhibition_geometry(&root,previous.size.is_empty(),owner.geometry().size.is_empty());}
                    }
                }
                // A successfully cleared output has no visible mapped
                // clients either. Record commits so an off-screen candidate
                // already reclaimed once can retire new imports as needed.
                if hidden || self.screen_off_due() {
                    self.hidden_import_dirty.insert(owner.clone());
                }
                if !attached.is_empty() {
                    let history = self.dma_history.entry(owner).or_default();
                    for key in attached {
                        history.record(key);
                    }
                }
            }
            if let Some(window) = mapped {
                let previous_geometry = window.geometry();
                let empty = previous_geometry.size.is_empty();
                window.on_commit();
                if surface == &root && self.client_unmapped(&window, previous_geometry) {
                    xdg_shell::handle_commit(&mut self.popups, surface);
                    return;
                }
                if surface == &root {
                    self.center_transient_commit(&window);
                }
                let committed_geometry=window.geometry();
                self.idle_inhibition_geometry(&root,empty,committed_geometry.size.is_empty());
                if empty
                    && !committed_geometry.size.is_empty()
                    && !self.locked
                    && self.drag.is_none()
                {
                    self.focus_client(&window, smithay::utils::SERIAL_COUNTER.next_serial(), true);
                }
                if committed_geometry != previous_geometry && !(empty && self.is_transient(&window))
                {
                    self.refresh_hover_focus();
                }
            }
        };

        xdg_shell::handle_commit(&mut self.popups, surface);
        if let Some(smithay::desktop::PopupKind::InputMethod(popup))=self.popups.find_popup(surface){
            if !self.position_ime_popup(&popup){smithay::wayland::input_method::InputMethodHandler::dismiss_popup(self,popup);}
        }
        resize_grab::handle_commit(self, surface);
        // Region/input changes are double buffered; refresh only if the
        // actual pointer-focus surface committed, not every video frame.
        if self.seat.get_pointer().and_then(|p|p.current_focus()).as_ref()==Some(surface) {self.refresh_pointer_protocol();}
    }
}

impl BufferHandler for MyWm {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {
        self.stats.buffers_destroyed += 1;
        self.retired_buffers = true;
    }
}

impl ShmHandler for MyWm {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

delegate_compositor!(MyWm);
delegate_shm!(MyWm);

impl MyWm {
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
        &mut self.dmabuf_state
    }
    fn dmabuf_imported(
        &mut self,
        _: &smithay::wayland::dmabuf::DmabufGlobal,
        buffer: smithay::backend::allocator::dmabuf::Dmabuf,
        notifier: smithay::wayland::dmabuf::ImportNotifier,
    ) {
        if !self.dmabuf_imports.admit(buffer,notifier) {
            self.stats.dmabuf_import_rejected=self.stats.dmabuf_import_rejected.saturating_add(1);
        }
    }
}
smithay::delegate_dmabuf!(MyWm);

use smithay::wayland::drm_syncobj::{DrmSyncobjCachedState, DrmSyncobjHandler, DrmSyncobjState};
impl DrmSyncobjHandler for MyWm {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.syncobj.as_mut()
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
    if state.syncobj.is_some() {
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
    let Some(slot) = owner.reserve_fence() else { return false; };
    // Insertion and callback dispatch share the compositor event thread.
    // The per-client slot avoids allocating an extra token cell per fence.
    let callback_client = client.clone();
    let Ok(registration) = state.loop_handle.insert_source(source, move |_, _, data| {
        if let Some(owner) = callback_client.get_data::<ClientState>() {
            if owner.finish_fence(slot) {
                owner.compositor_state.blocker_cleared(&mut data.state, &data.display_handle);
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
