use crate::resource_identity::{same_object};
use crate::MyWm;
use smithay::{
    reexports::{
        wayland_server::protocol::wl_output::WlOutput,
        wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
    },
    utils::SERIAL_COUNTER,
    wayland::session_lock::{
        LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
    },
};
/// Resource identities, not client IDs: one client can create two lock
/// objects, and neither a rejected nor a retired object can own the session.
pub(crate) struct LockOwner<T>(Option<T>);
impl<T> Default for LockOwner<T>{fn default()->Self{Self(None)}}
impl<T:PartialEq> LockOwner<T>{
    fn claim(&mut self,owner:T)->bool{
        if self.0.is_some(){return false}
        self.0=Some(owner);true
    }
    fn matches(&self,owner:&T)->bool{self.0.as_ref()==Some(owner)}
    fn retire(&mut self,owner:&T)->bool{
        if !self.matches(owner){return false}
        self.0=None;true
    }
    fn clear(&mut self){self.0=None;}
}

/// A dead owner never unlocks. Retire only the matching resource and route
/// the still-locked session to internal authentication, with no client image.
fn recover_owner<T:PartialEq>(owner:&mut LockOwner<T>,request:&T,locked:bool,
                              internal:&mut bool,allow_snapshot:&mut bool)->bool{
    if !owner.retire(request) || !locked || *internal {return false}
    *internal=true;
    *allow_snapshot=false;
    true
}

#[test]
fn lock_owner_rejects_second_and_retired_objects_even_on_same_client(){
    let mut owner=LockOwner::default();
    assert!(owner.claim((42,1)));
    assert!(!owner.claim((42,2)));
    assert!(!owner.claim((43,1)));
    assert!(owner.matches(&(42,1)));
    assert!(!owner.matches(&(42,2)));
    assert!(!owner.retire(&(42,2)));
    assert!(owner.matches(&(42,1)));
    assert!(owner.retire(&(42,1)));
    assert!(!owner.matches(&(42,1)));
    assert!(!owner.retire(&(42,1)));
    assert!(owner.claim((43,1)));
    assert!(!owner.retire(&(42,1)));
    assert!(owner.matches(&(43,1)));
}

#[test]
fn accepted_owner_disconnect_stays_locked_without_client_snapshot(){
    let mut owner=LockOwner::default();
    assert!(owner.claim(7));
    let locked=true;
    let mut internal=false;
    let mut snapshot=true;
    assert!(!recover_owner(&mut owner,&8,locked,&mut internal,&mut snapshot));
    assert!(!internal && snapshot && locked);
    assert!(recover_owner(&mut owner,&7,locked,&mut internal,&mut snapshot));
    assert!(internal && !snapshot && locked);
    assert!(!recover_owner(&mut owner,&7,locked,&mut internal,&mut snapshot));
    // Ordinary authenticated unlock cleared the owner already.
    owner.clear();
    assert!(!recover_owner(&mut owner,&7,false,&mut internal,&mut snapshot));
}

impl SessionLockHandler for MyWm {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.protocols_mut().lock_manager
    }
    fn lock(&mut self, confirmation: SessionLocker) {
        let Some(owner)=crate::session_domain::ScopedResource::new(confirmation.ext_session_lock().clone()) else {return;};
        if self.locked || !self.external_lock_owner.claim(owner) {
            return;
        }
        self.lock_allow_snapshot=false;
        self.prelock_focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        self.swipe = Default::default();
        self.clear_activation_tokens();
        self.type_pending = false;
        self.held_control = None;
        self.cancel_text_repeat();
        self.dialog_query.clear();
        self.dnd = None;
        self.locked = true;
        self.fence_clipboard_lock();
        self.clipboard_focus(None);
        self.share.suspend();
        if let Some(root) = self.dismiss_tracked_popup_grab(None) { self.prelock_focus = Some(root); }
        self.lock_confirmation = Some(confirmation);
        self.menu = None;
        self.revert_display();
        self.settings_menu = None;
        self.quick_panel = None;
        self.history_expanded = false;
        self.drag = None;
        self.cancel_panel_drag();
        self.wireless_menu = None;
        self.logout_confirm = false;
        self.timer_menu = None;
        self.clipboard_menu = None;
        self.notice_history = false;
        self.selecting = false;
        self.frozen = None;
        self.screenshot = false;
        self.full_shots = 0;
        self.ipc_capture = None;
        self.ipc_capture_inflight = false;
        self.ipc_capture_next += 1;
        self.ipc_capture_result = None;
        self.pending_frame = None;
        self.capture_flash = None;
        self.selection_drag = None;
        self.capture_region = None;
        self.osd = None;
        // Lock hides all previously visible compositor chrome. Release its
        // raster owners at the transition, not on every lock redraw.
        self.retired_buffers |= crate::render::retire_ui_rasters();
        self.clear_client_input_focus();
    }
    fn is_lock_owner(&self, lock:&ExtSessionLockV1)->bool {
        self.locked && !self.internal_lock && crate::session_domain::ScopedResource::new(lock.clone()).is_some_and(|owner|self.external_lock_owner.matches(&owner))
    }
    fn lock_destroyed(&mut self, lock:&ExtSessionLockV1){
        // Disconnecting or destroying the accepted lock object is *not*
        // authentication. Keep the locked state; transition to the existing
        // PAM-backed recovery UI without taking another client snapshot.
        let Some(owner)=crate::session_domain::ScopedResource::new(lock.clone()) else {return;};
        if !recover_owner(&mut self.external_lock_owner,&owner,self.locked,
            &mut self.internal_lock,&mut self.lock_allow_snapshot){return}
        self.lock_confirmation=None;
        self.lock_surface=None;
        self.lock_surface_output=None;
        self.lock_pointer=self.pointer_seat().get_pointer().unwrap().current_location();
        self.auth_pending=false;
        self.auth_failed=false;
        // External state cannot authorize internal authentication.
        for byte in &mut self.lock_password{unsafe{std::ptr::write_volatile(byte,0);}}
        self.lock_password.clear();
        self.clear_activation_tokens();
        self.clear_client_input_focus();
    }
    fn lock_surface_destroyed(&mut self,surface:LockSurface){
        self.lock_surface_retired(surface.wl_surface());
    }
    fn unlock(&mut self) {
        if self.internal_lock {
            return;
        }
        self.cancel_text_repeat();
        self.external_lock_owner.clear();
        self.lock_allow_snapshot=false;
        self.locked = false;
        self.lock_surface = None;
        self.lock_surface_output = None;
        self.lock_confirmation = None;
        self.restore_lock_focus();
        self.last_activity = std::time::Instant::now();
    }
    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        if !self.locked || self.internal_lock {
            return;
        }
        let Some(advertised)=smithay::output::Output::from_resource(&output) else{return;};
        let output=if self.isolation_enabled(){
            use crate::session_domain::{object_id,DomainId};
            let (Some(owner),Some(output_owner))=(object_id(surface.wl_surface()),object_id(&output)) else{return;};
            if owner.domain!=output_owner.domain{return;}
            if owner.domain==DomainId::INITIAL{advertised}else{
                let Some(master)=self.domain_outputs.master(owner.domain,&advertised)else{return;};master.clone()
            }
        }else{advertised};
        if self.space.output_geometry(&output).is_none(){return}
        self.lock_surface=Some(surface);
        self.lock_surface_output=Some(output.clone());
        self.reconfigure_lock_surface(&output);
    }
}
smithay::delegate_session_lock!(MyWm);

/// ext-session-lock requires a real nonzero logical output size. A
/// temporarily invalid mode cannot be converted into a huge unsigned configure.
fn lock_configure_size(w:i32,h:i32)->Option<(u32,u32)>{
    if w<=0 || h<=0{return None}
    Some((u32::try_from(w).ok()?,u32::try_from(h).ok()?))
}
#[test]
fn external_lock_configure_uses_exact_positive_logical_size(){
    for (w,h) in [(1,1),(1,32768),(32768,1),(24,16),(7680,4320),(i32::MAX,1)]{
        assert_eq!(lock_configure_size(w,h),Some((w as u32,h as u32)));
    }
    for (w,h) in [(0,1),(1,0),(-1,480),(640,-1),(i32::MIN,i32::MAX)]{
        assert_eq!(lock_configure_size(w,h),None);
    }
}

impl MyWm {
    /// Reconfigure only the accepted external lock surface attached to the
    /// changed output. Smithay compares against the previous pending/acked
    /// state, so identical size notifications do not enqueue configure serials.
    pub(crate) fn reconfigure_lock_surface(&self, output:&smithay::output::Output){
        if !self.locked || self.internal_lock || self.lock_surface_output.as_ref()!=Some(output){return}
        let Some(surface)=self.lock_surface.as_ref().filter(|s|s.alive())else{return;};
        let Some(rect)=self.space.output_geometry(output)else{return;};
        let Some(size)=lock_configure_size(rect.size.w,rect.size.h)else{return;};
        self.update_surface_scale(surface.wl_surface());
        surface.with_pending_state(|s|s.size=Some(size.into()));
        surface.send_configure();
    }
    /// End real seat input before hiding the outgoing workspace. In
    /// particular an implicit click/DnD grab could otherwise keep delivering
    /// motion, scroll and button events to a now invisible client.
    /// Remembering logical workspace focus is the caller's responsibility.
    pub(crate) fn prepare_window_departure(&mut self) {
        self.prepare_workspace_switch(None, false, false);
    }
    pub(crate) fn prepare_workspace_switch(&mut self, destination: Option<usize>,
        carry_file: bool, carry_window: bool) {
        // A bank boundary revokes all outstanding activation capabilities.
        // Only an explicitly carried live file/window drag is exceptional;
        // all ordinary held clicks and non-user transfers retire as before.
        if destination.is_some_and(|index| mywm::policy::WorkspaceBank::of(index)
            != mywm::policy::WorkspaceBank::of(self.active_workspace)) {
            self.clear_activation_tokens();
        }
        self.keyboard_drag=None;
        self.type_pending = false;
        self.cancel_text_repeat();
        if !carry_window { self.drag = None; }
        self.cancel_panel_drag();
        if destination.is_some()&&((!carry_file&&self.park_isolated_workspace_focus())||(carry_file&&self.park_isolated_dnd_keyboard())){return;}
        if self.isolation_enabled(){self.isolated_focus.forget_active();}
        self.dismiss_tracked_popup_grab(None);
        // A cancelled resize must never leave its root waiting for a final
        // geometry commit after it is hidden. The grab's unset hook clears
        // the actual xdg resizing state.
        let resizing = self.pointer_seat().get_pointer().and_then(|pointer| {
            pointer.with_grab(|_, grab| {
                grab.downcast_ref::<crate::grabs::ResizeSurfaceGrab>()
                    .map(|g| g.window().clone())
            }).flatten()
        });
        if let Some(window) = resizing {
            self.cancel_window_grabs(&window);
        }
        // A held click belongs to the departing workspace. Unsetting
        // ClickGrab alone would deliver its release to the new focus.
        if let Some(pointer) = self.pointer_seat().get_pointer() {
            let click = pointer.with_grab(|_, grab|
                grab.downcast_ref::<smithay::input::pointer::ClickGrab<MyWm>>().is_some()
            ).unwrap_or(false);
            if click {
                if let Some(start) = pointer.grab_start_data() {
                    let time = self.start_time.elapsed().as_millis() as u32;
                    crate::drag::cancel_hidden_pointer_grab(
                        self, &pointer, start, SERIAL_COUNTER.next_serial(), time,
                    );
                }
            }
        }
        self.clear_client_input_focus_preserving_drag(carry_file);
        if !carry_file || !self.pointer_seat().get_pointer().is_some_and(|p| crate::drag::live_client_pointer_dnd(&p)||self.bridged_drag_live()) {
            self.dnd = None;
        }
    }

    fn clear_client_input_focus(&mut self){
        if self.locked{self.revoke_isolated_lock_focus();}
        self.clear_client_input_focus_preserving_drag(false);
    }
    fn clear_client_input_focus_preserving_drag(&mut self, carry_file:bool){
        self.cancel_client_gesture();
        let serial=SERIAL_COUNTER.next_serial();
        if let Some(pointer)=self.pointer_seat().get_pointer(){
            let time=self.start_time.elapsed().as_millis()as u32;
            let event=smithay::input::pointer::MotionEvent{location:pointer.current_location(),serial,time};
            // Cancel DnD without committing its target, and preserve an
            // existing release drain across lock/workspace transitions.
            // It has no client focus, but Smithay still needs the release.
            let keep = carry_file && (crate::drag::live_client_pointer_dnd(&pointer)||self.bridged_drag_live());
            if !keep && !crate::drag::cancel_pointer_dnd(self,&pointer,serial,time)
                && pointer.is_grabbed() && !crate::drag::cancel_drain_active(&pointer) {
                pointer.unset_grab(self,serial,time);
            }
            // The carried DnD leaves its actual old target before the new
            // workspace maps. No drop or acceptance is manufactured.
            pointer.motion(self,None,&event);
            pointer.frame(self);
        }
        // Pointer-grab cleanup can itself alter keyboard focus; clear it last.
        if let Some(keyboard)=self.seat.get_keyboard(){
            if keyboard.is_grabbed(){keyboard.unset_grab(self);}
            keyboard.set_focus(self,None,serial);
            if self.locked{
                // Leave already ends repetition on old clients. Do not
                // advertise their still-held keys to a credential surface.
                self.retire_unfocused_auth_keys(self.domain_seats.active_domain());
            }
        }
        self.retired_buffers=true;
    }
    pub(crate) fn lock_surface_retired(&mut self,surface:&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface){
        if self.lock_surface.as_ref().is_some_and(|s|crate::session_domain::same_object(s.wl_surface(),surface)){
            self.lock_surface=None;
            self.lock_surface_output=None;
            if self.locked{self.clear_client_input_focus();}
        }
    }
    pub fn request_lock(&mut self) {
        if self.locked {
            return;
        }
        self.prelock_focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        self.swipe = Default::default();
        self.clear_activation_tokens();
        self.type_pending = false;
        self.held_control = None;
        self.cancel_text_repeat();
        self.dialog_query.clear();
        self.dnd = None;
        self.locked = true;
        self.fence_clipboard_lock();
        self.clipboard_focus(None);
        self.share.suspend();
        if let Some(root) = self.dismiss_tracked_popup_grab(None) { self.prelock_focus = Some(root); }
        self.internal_lock = true;
        self.lock_allow_snapshot = true;
        self.lock_pointer = self.pointer_seat().get_pointer().unwrap().current_location();
        self.auth_failed = false;
        self.menu = None;
        self.revert_display();
        self.settings_menu = None;
        self.quick_panel = None;
        self.history_expanded = false;
        self.drag = None;
        self.cancel_panel_drag();
        self.wireless_menu = None;
        self.logout_confirm = false;
        self.timer_menu = None;
        self.clipboard_menu = None;
        self.notice_history = false;
        self.selecting = false;
        self.frozen = None;
        self.screenshot = false;
        self.full_shots = 0;
        self.ipc_capture = None;
        self.ipc_capture_inflight = false;
        self.ipc_capture_next += 1;
        self.ipc_capture_result = None;
        self.pending_frame = None;
        self.capture_flash = None;
        self.selection_drag = None;
        self.capture_region = None;
        self.osd = None;
        // Lock hides all previously visible compositor chrome. Release its
        // raster owners at the transition, not on every lock redraw.
        self.retired_buffers |= crate::render::retire_ui_rasters();
        self.clear_client_input_focus();
        self.last_activity = std::time::Instant::now();
    }
    pub fn check_idle(&mut self) {
        let (due, next) = if self.timers.is_empty() {
            (0, &self.timers[..])
        } else {
            crate::panel::due_timers(&self.timers, crate::panel::epoch())
        };
        if due > 0 && crate::panel::save_timers(next).is_ok() {
            self.timers.drain(..due);
            if let Some(n) = &self.notices {
                let _ = n.post(
                    "Alarm / timer finished",
                    &format!("{due} scheduled alert(s) due."),
                );
            }
            let _ = self.spawn_client(
                std::process::Command::new("canberra-gtk-play").args(["-i", "alarm-clock-elapsed"]),
            );
        }

        if !self.locked && !self.idle_inhibited() && self.input_config.idle_lock_seconds != 0
            && self.last_activity.elapsed()
                >= std::time::Duration::from_secs(self.input_config.idle_lock_seconds)
        {
            let activity = self.last_activity;
            self.request_lock();
            self.last_activity = activity;
        }
    }
    pub fn screen_off_due(&self) -> bool {
        !self.idle_inhibited() && self.input_config.idle_screen_off_seconds != 0
            && self.last_activity.elapsed()
                >= std::time::Duration::from_secs(self.input_config.idle_screen_off_seconds)
    }
}

impl MyWm {
    pub fn restore_lock_focus(&mut self) {
        let focus = self.prelock_focus.take().filter(|s| {
            self.space.elements().any(|w| {
                w.toplevel()
                    .is_some_and(|t| t.alive() && same_object(t.wl_surface(),s))
            })
        });
        let keyboard=self.seat.get_keyboard().unwrap();
        // An external lock can be genuinely focused. End its client
        // stream before restoring the ordinary workspace; held auth keys
        // remain physically tracked and their eventual release stays local.
        keyboard.set_focus(self,None,SERIAL_COUNTER.next_serial());
        self.retire_unfocused_auth_keys(self.domain_seats.active_domain());
        let serial=SERIAL_COUNTER.next_serial();
        if self.select_isolated_keyboard_focus(focus.as_ref(),serial){
            self.seat.get_keyboard().unwrap().set_focus(self,focus,serial);
        }
    }
}
