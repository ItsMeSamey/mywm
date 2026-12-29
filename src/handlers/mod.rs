mod compositor;
mod lock;
pub(crate) use lock::LockOwner;
mod xdg_shell;
pub(crate) mod ime;

use crate::MyWm;

//
// Wl Seat
//

use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{
    set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState,
    ServerDndGrabHandler,
};
use smithay::wayland::selection::SelectionHandler;
use smithay::{delegate_data_device, delegate_output, delegate_seat};

impl SeatHandler for MyWm {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<MyWm> {
        &mut self.seat_state
    }

    fn text_input_allowed(&self,surface:&WlSurface)->bool {self.ime_focus_allowed(surface)}

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
        if self.dnd.is_none() {
            self.cursor_hotspot = match &image {
                CursorImageStatus::Surface(s) => {
                    smithay::wayland::compositor::with_states(&s, |states| {
                        states
                            .data_map
                            .get::<CursorImageSurfaceData>()
                            .and_then(|v| v.lock().ok())
                            .map(|v| v.hotspot)
                            .unwrap_or_default()
                    })
                }
                _ => Default::default(),
            };
        }
        self.cursor_image=image;
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        // Core leave stops the old client's independently running repeat
        // timer. Promptly flush genuine focus ownership changes as well.
        self.keyboard_delivery_pending=true;
        self.qos_changed();
        if !self.locked {
            if let Some(w)=focused.and_then(|f|self.space.elements().find(|w|w.toplevel().is_some_and(|t|t.wl_surface()==f)).cloned()){
                self.raise_transient_family(&w);
            }
        }
        let client = if self.locked {
            None
        } else {
            focused.and_then(|s| self.display_handle.get_client(s.id()).ok())
        };
        self.clipboard_focus(client.as_ref());
        let dh=&self.display_handle;
        set_data_device_focus(dh, seat, client.clone());
        // Primary selection is only offered to the focused, unlocked
        // desktop client. Never expose it to the lock surface or data
        // control clients that don't have an ordinary keyboard focus.
        smithay::wayland::selection::primary_selection::set_primary_focus(dh, seat, client);
    }
}

delegate_seat!(MyWm);
impl smithay::wayland::tablet_manager::TabletSeatHandler for MyWm {}
smithay::delegate_cursor_shape!(MyWm);

//
// Wl Data Device
//

impl SelectionHandler for MyWm {
    type SelectionUserData = std::sync::Arc<Vec<u8>>;
    fn new_selection(
        &mut self,
        ty: smithay::wayland::selection::SelectionTarget,
        source: Option<smithay::wayland::selection::SelectionSource>,
        seat: Seat<Self>,
    ) {
        use std::io::Read;
        if self.locked || ty != smithay::wayland::selection::SelectionTarget::Clipboard {
            return;
        }
        self.clipboard_generation = self.clipboard_generation.wrapping_add(1);
        // Do not defer invalidation until capture succeeds: a newer
        // unsupported selection, a failed history load, lock or orderly
        // shutdown can prevent the worker result from ever arriving.
        // Keep the old history/blob ID; enqueue only the changed current.
        if self.clipboard.invalidate_current(){
            if let Some(w)=&self.clipboard_writer{w.submit(&self.clipboard);}
        }
        self.pending_clipboard = None;
        let generation = self.clipboard_generation;
        let Some(source) = source else {return;};
        let types = source.mime_types();
        let Some(mime) = [
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "image/png",
        ]
        .into_iter()
        .find(|m| types.iter().any(|t| t == m)) else {
            return;
        };
        let Ok((reader, writer)) = std::os::unix::net::UnixStream::pair() else {
            return;
        };
        let _ = reader.set_read_timeout(Some(std::time::Duration::from_secs(2)));
        // Defer until Smithay has installed the new selection.
        let tx = self.clipboard_tx.clone();
        self.pending_clipboard = Some((seat, mime.to_string(), writer.into()));
        let image = mime == "image/png";
        mywm::worker::spawn(move || {
            let mut bytes = Vec::new();
            let valid=reader
                .take(mywm::policy::HISTORY_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .is_ok()
                && !bytes.is_empty()
                && bytes.len() <= mywm::policy::HISTORY_BYTES
                && (image || std::str::from_utf8(&bytes).is_ok());
            let _ = tx.send(crate::state::ClipboardInput::External(valid.then_some((bytes,image)),generation));
        });
    }
    fn send_selection(
        &mut self,
        _: smithay::wayland::selection::SelectionTarget,
        _: String,
        fd: std::os::fd::OwnedFd,
        _: Seat<Self>,
        data: &std::sync::Arc<Vec<u8>>,
    ) {
        if self.locked {
            return;
        }
        let Ok(Some(permit)) = self.selection_writes.admit() else { return; };
        let admitted = std::time::Instant::now();
        let bytes = data.clone();
        let _ = mywm::worker::spawn_named("mywm-selection", move || {
            let _ = crate::selection_transfer::send(fd, bytes.as_slice(), &permit, admitted);
        });
    }
}

impl DataDeviceHandler for MyWm {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for MyWm {
    fn started(
        &mut self,
        source: Option<smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource>,
        icon: Option<WlSurface>,
        _: Seat<Self>,
    ) {
        if !self.locked {
            self.dnd = Some(crate::drag::Icon::new(icon, source, self.cursor_hotspot));
            #[cfg(debug_assertions)]
            { self.stats.drags += 1; }
        }
    }
    fn pointer_grab_started(&mut self, seat: Seat<Self>) {
        // The protocol grab exists now (started() only admitted its icon).
        // A delayed QDrag start can arrive after the pointer has already
        // crossed onto the destination. Establish that real target now,
        // using current geometry and modal policy, not a synthetic move,
        // button, acceptance, keyboard focus or timer.
        if !self.locked && self.dnd.is_some() && seat == self.seat
            && seat.get_pointer().is_some_and(|pointer| crate::drag::pointer_grab_active(&pointer))
        {
            self.refresh_workspace_pointer();
        }
    }
    fn dropped(&mut self, _: Option<WlSurface>, _: bool, _: Seat<Self>) {
        self.dnd = None;
        self.retired_buffers = true;
    }
}
impl ServerDndGrabHandler for MyWm {}

delegate_data_device!(MyWm);

impl smithay::wayland::selection::primary_selection::PrimarySelectionHandler for MyWm {
    fn primary_selection_state(
        &self,
    ) -> &smithay::wayland::selection::primary_selection::PrimarySelectionState {
        &self.primary_selection_state
    }
}
smithay::delegate_primary_selection!(MyWm);

//
// Wl Output & Xdg Output
//

impl OutputHandler for MyWm {}
delegate_output!(MyWm);

impl smithay::wayland::selection::wlr_data_control::DataControlHandler for MyWm {
    fn data_control_state(
        &self,
    ) -> &smithay::wayland::selection::wlr_data_control::DataControlState {
        &self.data_control_state
    }
}
smithay::delegate_data_control!(MyWm);
impl smithay::wayland::selection::ext_data_control::DataControlHandler for MyWm {
    fn data_control_state(&self)->&smithay::wayland::selection::ext_data_control::DataControlState {
        &self.ext_data_control_state
    }
}
smithay::delegate_ext_data_control!(MyWm);
