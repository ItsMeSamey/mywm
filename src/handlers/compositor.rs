use crate::{grabs::resize_grab, state::ClientState, MyWm};
use smithay::{
    backend::renderer::utils::on_commit_buffer_handler_with,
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
        if self.dnd.as_ref().and_then(|d| d.surface.as_ref()) == Some(surface) {
            self.dnd = None;
        }
        // Defer cleanup until Smithay has finished tearing down the tree.
        crate::shm::release(surface);
        self.retired_surfaces = true;
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        self.stats.created += 1;
        smithay::wayland::compositor::add_pre_commit_hook::<Self, _>(surface, wait_for_buffer);
    }

    fn commit(&mut self, surface: &WlSurface) {
        self.stats.commits += 1;
        self.update_surface_scale(surface);
        // Smithay already traverses the committed subtree. Capture DMA
        // identities there; no extra tree walk for ordinary visible frames.
        let mut attached = smallvec::SmallVec::<[_; 4]>::new();
        on_commit_buffer_handler_with::<Self>(surface, |_, buffer| {
            if let Ok(dmabuf) = smithay::wayland::dmabuf::get_dmabuf(buffer) {
                attached.push(dmabuf.weak());
            }
        });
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
                    crate::shm::release(surface);
                }
            }
            let mapped = self
                .space
                .elements()
                .find(|w| w.toplevel().unwrap().wl_surface() == &root)
                .cloned();
            // A popup's root is separate from its toplevel; synchronized
            // subsurface attachments were collected with their parent commit.
            let owner = mapped.clone().or_else(|| {
                self.window_order.iter()
                    .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &root))
                    .cloned()
            }).or_else(|| {
                let top = self.popups.find_popup(&root)
                    .and_then(|popup| smithay::desktop::find_popup_root_surface(&popup).ok())?;
                self.window_order.iter()
                    .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &top))
                    .cloned()
            });
            if let Some(owner) = owner {
                let hidden = self.space.element_location(&owner).is_none();
                if hidden {
                    if owner.toplevel().is_some_and(|t| t.wl_surface() == &root) {
                        owner.on_commit();
                    }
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
                if empty && surface == &root {
                    use smithay::{
                        reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State,
                        wayland::shell::xdg::SurfaceCachedState,
                    };
                    let t = window.toplevel().unwrap();
                    let requested_float =
                        smithay::wayland::compositor::with_states(&root, |states| {
                            let mut data = states.cached_state.get::<SurfaceCachedState>();
                            let hints = data.current();
                            (!hints.min_size.is_empty() && hints.min_size == hints.max_size)
                                || states
                                    .data_map
                                    .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                                    .is_some_and(|attr| attr.lock().unwrap().modal)
                        });
                    let parent = t.parent();
                    if !self.groups.iter().any(|g| g.contains(&window))
                        && (parent.is_some() || requested_float)
                        && !self.floating.contains(&window)
                        && !t.with_pending_state(|s| {
                            s.states.contains(State::Fullscreen)
                                || s.states.contains(State::Maximized)
                        })
                    {
                        self.floating.push(window.clone());
                        t.with_pending_state(|s| {
                            for flag in [
                                State::TiledLeft,
                                State::TiledRight,
                                State::TiledTop,
                                State::TiledBottom,
                            ] {
                                s.states.unset(flag);
                            }
                            s.size = None;
                        });
                        self.retile();
                        if t.is_initial_configure_sent() {
                            t.send_pending_configure();
                        }
                    }
                    if !self.groups.iter().any(|g| g.contains(&window))
                        && self.floating.contains(&window)
                        && !window.geometry().size.is_empty()
                    {
                        let area = parent
                            .and_then(|p| {
                                self.space
                                    .elements()
                                    .find(|w| w.toplevel().is_some_and(|v| v.wl_surface() == &p))
                                    .and_then(|w| self.space.element_geometry(w))
                            })
                            .or_else(|| {
                                self.space
                                    .outputs()
                                    .next()
                                    .and_then(|o| self.space.output_geometry(o))
                            });
                        if let Some(area) = area {
                            let size = window.geometry().size;
                            self.space.map_element(
                                window.clone(),
                                (
                                    area.loc.x + (area.size.w - size.w).max(0) / 2,
                                    area.loc.y + (area.size.h - size.h).max(0) / 2,
                                ),
                                false,
                            );
                        }
                    }
                }
                if empty
                    && !window.geometry().size.is_empty()
                    && !self.locked
                    && self.drag.is_none()
                {
                    self.space.raise_element(&window, true);
                    self.seat.get_keyboard().unwrap().set_focus(
                        self,
                        Some(root),
                        smithay::utils::SERIAL_COUNTER.next_serial(),
                    );
                    for w in self.space.elements() {
                        w.toplevel().unwrap().send_pending_configure();
                    }
                }
                if window.geometry() != previous_geometry {
                    self.refresh_hover_focus();
                }
            }
        };

        xdg_shell::handle_commit(&mut self.popups, &self.space, surface);
        resize_grab::handle_commit(self, surface);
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
        self.dmabuf_imports.push((buffer, notifier));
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
            compositor::{add_blocker, with_states, BufferAssignment, SurfaceAttributes},
            dmabuf::get_dmabuf,
        },
    };
    let Some(client) = surface.client() else {
        return;
    };
    let ready = move |data: &mut crate::CalloopData| {
        if let Some(c) = client.get_data::<ClientState>() {
            c.compositor_state
                .blocker_cleared(&mut data.state, &data.display_handle);
        }
        Ok(())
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
                if state
                    .loop_handle
                    .insert_source(source, move |_, _, data| ready(data))
                    .is_ok()
                {
                    add_blocker(surface, blocker);
                } else {
                    eprintln!("failed to register explicit GPU fence");
                }
                return;
            }
        }
    }
    // Legacy clients signal readiness through the DMA-BUF reservation fence.
    if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) {
        if state
            .loop_handle
            .insert_source(source, move |_, _, data| ready(data))
            .is_ok()
        {
            add_blocker(surface, blocker);
        }
    }
}
