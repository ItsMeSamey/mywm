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
        &mut self.lock_manager
    }
    fn lock(&mut self, confirmation: SessionLocker) {
        if self.locked || !self.external_lock_owner.claim(confirmation.ext_session_lock().clone()) {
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
        if let Some(root) = self.dismiss_tracked_popup_grab(None) { self.prelock_focus = Some(root); }
        self.lock_confirmation = Some(confirmation);
        self.menu = None;
        self.revert_display();
        self.settings_menu = None;
        self.quick_panel = None;
        self.history_expanded = false;
        self.drag = None;
        self.panel_drag = None;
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
        self.seat
            .get_keyboard()
            .unwrap()
            .set_focus(self, None, SERIAL_COUNTER.next_serial());
        let pointer = self.seat.get_pointer().unwrap();
        pointer.motion(
            self,
            None,
            &smithay::input::pointer::MotionEvent {
                location: pointer.current_location(),
                serial: SERIAL_COUNTER.next_serial(),
                time: 0,
            },
        );
        pointer.frame(self);
    }
    fn is_lock_owner(&self, lock:&ExtSessionLockV1)->bool {
        self.locked && !self.internal_lock && self.external_lock_owner.matches(lock)
    }
    fn lock_destroyed(&mut self, lock:&ExtSessionLockV1){
        // Disconnecting or destroying the accepted lock object is *not*
        // authentication. Keep the locked state; transition to the existing
        // PAM-backed recovery UI without taking another client snapshot.
        if !recover_owner(&mut self.external_lock_owner,lock,self.locked,
            &mut self.internal_lock,&mut self.lock_allow_snapshot){return}
        self.lock_confirmation=None;
        self.lock_surface=None;
        self.lock_pointer=self.seat.get_pointer().unwrap().current_location();
        self.auth_pending=false;
        self.auth_failed=false;
        // External state cannot authorize internal authentication.
        for byte in &mut self.lock_password{unsafe{std::ptr::write_volatile(byte,0);}}
        self.lock_password.clear();
        self.clear_activation_tokens();
        self.clear_lock_client_focus();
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
        self.lock_confirmation = None;
        self.restore_lock_focus();
        self.last_activity = std::time::Instant::now();
    }
    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        if !self.locked || self.internal_lock {
            return;
        }
        if let Some(size) = smithay::output::Output::from_resource(&output)
            .and_then(|o| self.space.output_geometry(&o))
            .map(|r| r.size)
        {
            surface.with_pending_state(|s| s.size = Some((size.w as u32, size.h as u32).into()));
            surface.send_configure();
            self.lock_surface = Some(surface);
        }
    }
}
smithay::delegate_session_lock!(MyWm);

impl MyWm {
    fn clear_lock_client_focus(&mut self){
        let serial=SERIAL_COUNTER.next_serial();
        if let Some(pointer)=self.seat.get_pointer(){
            let time=self.start_time.elapsed().as_millis()as u32;
            if pointer.is_grabbed(){pointer.unset_grab(self,serial,time);}
            pointer.motion(self,None,&smithay::input::pointer::MotionEvent{location:pointer.current_location(),serial,time});
            pointer.frame(self);
        }
        // Pointer-grab cleanup can itself alter keyboard focus; clear it last.
        if let Some(keyboard)=self.seat.get_keyboard(){
            if keyboard.is_grabbed(){keyboard.unset_grab(self);}
            keyboard.set_focus(self,None,serial);
        }
        self.retired_buffers=true;
    }
    pub(crate) fn lock_surface_retired(&mut self,surface:&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface){
        if self.lock_surface.as_ref().is_some_and(|s|s.wl_surface()==surface){
            self.lock_surface=None;
            if self.locked{self.clear_lock_client_focus();}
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
        if let Some(root) = self.dismiss_tracked_popup_grab(None) { self.prelock_focus = Some(root); }
        self.internal_lock = true;
        self.lock_allow_snapshot = true;
        self.lock_pointer = self.seat.get_pointer().unwrap().current_location();
        self.auth_failed = false;
        self.menu = None;
        self.revert_display();
        self.settings_menu = None;
        self.quick_panel = None;
        self.history_expanded = false;
        self.drag = None;
        self.panel_drag = None;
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
        self.seat
            .get_keyboard()
            .unwrap()
            .set_focus(self, None, SERIAL_COUNTER.next_serial());
        let pointer = self.seat.get_pointer().unwrap();
        pointer.motion(
            self,
            None,
            &smithay::input::pointer::MotionEvent {
                location: pointer.current_location(),
                serial: SERIAL_COUNTER.next_serial(),
                time: 0,
            },
        );
        pointer.frame(self);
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

        if !self.locked && self.input_config.idle_lock_seconds != 0
            && self.last_activity.elapsed()
                >= std::time::Duration::from_secs(self.input_config.idle_lock_seconds)
        {
            let activity = self.last_activity;
            self.request_lock();
            self.last_activity = activity;
        }
    }
    pub fn screen_off_due(&self) -> bool {
        self.input_config.idle_screen_off_seconds != 0
            && self.last_activity.elapsed()
                >= std::time::Duration::from_secs(self.input_config.idle_screen_off_seconds)
    }
}

impl MyWm {
    pub fn restore_lock_focus(&mut self) {
        let focus = self.prelock_focus.take().filter(|s| {
            self.space.elements().any(|w| {
                w.toplevel()
                    .is_some_and(|t| t.alive() && t.wl_surface() == s)
            })
        });
        self.seat
            .get_keyboard()
            .unwrap()
            .set_focus(self, focus, SERIAL_COUNTER.next_serial());
    }
}
