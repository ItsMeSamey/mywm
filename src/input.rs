use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Device, Event, GestureBeginEvent,
        GestureEndEvent, GestureSwipeUpdateEvent, InputBackend, InputEvent, KeyboardKeyEvent,
        PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    input::{
        keyboard::FilterResult,
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::SERIAL_COUNTER,
};

use crate::state::MyWm;

impl MyWm {
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        self.last_activity = std::time::Instant::now();
        match &event {
            InputEvent::Keyboard { event, .. }
                if event.state() == smithay::backend::input::KeyState::Pressed =>
            {
                self.cursor_activity = None
            }
            InputEvent::PointerMotion { .. }
            | InputEvent::PointerMotionAbsolute { .. }
            | InputEvent::PointerButton { .. }
            | InputEvent::PointerAxis { .. } => self.cursor_activity = Some(self.last_activity),
            _ => {}
        }
        if self.locked {
            if self.internal_lock && !matches!(&event, InputEvent::Keyboard { .. }) {
                // Keep lock movement local. Never dispatch it to a client or a pre-lock grab.
                let Some(g) = self
                    .space
                    .outputs()
                    .next()
                    .and_then(|o| self.space.output_geometry(o))
                else {
                    return;
                };
                let pos = match &event {
                    InputEvent::PointerMotion { event, .. } => self.lock_pointer + event.delta(),
                    InputEvent::PointerMotionAbsolute { event, .. } => {
                        event.position_transformed(g.size) + g.loc.to_f64()
                    }
                    _ => return,
                };
                self.lock_pointer = (
                    pos.x.clamp(g.loc.x as f64, (g.loc.x + g.size.w - 1) as f64),
                    pos.y.clamp(g.loc.y as f64, (g.loc.y + g.size.h - 1) as f64),
                )
                    .into();
                return;
            }
            if let InputEvent::Keyboard { event, .. } = event {
                let keyboard = self.seat.get_keyboard().unwrap();
                if self.internal_lock {
                    let key = keyboard.input::<u32, _>(
                        self,
                        my_wm::remap::keycode(event.device().usb_id(), event.key_code().raw())
                            .into(),
                        event.state(),
                        SERIAL_COUNTER.next_serial(),
                        event.time_msec(),
                        |_, _, key| FilterResult::Intercept(key.modified_sym().raw()),
                    );
                    if event.state() == smithay::backend::input::KeyState::Pressed
                        && !self.auth_pending
                    {
                        match key {
                            Some(0xff0d) => {
                                self.auth_pending = true;
                                self.auth_failed = false;
                                let password = std::mem::take(&mut self.lock_password);
                                let tx = self.auth_tx.clone();
                                std::thread::spawn(move || {
                                    let _ = tx.send(crate::auth::authenticate(password));
                                });
                            }
                            Some(0xff08) => {
                                while let Some(last) = self.lock_password.last_mut() {
                                    let continuation = *last & 0xc0 == 0x80;
                                    unsafe {
                                        std::ptr::write_volatile(last, 0);
                                    }
                                    self.lock_password.pop();
                                    if !continuation {
                                        break;
                                    }
                                }
                            }
                            Some(0xff1b) => {
                                for b in &mut self.lock_password {
                                    unsafe {
                                        std::ptr::write_volatile(b, 0);
                                    }
                                }
                                self.lock_password.clear();
                            }
                            Some(k) if self.lock_password.len() < 1020 => {
                                let cp = smithay::input::keyboard::xkb::keysym_to_utf32(k.into());
                                if let Some(c) = char::from_u32(cp).filter(|c| !c.is_control()) {
                                    let mut buf = [0; 4];
                                    self.lock_password
                                        .extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                                }
                            }
                            _ => {}
                        }
                    }
                    return;
                }
                let focus = self
                    .lock_surface
                    .as_ref()
                    .filter(|s| s.alive())
                    .map(|s| s.wl_surface().clone());
                keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
                keyboard.input::<(), _>(
                    self,
                    my_wm::remap::keycode(event.device().usb_id(), event.key_code().raw()).into(),
                    event.state(),
                    SERIAL_COUNTER.next_serial(),
                    event.time_msec(),
                    |_, _, _| FilterResult::Forward,
                );
            }
            return;
        }
        match event {
            InputEvent::Keyboard { event, .. } => {
                let raw = event.key_code().raw();
                if event.state() == smithay::backend::input::KeyState::Released
                    && self.held_control.is_some_and(|(key, _, _, _)| key == raw)
                {
                    // Stop the repeat timer, preserving the last requested value.
                    self.held_control = None;
                }
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time_msec(&event);

                let mapped = my_wm::remap::keycode(event.device().usb_id(), raw);
                let shortcut = self.seat.get_keyboard().unwrap().input::<u32, _>(
                    self,
                    mapped.into(),
                    event.state(),
                    serial,
                    time,
                    |state, modifiers, key| {
                        if state.type_pending && modifiers.logo {
                            return FilterResult::Intercept(0);
                        }
                        // XKB inet maps F13/F14 to Tools and Launch5 on this layout.
                        let sym = if mapped == 191 {
                            0xffca
                        } else if mapped == 192 {
                            0xffcb
                        } else if modifiers.logo && state.menu.is_none() {
                            key.raw_syms()
                                .first()
                                .map(|s| s.raw())
                                .unwrap_or(key.modified_sym().raw())
                        } else {
                            key.modified_sym().raw()
                        };
                        if matches!(
                            sym,
                            0x1008ff02
                                | 0x1008ff03
                                | 0x1008ff11
                                | 0x1008ff12
                                | 0x1008ff13
                                | 0x10081192
                                | 0x10081193
                                | 0xffca
                                | 0xffcb
                        ) || sym == 0xff61
                            || sym == 0xffc3
                            || state.selecting
                            || state.menu.is_some()
                            || state.settings_menu.is_some()
                            || state.quick_panel.is_some()
                            || state.wireless_menu.is_some()
                            || state.logout_confirm
                            || state.timer_menu.is_some()
                            || state.notice_history
                            || state.clipboard_menu.is_some()
                            || (modifiers.logo
                                && ((0x30..=0x39).contains(&sym)
                                    || sym == 0x67
                                    || sym == 0x63
                                    || sym == 0x61
                                    || sym == 0x6e
                                    || sym == 0x68
                                    || sym == 0x6c
                                    || sym == 0x74
                                    || sym == 0x73
                                    || matches!(
                                        sym,
                                        0x71 | 0x62
                                            | 0x65
                                            | 0x76
                                            | 0x6a
                                            | 0x66
                                            | 0x20
                                            | 0xff09
                                            | 0xff51
                                            ..=0xff54
                                    )))
                        {
                            FilterResult::Intercept(if modifiers.logo && sym == 0x61 {
                                0x20000005
                            } else if modifiers.logo
                                && (0x30..=0x39).contains(&sym)
                                && modifiers.shift
                            {
                                sym + 0x30000000
                            } else if modifiers.logo
                                && (0x30..=0x39).contains(&sym)
                                && modifiers.ctrl
                            {
                                sym + 0x40000000
                            } else if modifiers.logo && sym == 0x73 && modifiers.shift {
                                0x20000004
                            } else if modifiers.logo && sym == 0xff09 && modifiers.shift {
                                0x20000003
                            } else if modifiers.logo
                                && (0xff51..=0xff54).contains(&sym)
                                && modifiers.shift
                            {
                                sym + 0x30000000
                            } else if sym == 0xff61 && modifiers.shift {
                                0x20000001
                            } else if sym == 0xff61 && modifiers.logo {
                                0x20000002
                            } else {
                                sym
                            })
                        } else {
                            FilterResult::Forward
                        }
                    },
                );
                if event.state() == smithay::backend::input::KeyState::Released
                    && self.type_pending
                    && self.seat.get_keyboard().unwrap().pressed_keys().is_empty()
                {
                    self.type_pending = false;
                    self.type_clipboard();
                    return;
                }
                if event.state() == smithay::backend::input::KeyState::Pressed {
                    if self.type_pending {
                        return;
                    }
                    if shortcut == Some(0x20000005) {
                        self.panel_drag = None;
                        if self.settings_menu.is_some() {
                            self.revert_display();
                        }
                        let open = self.menu.is_some()
                            || self.quick_panel.is_some()
                            || self.settings_menu.is_some()
                            || self.wireless_menu.is_some()
                            || self.clipboard_menu.is_some()
                            || self.notice_history
                            || self.timer_menu.is_some()
                            || self.logout_confirm;
                        self.menu = None;
                        self.quick_panel = None;
                        self.settings_menu = None;
                        self.wireless_menu = None;
                        self.clipboard_menu = None;
                        self.notice_history = false;
                        self.timer_menu = None;
                        self.logout_confirm = false;
                        if !open {
                            self.running_offset = 0;
                            if self.notices.as_ref().is_some_and(|s| s.active_count() > 0) {
                                self.history_notifications = true;
                                self.history_offset = 0;
                            }
                            self.menu.get_or_insert((String::new(), 0));
                            self.quick_panel = Some(0);
                            let _ = self.refresh_apps.try_send(());
                            self.refresh_panel_controls();
                        }
                        return;
                    }
                    if self.selecting && shortcut == Some(0xff1b) {
                        self.selecting = false;
                        self.frozen = None;
                        self.selection_start = None;
                        self.selection_end = None;
                        self.selection_drag = None;
                        self.selection_pointer = None;
                        return;
                    }
                    if matches!(shortcut, Some(0x20000001 | 0x20000002)) {
                        self.frozen = None;
                        if shortcut == Some(0x20000002) {
                            self.full_shots = self.full_shots.saturating_add(1);
                        }
                        let region = if shortcut == Some(0x20000001) {
                            self.space
                                .elements()
                                .find(|w| {
                                    w.toplevel().is_some_and(|t| {
                                        self.seat.get_keyboard().unwrap().current_focus().as_ref()
                                            == Some(t.wl_surface())
                                    })
                                })
                                .and_then(|w| self.space.element_geometry(w))
                        } else {
                            self.space
                                .outputs()
                                .next()
                                .and_then(|o| self.space.output_geometry(o))
                        };
                        if let Some(r) = region {
                            self.capture_region = Some((
                                r.loc.to_f64(),
                                (r.loc + smithay::utils::Point::from((r.size.w, r.size.h)))
                                    .to_f64(),
                            ));
                            self.screenshot = true;
                        }
                        self.selecting = false;
                        return;
                    }
                    if shortcut == Some(0xff61) {
                        if self.screenshot {
                            return;
                        }
                        self.frozen = None;
                        self.selecting = true;
                        self.selection_start = None;
                        self.selection_end = None;
                        self.selection_drag = None;
                        self.selection_pointer = None;
                        return;
                    }
                    if self.selecting {
                        if shortcut == Some(0xff0d) && self.frozen.is_some() {
                            if let (Some(a), Some(b)) = (self.selection_start, self.selection_end) {
                                if (a.x - b.x).abs() < 1. || (a.y - b.y).abs() < 1. {
                                    return;
                                }
                                self.capture_region = Some((a, b));
                                self.screenshot = true;
                                self.selecting = false;
                                self.selection_drag = None;
                            }
                        }
                        return;
                    }
                    use my_wm::ui::Control;
                    let adjustment = match shortcut {
                        Some(0xffca | 0x10081193) => {
                            Some((Control::Contrast, -self.input_config.contrast_step))
                        }
                        Some(0xffcb | 0x10081192) => {
                            Some((Control::Contrast, self.input_config.contrast_step))
                        }
                        Some(0x1008ff02) => {
                            Some((Control::Brightness, self.input_config.brightness_step))
                        }
                        Some(0x1008ff03) => {
                            Some((Control::Brightness, -self.input_config.brightness_step))
                        }
                        Some(0x1008ff11) => Some((Control::Volume, -self.input_config.volume_step)),
                        Some(0x1008ff13) => Some((Control::Volume, self.input_config.volume_step)),
                        Some(0x1008ff12) => Some((Control::Volume, 0)),
                        _ => None,
                    };
                    if let Some((kind, delta)) = adjustment {
                        let output = self
                            .space
                            .outputs()
                            .next()
                            .map(|o| o.name())
                            .unwrap_or_default();
                        self.adjust_control(kind, delta as i32, output);
                        if delta != 0 && self.input_config.repeat_rate > 0 {
                            self.held_control = Some((
                                raw,
                                kind,
                                delta,
                                std::time::Instant::now()
                                    + std::time::Duration::from_millis(
                                        self.input_config.repeat_delay as u64,
                                    ),
                            ));
                        }
                        return;
                    }
                    if self.submenu_open() {
                        self.submenu_input(shortcut);
                        return;
                    }
                    if let Some(i) = self
                        .quick_panel
                        .filter(|_| self.menu.is_none() && self.settings_menu.is_none())
                    {
                        match shortcut {
                            Some(0xff1b) | Some(0x70) => self.quick_panel = None,
                            Some(0xff52) => self.quick_panel = Some(i.saturating_sub(1)),
                            Some(0xff54) => {
                                self.quick_panel = Some((i + 1).min(crate::panel::ROWS.len() - 1))
                            }
                            Some(0xff51) => self.panel_action(i, -1),
                            Some(0xffc3) | Some(0xffc4) if i == 11 => {
                                if let Some(m) = &self.media {
                                    let method = if shortcut == Some(0xffc3) {
                                        "Seek:-10000000"
                                    } else {
                                        "Seek:10000000"
                                    };
                                    let _ =
                                        self.media_jobs.try_send((m.bus.clone(), method.into()));
                                }
                            }
                            Some(0xffc2) if i == 11 => {
                                if !self.media_players.is_empty() {
                                    let i = self
                                        .media
                                        .as_ref()
                                        .and_then(|m| {
                                            self.media_players.iter().position(|p| p.bus == m.bus)
                                        })
                                        .unwrap_or(0);
                                    let m = self.media_players[(i + 1) % self.media_players.len()]
                                        .clone();
                                    self.media_selected = Some(m.bus.clone());
                                    self.media = Some(m);
                                }
                            }
                            Some(0xff53) if i == 11 => self.panel_action(i, 2),
                            Some(0xff53) | Some(0xff0d) => self.panel_action(i, 1),
                            _ => {}
                        }
                        return;
                    }
                    if shortcut == Some(0xff09) && self.quick_panel.is_some() {
                        self.panel_drag = None;
                        if self.settings_menu.is_some() {
                            self.revert_display();
                            self.settings_menu = None;
                            self.quick_panel = Some(0);
                            self.menu.get_or_insert((String::new(), 0));
                        } else {
                            self.quick_panel = Some(5);
                            self.settings_menu = Some(0);
                        }
                        return;
                    }
                    if let Some(i) = self.settings_menu {
                        match shortcut {
                            Some(0xff1b) => {
                                self.revert_display();
                                self.panel_drag = None;
                                self.menu.get_or_insert((String::new(), 0));
                                self.settings_menu = None;
                            }
                            Some(0xff52) => self.settings_menu = Some(i.saturating_sub(1)),
                            Some(0xff54) => {
                                self.settings_menu =
                                    Some((i + 1).min(self.settings_rows().len() - 1))
                            }
                            Some(0xff51) | Some(0xff53) | Some(0xff0d) => {
                                self.adjust_setting(
                                    i,
                                    if shortcut == Some(0xff51) { -1 } else { 1 },
                                );
                            }
                            _ => {}
                        }
                        return;
                    }
                    let cols = self
                        .space
                        .outputs()
                        .next()
                        .and_then(|o| self.space.output_geometry(o))
                        .map(|g| crate::panel::Drawer::new(g.size.w, g.size.h).cols)
                        .unwrap_or(1);
                    if let Some((query, selected)) = self.menu.as_mut() {
                        match shortcut {
                            Some(0xff1b) => {
                                self.panel_drag = None;
                                self.menu = None;
                                self.quick_panel = None;
                            }
                            Some(0xff08) => {
                                query.pop();
                                *selected = 0;
                            }
                            Some(0xff52) => *selected = selected.saturating_sub(cols),
                            Some(0xff51) => *selected = selected.saturating_sub(1),
                            Some(0xff54) | Some(0xff53) => {
                                let n = self
                                    .apps
                                    .iter()
                                    .filter(|a| {
                                        a.name.to_lowercase().contains(&query.to_lowercase())
                                    })
                                    .count()
                                    + if query.is_empty() {
                                        0
                                    } else {
                                        self.launcher_usage.search(&self.commands, query).len()
                                    };
                                *selected = (*selected
                                    + if shortcut == Some(0xff54) { cols } else { 1 })
                                .min(n.saturating_sub(1));
                            }
                            Some(0xff0d) => {
                                self.activate_launcher();
                            }
                            Some(n @ 32..=126) => {
                                if query.len() < 128 {
                                    query.push(char::from_u32(n).unwrap());
                                    *selected = 0;
                                }
                            }
                            _ => {}
                        }
                        return;
                    }
                    match shortcut {
                        Some(0x74) => self.type_pending = true,
                        Some(0x20000004) => self.move_workspace(10, true),
                        Some(0x73) => {
                            if self.active_workspace != 10 && self.workspaces[10].is_empty() {
                                return;
                            }
                            let index = if self.active_workspace == 10 {
                                self.special_return_workspace
                            } else {
                                10
                            };
                            self.switch_workspace(index);
                        }
                        Some(0xffc3) => self.click_burst(),
                        Some(0x6c) => self.request_lock(),
                        Some(0x68) => {
                            self.history_query.clear();
                            self.clipboard_menu = Some(0);
                        }
                        Some(0x6a) => {
                            self.history_query.clear();
                            self.notice_history = true;
                            self.notice_selected = 0;
                        }
                        Some(0x67) => {
                            if let Some(w) = self.focused_window() {
                                if self.groups.iter().any(|g| g.contains(&w)) {
                                    self.detach(&w);
                                    self.retile();
                                } else {
                                    let target = self
                                        .space
                                        .elements()
                                        .rev()
                                        .find(|v| *v != &w && !self.floating.contains(v))
                                        .cloned();
                                    if let Some(target) = target {
                                        self.join(w, target);
                                    }
                                }
                            }
                        }
                        Some(0x71) => self.launch_app("kitty"),
                        Some(0x62) => self.launch_app("brave"),
                        Some(0x65) => self.launch_app("dolphin"),
                        Some(0x76) => self.launch_app("mpv"),
                        Some(0x6e) => self.launch_app("subl"),
                        Some(0x66) => self.toggle_fullscreen(),
                        Some(0x20) => self.toggle_float(),
                        Some(0xff09) => self.cycle_window(),
                        Some(0x20000003) => self.cycle_direction(true),
                        Some(n @ 0xff51..=0xff54) => self.directional_window(n, false),
                        Some(n @ 0x3000ff51..=0x3000ff54) => {
                            self.directional_window(n - 0x30000000, true)
                        }
                        Some(n @ 0x30000030..=0x30000039) => {
                            self.move_workspace(((n - 0x30000030 + 9) % 10) as usize, true)
                        }
                        Some(n @ 0x40000030..=0x40000039) => {
                            self.move_workspace(((n - 0x40000030 + 9) % 10) as usize, false)
                        }
                        Some(0x61) => {
                            self.menu.get_or_insert((String::new(), 0));
                            self.quick_panel = Some(0);
                            let _ = self.refresh_apps.try_send(());
                            self.refresh_panel_controls();
                        }
                        Some(0x30) => self.select_workspace(9),
                        Some(n @ 0x31..=0x39) => self.select_workspace((n - 0x31) as usize),
                        Some(0x63) => {
                            if let Some(w) = self.focused_window() {
                                if let Some(t) = w.toplevel() {
                                    t.send_close();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            InputEvent::GestureSwipeBegin { event, .. } => {
                self.swipe = crate::gesture::Swipe::begin(event.fingers());
            }
            InputEvent::GestureSwipeUpdate { event, .. } => {
                self.swipe.update(event.delta_x(), event.delta_y());
            }
            InputEvent::GestureSwipeEnd { event, .. } => {
                use crate::gesture::Action;
                let action = std::mem::take(&mut self.swipe)
                    .finish(event.cancelled(), self.input_config.swipe_threshold as f64);
                if !self.selecting
                    && self.menu.is_none()
                    && self.clipboard_menu.is_none()
                    && !self.notice_history
                {
                    match action {
                        Some(Action::Workspace(d)) => self.switch_workspace(
                            (self.active_workspace as i32 + d).rem_euclid(10) as usize,
                        ),
                        Some(Action::Move(d)) => self.move_workspace(
                            (self.active_workspace as i32 + d).rem_euclid(10) as usize,
                            true,
                        ),
                        Some(Action::Resize(dy)) => self.resize_swipe(dy),
                        Some(Action::Fullscreen) => self.toggle_fullscreen(),
                        Some(Action::Float) => self.toggle_float(),
                        None => {}
                    }
                }
            }
            InputEvent::PointerMotion { event, .. } => {
                let Some(geo) = self
                    .space
                    .outputs()
                    .next()
                    .and_then(|o| self.space.output_geometry(o))
                else {
                    return;
                };
                let pointer = self.seat.get_pointer().unwrap();
                let mut pos = if self.selecting {
                    self.selection_pointer
                        .unwrap_or_else(|| pointer.current_location())
                } else {
                    pointer.current_location()
                };
                pos += event.delta();
                pos.x = pos
                    .x
                    .clamp(geo.loc.x as f64, (geo.loc.x + geo.size.w - 1) as f64);
                pos.y = pos
                    .y
                    .clamp(geo.loc.y as f64, (geo.loc.y + geo.size.h - 1) as f64);
                if self.selecting {
                    self.update_capture_pointer(pos);
                    return;
                }
                if self.panel_drag.is_some() {
                    self.drag_panel_at(pos);
                }
                self.move_drag(pos);
                let under = if self.submenu_open()
                    || self.drag.is_some()
                    || self.menu.is_some()
                    || self.settings_menu.is_some()
                    || self.quick_panel.is_some()
                    || self.wireless_menu.is_some()
                    || self.timer_menu.is_some()
                    || self.logout_confirm
                {
                    None
                } else {
                    self.surface_under(pos)
                };
                if under.is_some() && !pointer.is_grabbed() {
                    self.focus_hovered_window(pos);
                }
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let output = self.space.outputs().next().unwrap();

                let output_geo = self.space.output_geometry(output).unwrap();

                let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();

                let serial = SERIAL_COUNTER.next_serial();

                let pointer = self.seat.get_pointer().unwrap();

                if self.selecting {
                    self.update_capture_pointer(pos);
                    return;
                }
                if self.panel_drag.is_some() {
                    self.drag_panel_at(pos);
                }
                self.move_drag(pos);
                let under = if self.submenu_open()
                    || self.drag.is_some()
                    || self.menu.is_some()
                    || self.settings_menu.is_some()
                    || self.quick_panel.is_some()
                    || self.wireless_menu.is_some()
                    || self.timer_menu.is_some()
                    || self.logout_confirm
                {
                    None
                } else {
                    self.surface_under(pos)
                };

                if under.is_some() && !pointer.is_grabbed() {
                    self.focus_hovered_window(pos);
                }
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerButton { event, .. } => {
                let pointer = self.seat.get_pointer().unwrap();
                let keyboard = self.seat.get_keyboard().unwrap();

                let serial = SERIAL_COUNTER.next_serial();

                let button = event.button_code();

                let button_state = event.state();
                if let Some(d) = &self.drag {
                    if button == d.button && button_state == ButtonState::Released {
                        let pos = pointer.current_location();
                        self.finish_drag(pos);
                        let under = self.surface_under(pos);
                        pointer.motion(
                            self,
                            under,
                            &MotionEvent {
                                location: pos,
                                serial,
                                time: event.time_msec(),
                            },
                        );
                        pointer.frame(self);
                    }
                    return;
                }
                if button == 272 && button_state == ButtonState::Released {
                    if self.panel_drag.take().is_some() {
                        return;
                    }
                }
                if button == 272
                    && button_state == ButtonState::Pressed
                    && crate::render::drawer_open(self)
                    && self.history_action(0)
                {
                    return;
                }
                if self.submenu_open()
                    && (self.timer_menu.is_some()
                        || self.wireless_menu.is_some()
                        || self.logout_confirm)
                    && button == 272
                    && button_state == ButtonState::Pressed
                {
                    let g = self
                        .space
                        .outputs()
                        .next()
                        .and_then(|o| self.space.output_geometry(o));
                    if let Some(g) = g {
                        let p = pointer.current_location() - g.loc.to_f64();
                        let d = crate::panel::Drawer::new(g.size.w, g.size.h);
                        if p.x >= d.right && p.y < 456. * d.fit {
                            self.timer_menu = None;
                            self.wireless_menu = None;
                            self.logout_confirm = false;
                            self.menu = Some((String::new(), 0));
                            self.quick_panel = Some(0);
                        }
                    }
                }
                if self.submenu_open() {
                    if button_state == ButtonState::Pressed && button == 272 {
                        self.submenu_click();
                    } else if button_state == ButtonState::Pressed && button == 273 {
                        self.submenu_input(Some(0xff1b));
                    }
                    return;
                }
                if self.menu.is_some() || self.settings_menu.is_some() || self.quick_panel.is_some()
                {
                    if button_state != ButtonState::Pressed || button != 272 {
                        return;
                    }
                    let Some(g) = self
                        .space
                        .outputs()
                        .next()
                        .and_then(|o| self.space.output_geometry(o))
                    else {
                        return;
                    };
                    let p = pointer.current_location();
                    let drawer = crate::panel::Drawer::new(g.size.w, g.size.h);
                    let px = p.x - g.loc.x as f64;
                    let py = p.y - g.loc.y as f64;
                    if self.settings_menu.is_none() && py < 64. * drawer.fit {
                        if (px - g.size.w as f64 / 2.).abs() < 140. * drawer.fit {
                            self.open_alarm();
                            return;
                        }
                        if px < 400. * drawer.fit {
                            let idx = (px / (130. * drawer.fit)) as usize;
                            if let Some((w, _)) = self.running_windows().get(idx).cloned() {
                                self.space.raise_element(&w, true);
                                keyboard.set_focus(
                                    self,
                                    w.toplevel().map(|t| t.wl_surface().clone()),
                                    serial,
                                );
                                self.menu = None;
                                self.quick_panel = None;
                                for v in self.space.elements() {
                                    v.toplevel().unwrap().send_pending_configure();
                                }
                            }
                            return;
                        }
                    }
                    let y = (p.y - g.loc.y as f64 - drawer.top) / drawer.fit;
                    let x = (px - drawer.right) / drawer.fit;
                    if self.quick_panel.is_some()
                        && (0.0..400.).contains(&x)
                        && (0.0..456.).contains(&y)
                    {
                        if (24.0..=376.0).contains(&x) && (435.0..=451.0).contains(&y) {
                            if let Some(m) = &self.media {
                                if m.duration > 0 {
                                    let target = ((x - 24.) / 352. * m.duration as f64) as i64;
                                    let _ = self.media_jobs.try_send((
                                        m.bus.clone(),
                                        format!("Seek:{}", target - m.position),
                                    ));
                                }
                            }
                            return;
                        }

                        self.panel_click(x, y);
                        return;
                    }
                    let x = (px - drawer.settings_x) / drawer.settings_fit;
                    let y = (p.y - g.loc.y as f64 - drawer.settings_y) / drawer.settings_fit;
                    if self.settings_menu.is_some()
                        && (!(0.0..960.).contains(&x) || !(0.0..620.).contains(&y))
                    {
                        self.revert_display();
                        self.settings_menu = None;
                        self.quick_panel = Some(0);
                    } else if self.settings_menu.is_some() {
                        if x < 120. && y < 58. {
                            self.revert_display();
                            self.settings_menu = None;
                            self.quick_panel = Some(0);
                            self.menu.get_or_insert((String::new(), 0));
                            return;
                        }
                        if let Some((i, d)) =
                            my_wm::ui::settings_hit(x, y, self.settings_menu.unwrap_or(0))
                        {
                            if i >= self.settings_rows().len() {
                                return;
                            }
                            self.settings_menu = Some(i);
                            if d != 0 {
                                self.adjust_setting(i, if (4..=6).contains(&i) { 1 } else { d });
                            }
                        }
                    } else if let Some(row) = drawer.app_hit(px, p.y - g.loc.y as f64) {
                        if let Some((q, selected)) = self.menu.as_mut() {
                            let offset = drawer.offset(*selected);
                            let query = q.to_lowercase();
                            let count = self
                                .apps
                                .iter()
                                .filter(|a| a.name.to_lowercase().contains(&query))
                                .count()
                                + if q.is_empty() {
                                    0
                                } else {
                                    self.launcher_usage.search(&self.commands, q).len()
                                };
                            if offset + row < count {
                                *selected = offset + row;
                                self.activate_launcher();
                            }
                        }
                    }
                    return;
                }
                if self.selecting {
                    if button == 273 && button_state == ButtonState::Pressed {
                        self.selecting = false;
                        self.frozen = None;
                        self.selection_drag = None;
                        return;
                    }
                    if button == 272 {
                        let pos = self
                            .selection_pointer
                            .unwrap_or_else(|| pointer.current_location());
                        if button_state == ButtonState::Pressed {
                            let rect = self
                                .selection_start
                                .zip(self.selection_end)
                                .map(|(a, b)| (a.x, a.y, b.x, b.y));
                            self.selection_drag =
                                Some(my_wm::capture::Drag::begin((pos.x, pos.y), rect));
                            self.update_capture_pointer(pos);
                        } else {
                            self.selection_drag = None;
                        }
                    }
                    return;
                }

                if ButtonState::Pressed == button_state && !pointer.is_grabbed() {
                    if let Some((window, _loc)) = self
                        .space
                        .element_under(pointer.current_location())
                        .map(|(w, l)| (w.clone(), l))
                    {
                        self.space.raise_element(&window, true);
                        let mods = keyboard.modifier_state();
                        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
                        let fullscreen = window
                            .toplevel()
                            .unwrap()
                            .with_pending_state(|s| s.states.contains(State::Fullscreen));
                        if mods.logo && matches!(button, 272 | 273) && !fullscreen {
                            self.drag = Some(crate::layout::Drag {
                                window: window.clone(),
                                rect: self.space.element_geometry(&window).unwrap(),
                                button,
                                resize: button == 273 || mods.shift,
                                initial_splits: self.splits[self.active_workspace].clone(),
                                start: pointer.current_location(),
                                moved: false,
                            });
                        }
                        keyboard.set_focus(
                            self,
                            Some(window.toplevel().unwrap().wl_surface().clone()),
                            serial,
                        );
                        self.space.elements().for_each(|window| {
                            window.toplevel().unwrap().send_pending_configure();
                        });
                    } else {
                        self.space.elements().for_each(|window| {
                            window.set_activated(false);
                            window.toplevel().unwrap().send_pending_configure();
                        });
                        keyboard.set_focus(self, Option::<WlSurface>::None, serial);
                    }
                };

                if self.drag.is_some() {
                    return;
                }
                pointer.button(
                    self,
                    &ButtonEvent {
                        button,
                        state: button_state,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerAxis { event, .. } => {
                if crate::render::drawer_open(self) {
                    let dy = event
                        .amount_v120(Axis::Vertical)
                        .or_else(|| event.amount(Axis::Vertical))
                        .unwrap_or_default();
                    if dy != 0. && self.history_action(if dy > 0. { 1 } else { -1 }) {
                        return;
                    }
                }
                if self.submenu_open() {
                    let dy = event
                        .amount_v120(Axis::Vertical)
                        .or_else(|| event.amount(Axis::Vertical))
                        .unwrap_or_default();
                    if dy != 0. {
                        self.submenu_input(Some(if dy > 0. { 0xff54 } else { 0xff52 }));
                    }
                    return;
                }
                if self.quick_panel.is_some() && self.panel_drag.is_none() {
                    let dy = event
                        .amount_v120(Axis::Vertical)
                        .or_else(|| event.amount(Axis::Vertical))
                        .unwrap_or_default();
                    if dy == 0. {
                        return;
                    }
                    let Some(g) = self
                        .space
                        .outputs()
                        .next()
                        .and_then(|o| self.space.output_geometry(o))
                    else {
                        return;
                    };
                    let d = crate::panel::Drawer::new(g.size.w, g.size.h);
                    let pos = self.seat.get_pointer().unwrap().current_location();
                    let x = pos.x - g.loc.x as f64;
                    if x >= d.right && pos.y - (g.loc.y as f64) < d.top + 456. * d.fit {
                        return;
                    }
                    if let Some(i) = self.settings_menu {
                        self.settings_menu = Some(if dy > 0. {
                            (i + 1).min(self.settings_rows().len().saturating_sub(1))
                        } else {
                            i.saturating_sub(1)
                        });
                    } else if let Some((q, i)) = self.menu.as_mut() {
                        let needle = q.to_lowercase();
                        let count = self
                            .apps
                            .iter()
                            .filter(|a| {
                                needle.is_empty() || a.name.to_lowercase().contains(&needle)
                            })
                            .count()
                            + if q.is_empty() {
                                0
                            } else {
                                self.launcher_usage.search(&self.commands, q).len()
                            };
                        let page = d.rows * d.cols;
                        let start = d.offset(*i);
                        if dy > 0. && start + page < count {
                            *i = start + page;
                        } else if dy < 0. && start > 0 {
                            *i = start - page;
                        }
                    }
                    return;
                }

                if self.selecting
                    || self.settings_menu.is_some()
                    || self.quick_panel.is_some()
                    || self.wireless_menu.is_some()
                    || self.timer_menu.is_some()
                    || self.logout_confirm
                {
                    return;
                }
                let source = event.source();
                let factor = if source == AxisSource::Finger {
                    self.input_config.touchpad_scroll_multiplier
                } else {
                    self.input_config.mouse_scroll_multiplier
                };

                let horizontal_amount = factor
                    * event.amount(Axis::Horizontal).unwrap_or_else(|| {
                        event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.
                    });
                let vertical_amount = factor
                    * event.amount(Axis::Vertical).unwrap_or_else(|| {
                        event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.
                    });
                let horizontal_amount_discrete = event.amount_v120(Axis::Horizontal);
                let vertical_amount_discrete = event.amount_v120(Axis::Vertical);

                let mut frame = AxisFrame::new(event.time_msec()).source(source);
                if horizontal_amount != 0.0 {
                    frame = frame.value(Axis::Horizontal, horizontal_amount);
                    if let Some(discrete) = horizontal_amount_discrete {
                        frame = frame.v120(Axis::Horizontal, (discrete * factor).round() as i32);
                    }
                }
                if vertical_amount != 0.0 {
                    frame = frame.value(Axis::Vertical, vertical_amount);
                    if let Some(discrete) = vertical_amount_discrete {
                        frame = frame.v120(Axis::Vertical, (discrete * factor).round() as i32);
                    }
                }

                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }

                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            _ => {}
        }
    }
}

impl MyWm {
    pub fn submenu_open(&self) -> bool {
        self.clipboard_menu.is_some()
            || self.notice_history
            || self.wireless_menu.is_some()
            || self.timer_menu.is_some()
            || self.logout_confirm
    }
    fn submenu_input(&mut self, shortcut: Option<u32>) {
        if shortcut == Some(0xff1b)
            && !self
                .wireless_menu
                .as_ref()
                .is_some_and(|m| m.password.is_some())
        {
            self.clipboard_menu = None;
            self.notice_history = false;
            self.wireless_menu = None;
            self.timer_menu = None;
            self.logout_confirm = false;
            self.menu = Some((String::new(), 0));
            self.quick_panel = Some(0);
            return;
        }
        if let Some(selected) = self.clipboard_menu.as_mut() {
            match shortcut {
                Some(0xff1b) => self.clipboard_menu = None,
                Some(0xff52) => *selected = selected.saturating_sub(1),
                Some(0xff54) => {
                    *selected = (*selected + 1).min(
                        self.clipboard
                            .matching(&self.history_query)
                            .len()
                            .saturating_sub(1),
                    )
                }
                Some(0xff0d) => {
                    if let Some(index) = self
                        .clipboard
                        .matching(&self.history_query)
                        .get(*selected)
                        .copied()
                    {
                        if let Some(bytes) = self.clipboard.history.get(index).cloned() {
                            self.clipboard_generation = self.clipboard_generation.wrapping_add(1);
                            self.current_clipboard =
                                Some((bytes.clone(), self.clipboard.is_image(index)));
                            smithay::wayland::selection::data_device::set_data_device_selection(
                                &self.display_handle,
                                &self.seat,
                                if self.clipboard.is_image(index) {
                                    vec!["image/png".into()]
                                } else {
                                    vec!["text/plain;charset=utf-8".into(), "text/plain".into()]
                                },
                                bytes.as_ref().clone(),
                            );
                        }
                    }
                    self.clipboard_menu = None;
                }
                Some(0xff08) => {
                    self.history_query.pop();
                    *selected = 0;
                }
                Some(n @ 32..=126) => {
                    if self.history_query.len() < 128 {
                        self.history_query.push(char::from_u32(n).unwrap());
                        *selected = 0;
                    }
                }
                _ => {}
            }
            return;
        }
        if self.notice_history {
            match shortcut {
                Some(0xff1b) => self.notice_history = false,
                Some(0xff52) => self.notice_selected = self.notice_selected.saturating_sub(1),
                Some(0xff54) => {
                    if let Some(service) = &self.notices {
                        self.notice_selected = (self.notice_selected + 1).min(
                            service
                                .search_visible(0, 0, true, &self.history_query)
                                .0
                                .saturating_sub(1),
                        );
                    }
                }
                Some(0xff0d) => {
                    if let Some(service) = &self.notices {
                        if let Some((id, _, _, true)) = service
                            .search_visible(self.notice_selected, 1, true, &self.history_query)
                            .1
                            .first()
                        {
                            if let Err(e) = service.dismiss(*id) {
                                eprintln!("{e}");
                            }
                        }
                    }
                }
                Some(0xff08) => {
                    self.history_query.pop();
                    self.notice_selected = 0;
                }
                Some(n @ 32..=126) => {
                    if self.history_query.len() < 128 {
                        self.history_query.push(char::from_u32(n).unwrap());
                        self.notice_selected = 0;
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(m) = self.wireless_menu.as_mut() {
            if m.busy && shortcut != Some(0xff1b) {
                return;
            }
            match shortcut {
                Some(0xff1b) => {
                    if m.password.take().is_none() {
                        self.wireless_menu = None;
                    }
                }
                Some(0xffc3) | Some(0xffc4) if m.password.is_none() => {
                    m.busy = self
                        .wireless_jobs
                        .try_send(crate::wireless::Job::Power(
                            m.bluetooth,
                            shortcut == Some(0xffc3),
                        ))
                        .is_ok();
                }
                Some(0xffff) if m.password.is_none() => {
                    if let Some(e) = m.rows.get(m.selected).cloned() {
                        m.busy = self
                            .wireless_jobs
                            .try_send(crate::wireless::Job::Forget(e))
                            .is_ok();
                    }
                }
                Some(0xffc5) if m.password.is_none() => {
                    if let Some(crate::wireless::Entry::Wifi(s)) = m.rows.get(m.selected).cloned() {
                        m.busy = self
                            .wireless_jobs
                            .try_send(crate::wireless::Job::DisconnectWifi(s.ssid))
                            .is_ok();
                    }
                }
                Some(0xffc2) if m.password.is_none() => {
                    m.busy = self
                        .wireless_jobs
                        .try_send(crate::wireless::Job::Scan(m.bluetooth))
                        .is_ok();
                }
                Some(0xff52) if m.password.is_none() => m.selected = m.selected.saturating_sub(1),
                Some(0xff54) if m.password.is_none() => {
                    m.selected = (m.selected + 1).min(m.rows.len().saturating_sub(1))
                }
                Some(0xff0d) => {
                    if let Some(e) = m.rows.get(m.selected).cloned() {
                        if (matches!(&e, crate::wireless::Entry::Wifi(w) if w.secured && !w.connected)
                            || matches!(&e,crate::wireless::Entry::Bluetooth(d) if !d.paired))
                            && m.password.is_none()
                        {
                            m.password = Some(String::new());
                        } else {
                            m.busy = self
                                .wireless_jobs
                                .try_send(crate::wireless::Job::Connect(
                                    e,
                                    m.password.take().unwrap_or_default(),
                                ))
                                .is_ok();
                        }
                    }
                }
                Some(0xff08) => {
                    if let Some(p) = m.password.as_mut() {
                        p.pop();
                    }
                }
                Some(n) => {
                    if let Some(p) = m.password.as_mut() {
                        if let Some(ch) =
                            char::from_u32(smithay::input::keyboard::xkb::keysym_to_utf32(n.into()))
                                .filter(|c| !c.is_control())
                        {
                            if p.len() + ch.len_utf8() <= 128 {
                                p.push(ch);
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        if self.logout_confirm {
            match shortcut {
                Some(0xff0d) => {
                    self.logout_confirm = false;
                    self.loop_signal.stop();
                }
                Some(0xff1b) => self.logout_confirm = false,
                _ => {}
            }
            return;
        }
        if let Some(q) = self.timer_menu.as_mut() {
            match shortcut {
                Some(0xff1b) => self.timer_menu = None,
                Some(0xff08) => {
                    q.pop();
                }
                Some(0xff0d) => {
                    if let Some(d) = crate::panel::schedule(q) {
                        if self.timers.len() < 100 {
                            let mut next = self.timers.clone();
                            next.push(crate::panel::epoch().saturating_add(d.as_secs()));
                            next.sort_unstable();
                            if crate::panel::save_timers(&next).is_ok() {
                                self.timers = next;
                                self.timer_menu = None;
                                self.menu = Some((String::new(), 0));
                                self.quick_panel = Some(0);
                            }
                        }
                    }
                }
                Some(0xffff) => {
                    let mut next = self.timers.clone();
                    if !next.is_empty() {
                        next.remove(0);
                        if crate::panel::save_timers(&next).is_ok() {
                            self.timers = next;
                        }
                    }
                }
                Some(n @ 48..=57) | Some(n @ 58) | Some(n @ 64) => {
                    if q.len() < 9 {
                        q.push(char::from_u32(n).unwrap());
                    }
                }
                _ => {}
            }
            return;
        }
    }
    fn submenu_click(&mut self) {
        let Some(g) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        let p = self.seat.get_pointer().unwrap().current_location() - g.loc.to_f64();
        let (ox, oy, fit) = crate::panel::submenu_geometry(g.size.w, g.size.h);
        let x = (p.x - ox) / fit;
        let y = (p.y - oy) / fit;
        if (self.logout_confirm && y >= 122.)
            || !(0.0..640.).contains(&x)
            || !(0.0..456.).contains(&y)
            || (x < 150. && y < 55.)
        {
            self.submenu_input(Some(0xff1b));
            return;
        }
        if self.logout_confirm {
            if (68.0..109.).contains(&y) && (12.0..628.).contains(&x) {
                self.submenu_input(Some(if x < 320. { 0xff1b } else { 0xff0d }));
            }
            return;
        }
        if self.timer_menu.is_some() {
            self.alarm_click(x, y);
            return;
        }
        if let Some(m) = self.wireless_menu.as_ref() {
            if m.busy {
                return;
            }
            if y >= 420. && m.password.is_none() {
                let key = if x < 150. {
                    0xffc2
                } else if x < 290. {
                    0xffc3
                } else if x < 430. {
                    0xffc4
                } else {
                    0xffc5
                };
                self.submenu_input(Some(key));
                return;
            }
            if m.password.is_some() {
                if y < 56. && x > 540. {
                    self.submenu_input(Some(0xff0d));
                }
                return;
            }
        }
        if !(67.0..417.).contains(&y) || !(12.0..628.).contains(&x) {
            return;
        }
        let row = ((y - 67.) / 35.) as usize;
        if let Some(m) = self.wireless_menu.as_mut() {
            let i = m.selected.saturating_sub(9) + row;
            if i >= m.rows.len() {
                return;
            }
            m.selected = i;
            if x >= 525. {
                if let Some(crate::wireless::Entry::Bluetooth(d)) = m.rows.get(i) {
                    m.busy = self
                        .wireless_jobs
                        .try_send(crate::wireless::Job::Trust(d.clone()))
                        .is_ok();
                    return;
                }
            }
            if let Some(crate::wireless::Entry::Wifi(w)) = m.rows.get(i) {
                if w.connected {
                    m.busy = self
                        .wireless_jobs
                        .try_send(crate::wireless::Job::DisconnectWifi(w.ssid.clone()))
                        .is_ok();
                    return;
                }
            }
        } else if let Some(selected) = self.clipboard_menu.as_mut() {
            let i = selected.saturating_sub(9) + row;
            if i >= self.clipboard.matching(&self.history_query).len() {
                return;
            }
            *selected = i;
        } else if self.notice_history {
            let i = self.notice_selected.saturating_sub(9) + row;
            if !self
                .notices
                .as_ref()
                .is_some_and(|n| n.search_visible(i, 1, true, &self.history_query).1.len() == 1)
            {
                return;
            }
            self.notice_selected = i;
            if x < 582. {
                return;
            }
        }
        self.submenu_input(Some(0xff0d));
    }
    fn activate_launcher(&mut self) {
        let Some((query, selected)) = self.menu.clone() else {
            return;
        };
        let lower = query.to_lowercase();
        let apps: Vec<_> = self
            .apps
            .iter()
            .filter(|a| a.name.to_lowercase().contains(&lower))
            .collect();
        if let Some(a) = apps.get(selected) {
            if let Err(e) = self.spawn_client(
                my_wm::launcher::client("gio", &self.socket_name)
                    .arg("launch")
                    .arg(&a.file),
            ) {
                eprintln!("launch: {e}");
                return;
            }
        } else if !query.is_empty() {
            let Some(name) = self
                .launcher_usage
                .search(&self.commands, &query)
                .get(selected.saturating_sub(apps.len()))
                .copied()
            else {
                return;
            };
            let Some(path) =
                my_wm::launcher::resolve(name, &std::env::var_os("PATH").unwrap_or_default())
            else {
                return;
            };
            let name = name.to_owned();
            if self
                .spawn_client(&mut my_wm::launcher::client(path, &self.socket_name))
                .is_err()
            {
                return;
            }
            self.launcher_usage.record(&name);
            if let Ok(p) = my_wm::storage::state_path("launcher-usage.json") {
                let _ = my_wm::storage::save(&p, &self.launcher_usage);
            }
        } else {
            return;
        }
        self.menu = None;
        self.quick_panel = None;
    }
    fn launch_app(&mut self, program: &str) {
        if let Err(e) = self.spawn_client(&mut my_wm::launcher::client(program, &self.socket_name))
        {
            eprintln!("{program}: {e}");
        }
    }
    fn focused_window(&self) -> Option<smithay::desktop::Window> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &focus))
            .cloned()
    }
    fn cycle_window(&mut self) {
        self.cycle_direction(false);
    }
    fn cycle_direction(&mut self, reverse: bool) {
        let focus = self.focused_window();
        let group = self
            .groups
            .iter()
            .find(|g| focus.as_ref().is_some_and(|w| g.contains(w)));
        let windows: Vec<_> = self
            .window_order
            .iter()
            .filter(|w| {
                group.is_none_or(|g| g.contains(w))
                    && self.space.element_location(w).is_some()
                    && w.toplevel().is_some_and(|t| t.alive())
            })
            .cloned()
            .collect();
        if windows.is_empty() {
            return;
        }
        let i = self
            .focused_window()
            .and_then(|w| windows.iter().position(|v| v == &w))
            .map(|i| {
                if reverse {
                    (i + windows.len() - 1) % windows.len()
                } else {
                    (i + 1) % windows.len()
                }
            })
            .unwrap_or(0);
        let w = &windows[i];
        self.space.raise_element(w, true);
        self.seat.get_keyboard().unwrap().set_focus(
            self,
            w.toplevel().map(|t| t.wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
    }
    fn directional_window(&mut self, key: u32, swap: bool) {
        let Some(current) = self.focused_window() else {
            return;
        };
        let Some(rect) = self.space.element_geometry(&current) else {
            return;
        };
        let center = |r: smithay::utils::Rectangle<i32, smithay::utils::Logical>| {
            (r.loc.x + r.size.w / 2, r.loc.y + r.size.h / 2)
        };
        let (x, y) = center(rect);
        let target = self
            .space
            .elements()
            .filter(|w| *w != &current)
            .filter_map(|w| {
                let (a, b) = center(self.space.element_geometry(w)?);
                let (dx, dy) = (a - x, b - y);
                let (forward, cross) = match key {
                    0xff51 => (-dx, dy),
                    0xff53 => (dx, dy),
                    0xff52 => (-dy, dx),
                    _ => (dy, dx),
                };
                (forward > 0).then(|| {
                    (
                        forward as i64 * forward as i64 + cross as i64 * cross as i64 * 4,
                        w.clone(),
                    )
                })
            })
            .min_by_key(|(score, _)| *score)
            .map(|(_, w)| w);
        if let Some(target) = target {
            if swap {
                if let (Some(a), Some(b)) = (
                    self.window_order.iter().position(|w| w == &current),
                    self.window_order.iter().position(|w| w == &target),
                ) {
                    self.window_order.swap(a, b);
                    self.retile();
                }
            } else {
                self.space.raise_element(&target, true);
                self.seat.get_keyboard().unwrap().set_focus(
                    self,
                    target.toplevel().map(|t| t.wl_surface().clone()),
                    SERIAL_COUNTER.next_serial(),
                );
            }
        }
    }
    fn select_workspace(&mut self, index: usize) {
        let target = if index == self.active_workspace {
            self.previous_workspace
        } else {
            index
        };
        self.switch_workspace(target);
    }

    fn focus_hovered_window(&mut self, pos: smithay::utils::Point<f64, smithay::utils::Logical>) {
        let Some(window) = self.space.element_under(pos).map(|(w, _)| w.clone()) else {
            return;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let focus = window.toplevel().map(|t| t.wl_surface().clone());
        if keyboard.is_grabbed() || keyboard.current_focus() == focus {
            return;
        }
        self.space.elements().for_each(|w| {
            w.set_activated(w == &window);
            w.toplevel().unwrap().send_pending_configure();
        });
        keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
    }

    fn move_workspace(&mut self, index: usize, follow: bool) {
        if index == self.active_workspace {
            return;
        }
        if let Some(w) = self.focused_window() {
            let loc = self.space.element_location(&w).unwrap_or_default();
            self.detach(&w);
            self.space.unmap_elem(&w);
            self.workspaces[index].push((w, loc));
            self.retile();
            self.seat
                .get_keyboard()
                .unwrap()
                .set_focus(self, None, SERIAL_COUNTER.next_serial());
            if follow {
                self.switch_workspace(index);
            } else if self.active_workspace == 10 && self.space.elements().next().is_none() {
                self.switch_workspace(self.special_return_workspace);
            } else {
                self.cycle_window();
            }
        }
    }
    fn toggle_fullscreen(&mut self) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        let Some(w) = self.focused_window() else {
            return;
        };
        let Some(t) = w.toplevel() else {
            return;
        };
        let Some(geo) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        let fullscreen = t.with_pending_state(|s| s.states.contains(State::Fullscreen));
        t.with_pending_state(|s| {
            if fullscreen {
                s.states.unset(State::Fullscreen);
                s.size = None;
            } else {
                s.states.set(State::Fullscreen);
                s.size = Some(geo.size);
            }
        });
        if !fullscreen {
            self.space.map_element(w.clone(), geo.loc, true);
        }
        t.send_pending_configure();
        if fullscreen {
            self.retile();
        }
    }
}

impl MyWm {
    fn resize_swipe(&mut self, dy: i32) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        if self.drag.is_some() || crate::render::drawer_open(self) {
            return;
        }
        let Some(w) = self.focused_window() else {
            return;
        };
        let Some(t) = w.toplevel() else { return };
        if t.with_pending_state(|s| s.states.contains(State::Fullscreen)) {
            return;
        }
        let Some(rect) = self.space.element_geometry(&w) else {
            return;
        };
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        if self.floating.contains(&w) {
            let height = (rect.size.h + dy).clamp(64, area.size.h.max(64));
            t.with_pending_state(|s| s.size = Some((rect.size.w, height).into()));
            t.send_pending_configure();
        } else if rect.size.w < area.size.w {
            let start = self.seat.get_pointer().unwrap().current_location();
            let delta = if rect.size.h < area.size.h {
                (0, dy)
            } else if rect.loc.x == area.loc.x {
                (dy, 0)
            } else {
                (-dy, 0)
            };
            self.splits[self.active_workspace].adjust(area, rect, start, delta.into());
            self.retile();
        }
    }
    fn toggle_float(&mut self) {
        let Some(w) = self.focused_window() else {
            return;
        };
        if let Some(i) = self.floating.iter().position(|v| v == &w) {
            self.floating.remove(i);
        } else {
            self.detach(&w);
            self.floating.push(w.clone());
            if let Some(t) = w.toplevel() {
                t.with_pending_state(|s|{use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;for flag in [State::TiledLeft,State::TiledRight,State::TiledTop,State::TiledBottom]{s.states.unset(flag);}s.size=Some((800,600).into());});
                t.send_pending_configure();
            }
        }
        self.retile();
    }
}

impl MyWm {
    fn update_capture_pointer(&mut self, pos: smithay::utils::Point<f64, smithay::utils::Logical>) {
        self.selection_pointer = Some(pos);
        if let Some(drag) = self.selection_drag {
            if let Some(g) = self
                .space
                .outputs()
                .next()
                .and_then(|o| self.space.output_geometry(o))
            {
                let (a, b, c, d) = drag.update((pos.x, pos.y), g.size.w as f64, g.size.h as f64);
                self.selection_start = Some((a, b).into());
                self.selection_end = Some((c, d).into());
            }
        }
    }
}

impl MyWm {
    fn adjust_setting(&mut self, i: usize, d: i32) {
        let n = self.input_config.rows().len();
        if i >= n {
            self.adjust_display(i - n, d);
            return;
        }
        let mut cfg = self.input_config.clone();
        cfg.adjust(i, d);
        self.input_config = cfg;
        if matches!(i, 7 | 8) {
            self.seat.get_keyboard().unwrap().change_repeat_info(
                self.input_config.repeat_rate,
                self.input_config.repeat_delay,
            );
        }
        let _ = self.config_writer.send(self.input_config.clone());
    }
}

impl MyWm {
    pub fn repeat_control(&mut self) {
        if self.locked || self.selecting {
            self.held_control = None;
            return;
        }
        if let Some((key, kind, delta, next)) = self.held_control {
            let now = std::time::Instant::now();
            if now >= next {
                let output = self
                    .space
                    .outputs()
                    .next()
                    .map(|o| o.name())
                    .unwrap_or_default();
                self.adjust_control(kind, delta as i32, output);
                self.held_control = Some((
                    key,
                    kind,
                    delta,
                    now + std::time::Duration::from_millis(
                        1000 / self.input_config.repeat_rate.max(1) as u64,
                    ),
                ));
            }
        }
    }
    fn adjust_control(&mut self, kind: my_wm::ui::Control, delta: i32, output: String) {
        use my_wm::ui::Control;
        let i = match kind {
            Control::Brightness => 0,
            Control::Contrast => 1,
            Control::Volume => 2,
        };
        {
            let previous = self.panel_values[i];
            let value = previous
                .filter(|v| *v != 255)
                .map(|v| {
                    (v as i16 + delta.clamp(-200, 200) as i16)
                        .clamp(0, if i == 2 { 200 } else { 100 }) as u8
                })
                .unwrap_or(255);
            if value != 255 && delta != 0 {
                if previous != Some(value) {
                    self.control_jobs.set(kind, output, value);
                }
            } else {
                self.control_jobs.submit(kind, delta, output, false);
            }
            if value != 255 {
                self.panel_values[i] = Some(value);
            }
            if std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
                eprintln!("OSD input {:?}", std::time::SystemTime::now());
            }
            self.osd = Some((
                kind,
                value,
                std::time::Instant::now()
                    + std::time::Duration::from_secs(self.input_config.osd_seconds),
            ));
        }
    }
    pub fn refresh_panel_controls(&self) {
        let _ = self.radio_refresh.try_send(());
        let output = self
            .space
            .outputs()
            .next()
            .map(|o| o.name())
            .unwrap_or_default();
        for kind in [
            my_wm::ui::Control::Brightness,
            my_wm::ui::Control::Contrast,
            my_wm::ui::Control::Volume,
        ] {
            if output == "winit" && !matches!(kind, my_wm::ui::Control::Volume) {
                continue;
            }
            self.control_jobs.submit(kind, 0, output.clone(), true);
        }
    }
    fn drag_panel_at(&mut self, pos: smithay::utils::Point<f64, smithay::utils::Logical>) {
        let Some(i) = self.panel_drag else { return };
        let Some(g) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        if self.quick_panel.is_none() {
            self.panel_drag = None;
            return;
        }
        let drawer = crate::panel::Drawer::new(g.size.w, g.size.h);
        self.slider_at(i, (pos.x - g.loc.x as f64 - drawer.right) / drawer.fit);
    }
    fn slider_at(&mut self, i: usize, x: f64) {
        let target = crate::panel::slider_target(i, x);
        if self.panel_values[i] == Some(target) {
            return;
        }
        self.panel_values[i] = Some(target);
        self.osd = None;
        let kind = [
            my_wm::ui::Control::Brightness,
            my_wm::ui::Control::Contrast,
            my_wm::ui::Control::Volume,
        ][i];
        let output = self
            .space
            .outputs()
            .next()
            .map(|o| o.name())
            .unwrap_or_default();
        self.control_jobs.set(kind, output, target);
        if std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
            eprintln!("slider {kind:?} {target}");
        }
    }
    fn panel_click(&mut self, x: f64, y: f64) {
        if let Some((i, d)) = crate::panel::hit(x, y) {
            if matches!(i, 3 | 4) && x - (my_wm::ui::tile_x(i) as f64) < 145. {
                let j = i - 3;
                if !self.radio_pending[j] {
                    if let Some(on) = self.radios[j].on {
                        self.radio_pending[j] = self
                            .wireless_jobs
                            .try_send(crate::wireless::Job::Power(j == 1, !on))
                            .is_ok();
                    } else {
                        let _ = self.radio_refresh.try_send(());
                    }
                }
                return;
            }
            if matches!(i, 6 | 7) {
                self.history_notifications = i == 7;
                self.history_offset = 0;
                return;
            }
            self.quick_panel = Some(i);
            if i < 3 && (46. ..=232.).contains(&x) {
                self.panel_drag = Some(i);
                self.slider_at(i, x);
            } else if i >= 3 || d != 0 {
                if i >= 3 && i != 11 && i != 5 {
                    if self.settings_menu.is_some() {
                        self.revert_display();
                        self.settings_menu = None;
                    }
                    self.menu = None;
                }
                self.panel_action(i, d);
            }
        }
    }
    fn panel_action(&mut self, i: usize, d: i8) {
        use my_wm::ui::Control;
        match i {
            0..=2 => {
                let (kind, step) = match i {
                    0 => (Control::Brightness, self.input_config.brightness_step),
                    1 => (Control::Contrast, self.input_config.contrast_step),
                    _ => (Control::Volume, self.input_config.volume_step),
                };
                let output = self.space.outputs().next().map(|o| o.name());
                if let Some(output) = output {
                    self.adjust_control(kind, (step * d.signum()) as i32, output);
                }
            }
            3 | 4 => {
                self.quick_panel = None;
                let bluetooth = i == 4;
                let busy = self
                    .wireless_jobs
                    .try_send(if bluetooth {
                        crate::wireless::Job::KnownDevices
                    } else {
                        crate::wireless::Job::Scan(false)
                    })
                    .is_ok();
                self.wireless_menu = Some(crate::wireless::Menu {
                    bluetooth,
                    rows: vec![],
                    selected: 0,
                    password: None,
                    status: "Scanning…".into(),
                    busy,
                });
            }
            5 => {
                if self.settings_menu.is_some() {
                    self.revert_display();
                    self.settings_menu = None;
                    self.quick_panel = Some(0);
                } else {
                    self.settings_menu = Some(0);
                }
            }
            6 => {
                self.quick_panel = None;
                self.history_query.clear();
                self.clipboard_menu = Some(0);
            }
            11 => {
                if let Some(m) = &self.media {
                    let method = match d {
                        -1 => "Previous",
                        2 => "Next",
                        _ => "PlayPause",
                    };
                    let _ = self.media_jobs.try_send((m.bus.clone(), method.into()));
                }
            }
            9 => self.request_lock(),
            10 => {
                self.quick_panel = None;
                self.logout_confirm = true;
            }
            8 => self.open_alarm(),
            7 => {
                self.quick_panel = None;
                self.history_query.clear();
                self.notice_history = true;
                self.notice_selected = 0;
            }
            _ => {}
        }
    }
}

impl MyWm {
    pub fn running_windows(&self) -> Vec<(smithay::desktop::Window, String)> {
        use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};
        self.space
            .elements()
            .rev()
            .skip(
                self.running_offset
                    .min(self.space.elements().count().saturating_sub(3)),
            )
            .take(3)
            .filter_map(|w| {
                let t = w.toplevel()?;
                let name = with_states(t.wl_surface(), |s| {
                    let attr = s.data_map.get::<XdgToplevelSurfaceData>()?.lock().ok()?;
                    attr.title
                        .clone()
                        .filter(|s| !s.is_empty())
                        .or_else(|| attr.app_id.clone())
                })
                .unwrap_or_else(|| "Window".into());
                Some((w.clone(), name.chars().take(96).collect()))
            })
            .collect()
    }
    fn history_action(&mut self, scroll: i32) -> bool {
        if self.quick_panel.is_none()
            && self.wireless_menu.is_none()
            && self.timer_menu.is_none()
            && !self.logout_confirm
        {
            return false;
        }
        let Some(g) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return false;
        };
        let d = crate::panel::Drawer::new(g.size.w, g.size.h);
        let p = self.seat.get_pointer().unwrap().current_location() - g.loc.to_f64();
        if scroll != 0
            && p.y < 64. * d.fit
            && p.x < 400. * d.fit
            && self.settings_menu.is_none()
            && !self.submenu_open()
        {
            self.running_offset = self
                .running_offset
                .saturating_add_signed(scroll as isize)
                .min(self.space.elements().count().saturating_sub(3));
            return true;
        }
        let x = (p.x - d.right) / d.fit;
        let y = p.y / d.fit - 456.;
        if x < 0. || y < 0. {
            return false;
        }
        if scroll != 0 {
            let count = if self.history_notifications {
                self.notices
                    .as_ref()
                    .map_or(0, |n| n.search_visible(0, 0, true, "").0)
            } else {
                self.clipboard.history.len()
            };
            self.history_offset = self
                .history_offset
                .saturating_add_signed(scroll as isize)
                .min(count.saturating_sub(((d.history_height - 54) / 54) as usize));
        } else if y < 54. {
            self.history_notifications = x >= 200.;
            self.history_offset = 0;
        } else {
            let i = self.history_offset + ((y - 54.) / 54.) as usize;
            if self.history_notifications {
                if x >= 350. {
                    if let Some(n) = &self.notices {
                        if let Some((id, _, _, true)) = n.search_visible(i, 1, true, "").1.first() {
                            let _ = n.dismiss(*id);
                        }
                    }
                }
            } else if i < self.clipboard.history.len() {
                self.history_query.clear();
                self.clipboard_menu = Some(i);
                self.submenu_input(Some(0xff0d));
            }
        }
        true
    }
    fn open_alarm(&mut self) {
        self.menu = None;
        self.quick_panel = None;
        self.alarm_minutes = false;
        self.timer_menu = Some("@07:00".into());
    }
    fn alarm_click(&mut self, x: f64, y: f64) {
        if y < 55. && x >= 355. {
            self.alarm_minutes = false;
            self.timer_menu = Some(if x < 481. {
                "@07:00".into()
            } else {
                String::new()
            });
            return;
        }
        if (350.0..608.).contains(&x) && (221.0..269.).contains(&y) {
            self.submenu_input(Some(0xff0d));
            return;
        }
        if x >= 564. && (282.0..418.).contains(&y) {
            let i = ((y - 282.) / 34.) as usize;
            if i < self.timers.len() {
                let mut next = self.timers.clone();
                next.remove(i);
                if crate::panel::save_timers(&next).is_ok() {
                    self.timers = next;
                }
            }
            return;
        }
        let Some(q) = self.timer_menu.as_mut().filter(|q| q.starts_with('@')) else {
            return;
        };
        let (mut h, mut m) = q[1..]
            .split_once(':')
            .map(|(h, m)| {
                (
                    h.parse::<u32>().unwrap_or(7) % 24,
                    m.parse::<u32>().unwrap_or(0) % 60,
                )
            })
            .unwrap_or((7, 0));
        let (dx, dy) = (x - 176., y - 233.);
        if (14.0..=150.).contains(&dx.hypot(dy)) {
            let v = my_wm::ui::dial_value(dx, dy, self.alarm_minutes);
            if self.alarm_minutes {
                m = v;
            } else {
                h = h / 12 * 12 + v;
                self.alarm_minutes = true;
            }
        } else if (80.0..162.).contains(&y) && x >= 350. {
            if x >= 526. {
                h = h % 12 + if y >= 120. { 12 } else { 0 };
            } else {
                self.alarm_minutes = x >= 425.;
            }
        }
        *q = format!("@{h:02}:{m:02}");
    }
}
