//! Real independent logical focus handoff. Only the visible bank's policy
//! selects physical keyboard input; retaining another bank's focus does not
//! retain clipboard/IME access or route fresh hardware events there.
use crate::{MyWm,domain_focus::{Bank,Owner},session_domain::{DomainId,object_id},resource_identity::ScopedResource};
use smithay::{input::Seat,reexports::wayland_server::{Resource,protocol::wl_surface::WlSurface},
    utils::{Serial,SERIAL_COUNTER},wayland::{input_method::InputMethodSeat,text_input::TextInputSeat,selection::{data_device::set_data_device_focus,primary_selection::set_primary_focus}}};

impl MyWm {
    fn current_focus_bank(&self)->Option<Bank>{match mywm::policy::WorkspaceBank::of(self.active_workspace)?{
        mywm::policy::WorkspaceBank::Normal=>Some(Bank::Normal),mywm::policy::WorkspaceBank::Special=>Some(Bank::Special),
    }}
    /// Genuine bank switches may preserve an ordinary focus or popup stack
    /// only when there is no held ordinary click, DnD, resize or unrelated
    /// grab. Those streams have explicit cancellation/transfer policies.
    pub(crate) fn park_isolated_bank_focus(&mut self)->bool{
        if !self.isolation_enabled(){return false;}
        let pointer=self.pointer_seat().get_pointer();
        if pointer.as_ref().is_some_and(|p|p.has_pressed_buttons()||p.is_grabbed()&&!self.active_popup_grab.as_ref().is_some_and(|g|g.owns_pointer_grab(p))){return false;}
        if self.grab_owns_focus()&&!self.seat.get_keyboard().is_some_and(|k|self.active_popup_grab.as_ref().is_some_and(|g|g.owns_keyboard_grab(&k))){return false;}
        self.cancel_client_gesture();
        let seat=self.seat.clone();self.revoke_domain_noncore(&seat);
        self.domain_seats.park_pointer();
        true
    }
    /// A genuine carried DnD owns the pointer stream, not ordinary keyboard
    /// focus. Preserve the departing independent keyboard owner while the
    /// real target offer leaves; transfer is driven by the next actual hit.
    pub(crate) fn park_isolated_dnd_keyboard(&mut self)->bool{
        if !self.isolation_enabled()||self.grab_owns_focus(){return false;}
        let Some(pointer)=self.pointer_seat().get_pointer()else{return false;};
        if !crate::drag::live_client_pointer_dnd(&pointer)&&!self.bridged_drag_live(){return false;}
        self.cancel_client_gesture();let seat=self.seat.clone();self.revoke_domain_noncore(&seat);
        pointer.motion(self,None,&smithay::input::pointer::MotionEvent{location:pointer.current_location(),serial:SERIAL_COUNTER.next_serial(),time:self.start_time.elapsed().as_millis() as u32});pointer.frame(self);true
    }
    fn revoke_domain_noncore(&mut self,seat:&Seat<Self>){
        use crate::domain_seats::DomainSeats;
        let Some(domain)=DomainSeats::owner(seat)else{return;};
        if let Some(dh)=self.domain_displays.handle(domain).cloned(){
            set_data_device_focus(&dh,seat,None);set_primary_focus(&dh,seat,None);
        }
        if domain==self.domain_seats.active_domain(){self.clipboard_focus(None);}
        let text=seat.text_input().clone();
        seat.input_method().clone().suspend_for_compositor(self,seat);
        if text.focus().is_some(){text.leave();text.set_focus(None);}
    }
    fn restore_active_domain_noncore(&mut self,target:Option<&WlSurface>){
        let seat=self.seat.clone();let domain=self.domain_seats.active_domain();
        let focus=seat.get_keyboard().and_then(|k|k.current_focus())
            .filter(|actual|target.is_some_and(|target|crate::resource_identity::same_object(actual,target)
                ||self.current_popup_keyboard_root().is_some_and(|root|crate::resource_identity::same_object(&root,target))));
        // Do not regrant a retained same-domain root that is hidden or not
        // the newly selected target. The real keyboard transfer will grant
        // the correct active recipient in its ordinary callback.
        let client=focus.as_ref().and_then(Resource::client).filter(|c|crate::session_domain::client_id(c).is_some_and(|id|id.domain==domain));
        if !self.locked{
            self.sync_domain_selection();
            self.clipboard_focus(client.as_ref());
            if let Some(dh)=self.domain_displays.handle(domain).cloned(){set_data_device_focus(&dh,&seat,client.clone());set_primary_focus(&dh,&seat,client);}
            if let Some(surface)=focus.filter(|s|self.ime_focus_allowed(s)){
                let text=seat.text_input();if !crate::resource_identity::same_optional(text.focus().as_ref(),Some(&surface)){text.set_focus(Some(surface));text.enter();}
            }
        }
    }
    /// Retire an actual old root on the given seat, including its saved
    /// popup grab if this is a genuine same-bank/same-connection focus loss.
    /// No ordinary pointer/keyboard press is sent to another domain.
    fn retire_domain_core_focus(&mut self,domain:DomainId,serial:Serial){
        let Some(seat)=self.domain_seats.seat(domain).cloned()else{return;};
        let active=domain==self.domain_seats.active_domain();
        let grab=if active{self.active_popup_grab.take()}else{self.domain_seats.take_popup(domain)};
        if let Some(mut grab)=grab{
            grab.ungrab(smithay::desktop::PopupUngrabStrategy::All);
            if let Some(k)=seat.get_keyboard().filter(|k|grab.owns_keyboard_grab(k)){k.unset_grab(self);}
            if let Some(p)=seat.get_pointer().filter(|p|grab.owns_pointer_grab(p)){
                // A parked popup cannot have a held button; an active
                // popup with a held stream uses the existing drain path.
                if !p.has_pressed_buttons(){p.unset_grab(self,serial,self.start_time.elapsed().as_millis() as u32);}
            }
        }
        if let Some(k)=seat.get_keyboard(){k.set_focus(self,None,serial);}
        self.revoke_domain_noncore(&seat);
    }
    /// Authentication has already removed the client's real focus. Retire
    /// its exact logical presses, not the independent physical XKB state.
    /// A later hardware release must not reach the credential/new editor.
    pub(crate) fn retire_unfocused_auth_keys(&mut self,domain:DomainId){
        let Some(keyboard)=self.domain_seats.seat(domain).and_then(|seat|seat.get_keyboard())else{return;};
        if keyboard.current_focus().is_some(){return;}
        keyboard.forget_unfocused_client_keys();
        if self.physical_keyboard_seat.as_ref().is_some_and(|seat|seat.get_keyboard().is_some()){
            for mapped in self.forwarded_keys.retire_domain(domain){
                // Update XKB only; no wire event or grab forwarding occurs.
                keyboard.input_intercept(self,mapped.into(),smithay::backend::input::KeyState::Released,|_,_,_|());
            }
        }else{
            // The legacy logical keyboard IS the physical interpreter.
            // Preserve its actual held modifier until hardware release.
            self.forwarded_keys.clear();
        }
    }

    /// Authentication is a genuine global input barrier, unlike a bank
    /// switch. Hidden editors/popups must lose actual focus and held keys.
    pub(crate) fn revoke_isolated_lock_focus(&mut self){
        self.keyboard_drag=None;
        if !self.isolation_enabled(){return;}
        self.isolated_focus.clear();
        self.mark_bridged_drag_cancelled();
        let active=self.domain_seats.active_domain();
        let pointer_owner=self.domain_seats.pointer_domain();
        let domains:Vec<_>=self.domain_seats.domains().collect();
        let serial=SERIAL_COUNTER.next_serial();let time=self.start_time.elapsed().as_millis() as u32;
        for domain in domains{
            let Some(seat)=self.domain_seats.seat(domain).cloned()else{continue;};
            // Ordinary active pointer/grab cleanup below owns its release
            // drain. Other hidden seats cannot retain a credential stream.
            if domain!=active {
                self.retire_domain_core_focus(domain,serial);
                if let Some(k)=seat.get_keyboard(){if k.is_grabbed(){k.unset_grab(self);}k.set_focus(self,None,serial);}
                self.retire_unfocused_auth_keys(domain);
            }
            if domain!=pointer_owner {
                if let Some(p)=seat.get_pointer(){
                    if p.is_grabbed()&&!crate::drag::cancel_drain_active(&p){p.unset_grab(self,serial,time);}
                    p.motion(self,None,&smithay::input::pointer::MotionEvent{location:p.current_location(),serial,time});p.frame(self);
                }
            }
        }
    }
    /// External lock resources may have their own actual logical seat.
    /// Never forward authentication keys through the previous editor seat.
    pub(crate) fn activate_isolated_lock_surface(&mut self,surface:Option<&WlSurface>)->bool{
        if !self.isolation_enabled(){return true;}
        let wanted=match surface{Some(s)=>{let Some(id)=object_id(s)else{return false;};id.domain},None=>DomainId::INITIAL};
        if wanted==self.domain_seats.active_domain(){return true;}
        let old_domain=self.domain_seats.active_domain();
        let old=self.seat.clone();let serial=SERIAL_COUNTER.next_serial();
        if let Some(k)=old.get_keyboard(){if k.is_grabbed(){k.unset_grab(self);}k.set_focus(self,None,serial);}
        self.retire_unfocused_auth_keys(old_domain);self.revoke_domain_noncore(&old);
        let Some(seat)=self.domain_seats.activate(wanted)else{return false;};self.seat=seat;self.route_ime_provider(wanted);true
    }
    /// Last backend client has already died. Retire its real streams and
    /// exact local held owners before selecting a replacement domain. A
    /// later physical release for its dead pointer press is swallowed by
    /// the wire ledger, not forwarded to a newly active client.
    pub(crate) fn retire_dead_domain_focus(&mut self,domain:DomainId){
        let Some(seat)=self.domain_seats.seat(domain).cloned()else{return;};
        self.cancel_keyboard_drag_domain(domain);
        self.isolated_focus.retire_domain(domain);
        self.retire_domain_selection(domain);
        self.retire_bridged_drag_domain(domain);
        let serial=SERIAL_COUNTER.next_serial();let time=self.start_time.elapsed().as_millis() as u32;
        self.retire_domain_core_focus(domain,serial);
        if let Some(k)=seat.get_keyboard(){
            if k.is_grabbed(){k.unset_grab(self);}
            k.set_focus(self,None,serial);k.forget_unfocused_client_keys();
        }
        self.forwarded_keys.retire_domain(domain);
        let mut buttons=self.wire_pointer_buttons.retire_domain(domain);
        if self.domain_seats.pointer_domain()==domain {buttons.extend(self.popup_handoff_retire_active_domain());buttons.sort_unstable();buttons.dedup();}
        if let Some(pointer)=seat.get_pointer(){
            let location=pointer.current_location();
            let event=smithay::input::pointer::MotionEvent{location,serial,time};
            crate::drag::cancel_pointer_dnd(self,&pointer,serial,time);
            if pointer.is_grabbed()&&!crate::drag::cancel_drain_active(&pointer){pointer.unset_grab(self,serial,time);}
            pointer.motion(self,None,&event);pointer.frame(self);
            // Actual source is disconnected. Retire Smithay's old logical
            // button state locally; these edges can never reach a new client.
            for button in buttons{pointer.button(self,&smithay::input::pointer::ButtonEvent{button,state:smithay::backend::input::ButtonState::Released,serial:SERIAL_COUNTER.next_serial(),time});}
            if pointer.is_grabbed(){pointer.unset_grab(self,serial,time);}
            if self.domain_seats.pointer_domain()==domain{
                self.activate_domain_pointer(DomainId::INITIAL);
                self.route_domain_pointer_motion(self.surface_under(location),&event);
            }
        }
        if self.domain_seats.active_domain()==domain{
            if self.locked{self.activate_isolated_lock_surface(None);return;}
            let replacement=self.replacement_focus(None);
            let restored=replacement.as_ref().is_some_and(|window|self.focus_client(window,SERIAL_COUNTER.next_serial(),true));
            if !restored{self.select_isolated_keyboard_focus(None,SERIAL_COUNTER.next_serial());}
        }
    }

    pub(crate) fn select_isolated_keyboard_focus(&mut self,surface:Option<&WlSurface>,serial:Serial)->bool{
        if !self.isolation_enabled(){return true;}
        let Some(bank)=self.current_focus_bank()else{return false;};
        let target=match surface{
            Some(s)=>{let Some(id)=object_id(s)else{return false;};let Some(surface)=ScopedResource::new(s.clone())else{return false;};Some(Owner{domain:id.domain,surface})},
            None=>None,
        };
        let wanted=target.as_ref().map(|owner|owner.domain).unwrap_or(DomainId::INITIAL);
        if self.domain_seats.seat(wanted).is_none(){return false;}
        let old=self.domain_seats.active_domain();
        // Same visible-bank keyboard selection obeys existing real-grab
        // policy. A parked other-bank popup is not the new bank's grab.
        if old!=wanted&&self.isolated_focus.active_bank()==bank&&self.grab_owns_focus(){
            if self.current_popup_keyboard_root().is_none(){return false;}
            // Existing active popup dismissal handles any actual held stream.
            self.dismiss_tracked_popup_grab(None);
            if self.grab_owns_focus(){return false;}
        }
        let transition=self.isolated_focus.select(bank,target);
        for owner in transition.leave.into_iter().flatten(){
            // Normal focus_client below performs same-seat leave/reentry
            // and popup semantics when the current seat is itself the target.
            if owner.domain!=wanted||old!=wanted{self.retire_domain_core_focus(owner.domain,serial);}
        }
        if wanted!=old{
            self.cancel_keyboard_drag_domain(old);
            let seat=self.seat.clone();self.revoke_domain_noncore(&seat);
            self.domain_seats.save_popup(old,self.active_popup_grab.take());
            let Some(seat)=self.domain_seats.activate(wanted)else{return false;};self.seat=seat;
            self.route_ime_provider(wanted);
            self.active_popup_grab=self.domain_seats.take_popup(wanted);
            // A hidden popup may have voluntarily destroyed itself. Never
            // keep a dead grab or manufacture a replacement popup.
            if self.active_popup_grab.as_ref().is_some_and(|g|g.has_ended()){self.dismiss_tracked_popup_grab(None);}
            self.restore_active_domain_noncore(surface);
        }
        true
    }
}
