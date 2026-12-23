use crate::MyWm;
use smithay::{
    reexports::wayland_server::protocol::wl_output::WlOutput,
    utils::SERIAL_COUNTER,
    wayland::session_lock::{
        LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
    },
};
impl SessionLockHandler for MyWm {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.lock_manager
    }
    fn lock(&mut self, confirmation: SessionLocker) {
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
    fn unlock(&mut self) {
        if self.internal_lock {
            return;
        }
        self.cancel_text_repeat();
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
