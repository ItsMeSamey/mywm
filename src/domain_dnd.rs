//! Explicit bridge for one genuine carried physical DnD press. The source
//! remains on its original backend; the patched Smithay transfer token
//! creates only target-local offers, forwarding exact MIME/action/fd/finish.
use crate::{MyWm,session_domain::{DomainId,object_id}};
use smithay::{backend::input::ButtonState,input::pointer::{ButtonEvent,MotionEvent},
    reexports::wayland_server::{Resource,protocol::wl_surface::WlSurface},utils::SERIAL_COUNTER,
    wayland::selection::data_device::{detach_pointer_dnd,attach_pointer_dnd,DnDGrab}};

pub(crate) struct CrossDomainDrag {
    origin:DomainId,
    current:DomainId,
    origin_surface:WlSurface,
    button:u32,
    cancelled:bool,
}
impl MyWm {
    pub(crate) fn bridged_drag_live(&self)->bool{
        self.cross_domain_drag.as_ref().is_some_and(|drag|!drag.cancelled&&drag.origin_surface.is_alive()
            &&drag.current==self.domain_seats.pointer_domain()
            &&self.pointer_seat().get_pointer().is_some_and(|p|p.with_grab(|_,grab|grab.downcast_ref::<DnDGrab<Self>>().is_some()).unwrap_or(false)))
    }
    pub(crate) fn bridged_origin_dead(&self)->bool{
        self.cross_domain_drag.as_ref().is_some_and(|drag|!drag.origin_surface.is_alive())
    }
    /// The actual hit is already selected by current modal/scene policy.
    /// Detach with the exact current authenticated grab serial; never mint
    /// another press or route a foreign WlSurface to an old backend.
    pub(crate) fn transfer_domain_drag(&mut self,target:DomainId,event:&MotionEvent)->bool{
        if !self.isolation_enabled()||self.locked||self.selecting||self.dnd.is_none(){return false;}
        let old=self.domain_seats.pointer_domain();if old==target{return true;}
        let source_seat=self.pointer_seat().clone();let Some(pointer)=source_seat.get_pointer()else{return false;};
        let Some(target_seat)=self.domain_seats.seat(target).cloned()else{return false;};
        let Some(dh)=self.domain_displays.handle(target).cloned()else{return false;};
        let Some(serial)=pointer.with_grab(|serial,grab|grab.downcast_ref::<DnDGrab<Self>>().map(|_|serial)).flatten()else{return false;};
        let Some(start)=pointer.grab_start_data()else{return false;};
        let (origin,origin_surface,button)=if let Some(drag)=self.cross_domain_drag.as_ref(){
            if drag.cancelled||drag.current!=old||!drag.origin_surface.is_alive(){return false;}
            (drag.origin,drag.origin_surface.clone(),drag.button)
        }else{
            let Some((surface,_))=start.focus else{return false;};
            let Some(owner)=object_id(&surface)else{return false;};if owner.domain!=old{return false;}
            // A real implicit press is also tracked by the physical wire or
            // deferred-popup admission ledger; no synthetic start allowed.
            if self.wire_pointer_buttons.owner(start.button)!=Some(old)&&!self.popup_handoff.delivered_button_owned(start.button){return false;}
            (old,surface,start.button)
        };
        if start.button!=button{return false;}
        let Some(token)=detach_pointer_dnd(self,&source_seat,serial,event.clone())else{return false;};
        if token.button()!=button{
            drop(token);self.cross_domain_drag=Some(CrossDomainDrag{origin,current:old,origin_surface,button,cancelled:true});self.dnd=None;self.retired_buffers=true;return false;
        }
        let attached=attach_pointer_dnd(self,&dh,&target_seat,token,SERIAL_COUNTER.next_serial(),event.location);
        self.cross_domain_drag=Some(CrossDomainDrag{origin,current:if attached{target}else{old},origin_surface,button,cancelled:!attached});
        if attached{
            self.activate_domain_pointer(target);
            true
        }else{
            // Token Drop has delivered exactly one real source cancellation;
            // original release-only drain remains until physical up.
            self.dnd=None;self.retired_buffers=true;false
        }
    }
    pub(crate) fn mark_bridged_drag_cancelled(&mut self){if let Some(drag)=self.cross_domain_drag.as_mut(){drag.cancelled=true;}}
    /// On the last genuine original physical release, target gets its exact
    /// terminal drop/cancel; separately drain the origin pointer when it is
    /// not also the actual active target. No unmatched target button-down.
    pub(crate) fn finish_bridged_drag_release(&mut self,button:u32,time:u32)->bool{
        if self.cross_domain_drag.as_ref().is_none_or(|drag|drag.button!=button){return false;}
        // Revalidate stationary geometry immediately before the actual up;
        // the still-held original pointer may legitimately transfer once
        // more if the visible target moved under it.
        if self.bridged_drag_live(){
            if let Some(pointer)=self.pointer_seat().get_pointer(){
                let location=pointer.current_location();let hit=crate::drag::pointer_target(self,location);
                self.route_domain_pointer_motion(hit,&MotionEvent{location,serial:SERIAL_COUNTER.next_serial(),time});
            }
        }
        let Some(drag)=self.cross_domain_drag.take()else{return false;};
        let serial=SERIAL_COUNTER.next_serial();
        let mut delivered_target=false;
        if !drag.cancelled{
            if let Some(target)=self.domain_seats.seat(drag.current).and_then(|seat|seat.get_pointer()){
                if crate::drag::pointer_grab_active(&target){
                    let pos=target.current_location();
                    let hit=crate::drag::pointer_target(self,pos).filter(|(surface,_)|object_id(surface).is_some_and(|owner|owner.domain==drag.current));
                    target.motion(self,hit,&MotionEvent{location:pos,serial,time});
                    target.button(self,&ButtonEvent{button,state:ButtonState::Released,serial:SERIAL_COUNTER.next_serial(),time});target.frame(self);delivered_target=true;
                }
            }
        }
        if !delivered_target||drag.origin!=drag.current{
            if let Some(origin)=self.domain_seats.seat(drag.origin).and_then(|seat|seat.get_pointer()){
                if origin.has_pressed_buttons(){origin.button(self,&ButtonEvent{button,state:ButtonState::Released,serial:SERIAL_COUNTER.next_serial(),time});origin.frame(self);}
            }
        }
        self.dnd=None;self.retired_buffers=true;self.refresh_workspace_pointer();true
    }
    /// Device removal/VT suspension is cancellation, never an accepted drop.
    /// Retire the exact original physical stream locally before any unrelated
    /// active pointer processes its own lost buttons.
    pub(crate) fn retire_lost_bridged_button(&mut self,button:u32,time:u32)->bool{
        let Some(drag)=self.cross_domain_drag.as_ref()else{return false;};
        if drag.button!=button{return false;}
        let current=drag.current;
        if let Some(pointer)=self.domain_seats.seat(current).and_then(|seat|seat.get_pointer()){
            crate::drag::cancel_pointer_dnd(self,&pointer,SERIAL_COUNTER.next_serial(),time);
        }
        self.mark_bridged_drag_cancelled();self.finish_bridged_drag_release(button,time)
    }

    pub(crate) fn cancel_bridged_extra_press(&mut self,device:&str,button:u32,time:u32)->bool{
        let Some(drag)=self.cross_domain_drag.as_ref()else{return false;};
        if button==drag.button{return false;}
        let current=drag.current;
        self.wire_pointer_buttons.suppress_press(device.to_owned(),button);
        if let Some(pointer)=self.domain_seats.seat(current).and_then(|seat|seat.get_pointer()){
            crate::drag::cancel_pointer_dnd(self,&pointer,SERIAL_COUNTER.next_serial(),time);
        }
        self.mark_bridged_drag_cancelled();true
    }

    /// Dead source/target domain cancels its real operation. The origin
    /// ledger may already retire its held press; only then discard the bridge
    /// entirely, otherwise preserve its exact release-only drain.
    pub(crate) fn retire_bridged_drag_domain(&mut self,domain:DomainId){
        let Some(drag)=self.cross_domain_drag.as_ref()else{return;};
        if drag.origin!=domain&&drag.current!=domain{return;}
        let origin=drag.origin;let current=drag.current;
        if let Some(pointer)=self.domain_seats.seat(current).and_then(|seat|seat.get_pointer()){
            crate::drag::cancel_pointer_dnd(self,&pointer,SERIAL_COUNTER.next_serial(),self.start_time.elapsed().as_millis() as u32);
        }
        if origin==domain{self.cross_domain_drag=None;}else{self.mark_bridged_drag_cancelled();}
    }
}
