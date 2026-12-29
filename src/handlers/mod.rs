mod compositor;
mod lock;
use crate::resource_identity::{same_object};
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
        seat: &Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
        let Some(domain)=crate::domain_seats::DomainSeats::owner(seat) else {return;};
        if matches!(&image,CursorImageStatus::Surface(s) if crate::session_domain::object_id(s).is_none_or(|owner|owner.domain!=domain)){return;}
        if self.isolation_enabled(){self.domain_seats.set_cursor(domain,image.clone());}
        if domain!=self.domain_seats.pointer_domain(){return;}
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
        // A hidden domain may retain protocol focus but cannot become the
        // physical desktop's clipboard, cursor, QoS or stacking owner.
        let Some(domain)=crate::domain_seats::DomainSeats::owner(seat) else {return;};
        let Some(dh)=self.domain_displays.handle(domain).cloned() else {return;};
        let active=domain==self.domain_seats.active_domain();
        self.keyboard_delivery_pending=true;
        if active {
            self.qos_changed();
            if !self.locked {
                if let Some(w)=focused.and_then(|f|self.space.elements().find(|w|w.toplevel().is_some_and(|t|same_object(t.wl_surface(),f))).cloned()){
                    self.raise_transient_family(&w);
                }
            }
        }
        let client = if self.locked || !active { None } else {
            focused.and_then(|s| s.client()).filter(|c| crate::session_domain::client_id(c).is_some_and(|owner|owner.domain==domain))
        };
        if active {self.sync_domain_selection();self.clipboard_focus(client.as_ref());}
        set_data_device_focus(&dh, seat, client.clone());
        // Primary selection is only offered to the active, unlocked
        // desktop client; this is separate from retained keyboard focus.
        smithay::wayland::selection::primary_selection::set_primary_focus(&dh, seat, client);
    }
}

delegate_seat!(MyWm);
impl smithay::wayland::tablet_manager::TabletSeatHandler for MyWm {}
smithay::delegate_cursor_shape!(MyWm);

//
// Wl Data Device
//

impl MyWm{
    fn record_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,source:Option<smithay::wayland::selection::SelectionSource>,seat:Seat<Self>,scoped:bool){
        use std::io::Read;
        if self.isolation_enabled(){self.observe_domain_selection(&seat,ty,source.as_ref(),scoped);}
        if self.locked || (!scoped&&crate::domain_seats::DomainSeats::owner(&seat)!=Some(self.domain_seats.active_domain()))
            || ty != smithay::wayland::selection::SelectionTarget::Clipboard {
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
    fn transfer_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,mime:String,fd:std::os::fd::OwnedFd,seat:Seat<Self>,data:&crate::domain_selection::SelectionPayload,scoped:bool){
        if self.locked || (!scoped&&crate::domain_seats::DomainSeats::owner(&seat)!=Some(self.domain_seats.active_domain())) {
            return;
        }
        let Some((fd,bytes))=self.resolve_domain_selection(ty,mime,fd,&seat,data,scoped)else{return;};
        let Ok(Some(permit)) = self.selection_writes.admit() else { return; };
        let admitted = std::time::Instant::now();
        let _ = mywm::worker::spawn_named("mywm-selection", move || {
            let _ = crate::selection_transfer::send(fd, bytes.as_slice(), &permit, admitted);
        });
    }
}
impl SelectionHandler for MyWm{
    type SelectionUserData=crate::domain_selection::SelectionPayload;
    fn new_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,source:Option<smithay::wayland::selection::SelectionSource>,seat:Seat<Self>){
        self.record_selection(ty,source,seat,false);
    }
    fn prepare_scoped_data_control(&mut self,seat:&Seat<Self>,client:&smithay::reexports::wayland_server::Client){
        self.prepare_domain_scoped_device(seat,client);
    }
    fn new_scoped_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,source:Option<smithay::wayland::selection::SelectionSource>,seat:Seat<Self>,client:&smithay::reexports::wayland_server::Client){
        if self.scoped_domain_allowed(&seat,client){self.record_selection(ty,source,seat,true);}
    }
    fn scoped_client_receive_allowed(&self,ty:smithay::wayland::selection::SelectionTarget,source:&smithay::wayland::selection::SelectionSource,seat:&Seat<Self>,client:&smithay::reexports::wayland_server::Client)->bool{
        self.scoped_domain_source_current(ty,source,seat,client)
    }
    fn send_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,mime:String,fd:std::os::fd::OwnedFd,seat:Seat<Self>,data:&Self::SelectionUserData){
        self.transfer_selection(ty,mime,fd,seat,data,false);
    }
    fn send_scoped_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,mime:String,fd:std::os::fd::OwnedFd,seat:Seat<Self>,data:&Self::SelectionUserData,client:&smithay::reexports::wayland_server::Client){
        if self.scoped_domain_allowed(&seat,client){self.transfer_selection(ty,mime,fd,seat,data,true);}
    }
}

impl DataDeviceHandler for MyWm {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.protocols().data_device_state
    }
}

impl ClientDndGrabHandler for MyWm {
    fn started(
        &mut self,
        source: Option<smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource>,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
    ) {
        if !self.locked&&crate::domain_seats::DomainSeats::owner(&seat)==Some(self.domain_seats.pointer_domain()) {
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
        if !self.locked && self.dnd.is_some() && &seat == self.pointer_seat()
            && seat.get_pointer().is_some_and(|pointer| crate::drag::pointer_grab_active(&pointer))
        {
            self.refresh_workspace_pointer();
        }
    }
    fn dropped(&mut self, _: Option<WlSurface>, _: bool, seat: Seat<Self>) {
        if crate::domain_seats::DomainSeats::owner(&seat)==Some(self.domain_seats.pointer_domain()){
            self.dnd = None;self.retired_buffers = true;
        }
    }
}
impl ServerDndGrabHandler for MyWm {}

delegate_data_device!(MyWm);

impl smithay::wayland::selection::primary_selection::PrimarySelectionHandler for MyWm {
    fn primary_selection_state(
        &self,
    ) -> &smithay::wayland::selection::primary_selection::PrimarySelectionState {
        &self.protocols().primary_selection_state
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
        &self.protocols().data_control_state
    }
}
smithay::delegate_data_control!(MyWm);
impl smithay::wayland::selection::ext_data_control::DataControlHandler for MyWm {
    fn data_control_state(&self)->&smithay::wayland::selection::ext_data_control::DataControlState {
        &self.protocols().ext_data_control_state
    }
}
smithay::delegate_ext_data_control!(MyWm);
