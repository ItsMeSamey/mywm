//! Domain admission/retirement for independent Wayland application seats.
//! The mode is latched at startup because a live client cannot change backend.
use crate::{MyWm,session_domain::{self,DomainId,DomainDisconnect},state::{ClientState,DomainProtocols,FenceToken},foreground_qos::Peer};
use smithay::{backend::{allocator::Format,drm::DrmDeviceFd},input::Seat,
    reexports::{calloop::channel,wayland_server::{Display,DisplayHandle}},
    wayland::dmabuf::DmabufFeedback};
use std::{os::unix::net::UnixStream,sync::Arc};

type FenceSender=Arc<channel::Sender<Vec<(u64,FenceToken)>>>;
type DisconnectSender=Arc<channel::Sender<DomainDisconnect>>;

#[derive(Default)]
pub(crate) struct DomainCapabilities {
    pub(crate) dmabuf_formats:Vec<Format>,
    pub(crate) dmabuf_feedback:Option<DmabufFeedback>,
    pub(crate) syncobj_device:Option<DrmDeviceFd>,
    pub(crate) presentation:bool,
}
impl DomainCapabilities {
    fn register(&self,dh:&DisplayHandle,protocols:&mut DomainProtocols){
        if let Some(feedback)=&self.dmabuf_feedback{
            protocols.dmabuf_state.create_global_with_default_feedback::<MyWm>(dh,feedback);
        }else if !self.dmabuf_formats.is_empty(){
            protocols.dmabuf_state.create_global::<MyWm>(dh,self.dmabuf_formats.iter().copied());
        }
        if let Some(device)=&self.syncobj_device{
            protocols.syncobj=Some(smithay::wayland::drm_syncobj::DrmSyncobjState::new::<MyWm>(dh,device.clone()));
        }
        if self.presentation{smithay::wayland::presentation::PresentationState::new::<MyWm>(dh,libc::CLOCK_MONOTONIC as u32);}
    }
}

impl MyWm {
    /// New clients use the ordinary listening socket, but independent live
    /// processes receive separate backend instances and one advertised seat.
    /// Grouping uses only the actual accepted kernel peer identity.
    pub(crate) fn admit_isolated_client(&mut self,stream:UnixStream,peer:Option<Arc<Peer>>,fences:FenceSender,disconnect:DisconnectSender)->Result<(),String>{
        if let Some(domain)=self.domain_admission.existing(peer.as_ref()){
            if !self.domain_clients.is_retiring(domain)&&self.domain_displays.handle(domain).is_some(){
                return self.insert_domain_client(domain,stream,peer,fences,disconnect);
            }
        }
        let domain=self.domain_admission.allocate().ok_or("Wayland domain identity exhausted")?;
        let display=Display::<MyWm>::new().map_err(|e|format!("create independent Wayland display: {e}"))?;
        let dh= display.handle();
        let mut protocols=DomainProtocols::register(&dh,&self.clipboard_access,false);
        self.domain_capabilities.register(&dh,&mut protocols);
        // Tokens are deliberate cross-domain capabilities. All creation
        // receipts are still checked against the actual active seat/domain.
        use smithay::reexports::wayland_protocols::xdg::activation::v1::server::xdg_activation_v1::XdgActivationV1;
        dh.create_global::<MyWm,XdgActivationV1,_>(1,());
        // Handle strings are deliberate cross-client capabilities, never
        // a backend-local resource ID. The common foreign broker resolves
        // the exact home registry and owns its destruction receipts.
        use smithay::reexports::wayland_protocols::xdg::foreign::zv2::server::{zxdg_exporter_v2::ZxdgExporterV2,zxdg_importer_v2::ZxdgImporterV2};
        dh.create_global::<MyWm,ZxdgExporterV2,_>(1,());
        dh.create_global::<MyWm,ZxdgImporterV2,_>(1,());
        let mut seat=self.seat_state.new_wl_seat(&dh,"mywm");
        if let Err(e)=seat.add_keyboard(Default::default(),self.input_config.repeat_delay,self.input_config.repeat_rate){
            self.retire_unpublished_domain_seat(&mut seat);
            return Err(format!("initialize independent keyboard: {e}"));
        }
        seat.add_pointer();
        if !self.domain_seats.insert(domain,seat.clone()){
            self.retire_unpublished_domain_seat(&mut seat);return Err("duplicate Wayland seat domain".into());
        }
        for output in self.space.outputs(){self.domain_outputs.advertise(domain,output,&dh);}
        self.domain_protocols.insert(domain,protocols);
        let registration=match Self::register_domain_display(domain,display,&self.loop_handle){
            Ok(registration)=>registration,
            Err(e)=>{self.rollback_unpublished_domain(domain);return Err(format!("register independent display fd: {e}"));}
        };
        if !self.domain_displays.insert(domain,dh,registration){
            self.loop_handle.remove(registration);self.rollback_unpublished_domain(domain);return Err("duplicate display domain identity".into());
        }
        if let Err(e)=self.insert_domain_client(domain,stream,peer,fences,disconnect){
            self.rollback_unpublished_domain(domain);return Err(e);
        }
        Ok(())
    }
    fn insert_domain_client(&mut self,domain:DomainId,stream:UnixStream,peer:Option<Arc<Peer>>,fences:FenceSender,disconnect:DisconnectSender)->Result<(),String>{
        let mut dh=self.domain_displays.handle(domain).cloned().ok_or("independent display retired")?;
        let mut data=ClientState::new_for_domain(domain,fences);data.qos_peer=peer.clone();data.domain_disconnect=Some(disconnect);
        let watch=stream.try_clone();
        let client=dh.insert_client(stream,Arc::new(data)).map_err(|e|format!("insert independent Wayland client: {e}"))?;
        let owner=session_domain::client_id(&client).ok_or("missing admitted client domain")?;
        assert_eq!(owner.domain,domain);
        // No event dispatch can happen reentrantly between insertion and
        // registration; an exact duplicate is an internal invariant failure.
        assert!(self.domain_clients.connected(owner.clone()));
        self.domain_displays.register_app(owner,watch);
        self.domain_admission.commit(domain,peer.as_ref());
        Ok(())
    }
    fn retire_unpublished_domain_seat(&mut self,seat:&mut Seat<Self>){
        seat.remove_keyboard();seat.remove_pointer();seat.remove_touch();
        assert!(self.seat_state.retire_closed_wayland_seat(seat),"unpublished seat cannot have live resources");
    }
    fn rollback_unpublished_domain(&mut self,domain:DomainId){
        if let Some(mut seat)=self.domain_seats.take_inactive(domain){self.retire_unpublished_domain_seat(&mut seat);}
        self.domain_outputs.retire(domain);
        self.domain_protocols.remove(&domain);
        self.domain_admission.retire(domain);
        self.domain_displays.retire(domain,&self.loop_handle);
    }
    /// Only run after the backend has dispatched the actual client teardown.
    /// Exhaustive focus/grab/IME/selection/capture retirement precedes the
    /// last SeatState removal; if any live owner remains, keep the domain
    /// pending rather than destroying a seat behind a live callback.
    pub(crate) fn retire_disconnected_domains(&mut self){
        let pending=self.domain_clients.retiring().collect::<Vec<_>>();
        for domain in pending{
            // The original domain never enters this queue. A live window in
            // any bank is a proof that normal destruction has not finished.
            let owns=|window:&smithay::desktop::Window|window.user_data().get::<DomainId>()==Some(&domain);
            let has_window=self.window_order.iter().any(owns)
                ||self.space.elements().any(owns)
                ||self.pending_toplevels.iter().any(|entry|owns(&entry.window))
                ||self.workspaces.iter().flatten().any(|(window,_)|owns(window))
                ||self.minimized.iter().any(|(window,_,_)|owns(window));
            if has_window {continue;}
            if self.share.source_window().is_some_and(owns){self.share.stop();}
            let Some(mut seat)=self.domain_seats.seat(domain).cloned() else{continue;};
            self.retire_dead_domain_focus(domain);
            if self.domain_seats.active_domain()==domain||self.domain_seats.pointer_domain()==domain{continue;}
            if seat.get_pointer().is_some_and(|p|p.is_grabbed()||p.has_pressed_buttons())||seat.get_keyboard().is_some_and(|k|k.is_grabbed()){continue;}
            // Actual backend client death retired GPU fences via ClientData;
            // cancel only that domain's disconnected import reservations.
            if let Some(dh)=self.domain_displays.handle(domain){self.dmabuf_imports.reap_disconnected(domain,dh);}
            seat.remove_keyboard();seat.remove_pointer();seat.remove_touch();
            if !self.seat_state.retire_closed_wayland_seat(&seat){continue;}
            self.domain_seats.take_inactive(domain);
            self.domain_outputs.retire(domain);
            self.domain_protocols.remove(&domain);
            self.domain_admission.retire(domain);
            self.domain_displays.retire(domain,&self.loop_handle);
            self.domain_clients.complete_retirement(domain);
        }
    }
}
