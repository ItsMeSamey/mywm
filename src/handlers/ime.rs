//! Text input is ordinary focused-client protocol. Input method and its
//! hardware-key return path are capabilities of one explicitly admitted
//! private connection, never a public virtual input device.
use crate::{state::ClientState, MyWm};
use smithay::{
    backend::input::KeyState,
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, utils::bbox_from_surface_tree,
        PopupKind, PopupManager,
    },
    input::{Seat, SeatHandler},
    reexports::{
        wayland_protocols_misc::zwp_virtual_keyboard_v1::server::{
            zwp_virtual_keyboard_manager_v1::{self, ZwpVirtualKeyboardManagerV1},
            zwp_virtual_keyboard_v1::{self, ZwpVirtualKeyboardV1},
        },
        wayland_server::{
            protocol::{wl_keyboard::KeymapFormat, wl_surface::WlSurface},
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{IsAlive, Logical, Point, Rectangle},
    wayland::{
        input_method::{InputMethodHandler, InputMethodSeat, PopupSurface},
        text_input::TextInputSeat,
    },
};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) fn trusted_ime_client(client: &Client) -> bool {
    client
        .get_data::<ClientState>()
        .is_some_and(|state| state.trusted_ime)
}

smithay::delegate_text_input_manager!(MyWm);
smithay::delegate_input_method_manager!(MyWm);

impl MyWm {
    // An IME follows focus. Popup, lock and other exclusive grabs own it.
    pub(crate) fn grab_owns_focus(&self) -> bool {
        use smithay::wayland::input_method::InputMethodKeyboardGrab;
        self.seat.get_keyboard().is_some_and(|k| k.is_grabbed()
            && !k.with_grab(|_, g| g.downcast_ref::<InputMethodKeyboardGrab>().is_some()).unwrap_or(false))
    }

    /// Exactly the modal/drawer predicates used by the normal keyboard
    /// interception path. No inference from visual overlap or hidden focus.
    pub(crate) fn compositor_text_input_owned(&self)->bool {
        self.selecting || self.share.prompt().is_some() || crate::render::drawer_open(self)
    }
    fn ime_input_blocked_now(&self)->bool {
        self.locked || !self.visibility.is_output_active() || self.compositor_text_input_owned()
    }
    /// A drawer/capture can own input while the actual wl_keyboard surface
    /// remains focused. End the editor generation and its scoped keyboard
    /// grab at that authoritative transition. Re-enter only the actual
    /// current surface on the reverse transition; never fake core focus.
    pub(crate) fn sync_ime_input_owner(&mut self)->bool {
        let blocked=self.ime_input_blocked_now();
        if blocked==self.ime_input_blocked{return false;}
        self.ime_input_blocked=blocked;
        self.keyboard_delivery_pending=true;
        let seat=self.seat.clone();
        let text=seat.text_input().clone();
        if blocked {
            seat.input_method().clone().suspend_for_compositor(self,&seat);
            if text.focus().is_some(){text.leave();text.set_focus(None);}
        } else if let Some(surface)=seat.get_keyboard().and_then(|k|k.current_focus())
            .filter(|surface|self.ime_focus_allowed(surface))
        {
            if text.focus().as_ref()!=Some(&surface){
                text.set_focus(Some(surface));text.enter();
            }
        }
        true
    }
    /// Only a surface belonging to the mapped workspace can have text focus.
    /// This is invoked by Smithay *before* text-input.enter, including for
    /// external lock surfaces. No kernel keyboard-lock recursion here.
    pub(crate) fn ime_focus_allowed(&self, surface: &WlSurface) -> bool {
        if self.ime_input_blocked_now() || !surface.alive() {
            return false;
        }
        let root = if let Some(kind) = self.popups.find_popup(surface) {
            // An IME candidate must never become a new editable client.
            if !matches!(kind, PopupKind::Xdg(_)) {
                return false;
            }
            let Ok(root) = find_popup_root_surface(&kind) else {
                return false;
            };
            root
        } else {
            surface.clone()
        };
        self.space.elements().any(|window| {
            window
                .toplevel()
                .is_some_and(|top| top.wl_surface() == &root)
        })
    }

    /// Position a candidate using its active parent, cursor rectangle and
    /// actual fitted output. Reuses Smithay popup tree/render ownership.
    pub(crate) fn position_ime_popup(&self, popup: &PopupSurface) -> bool {
        let Some(parent) = popup.get_parent() else {
            return false;
        };
        if !popup.alive()
            || !self.ime_focus_allowed(&parent.surface)
            || self.seat.text_input().focus().as_ref() != Some(&parent.surface)
        {
            return false;
        }
        let kind = PopupKind::InputMethod(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return false;
        };
        let Some(window) = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &root))
        else {
            return false;
        };
        let Some(loc) = self.space.element_location(window) else {
            return false;
        };
        let geometry = window.geometry();
        let parent_offset = get_popup_toplevel_coords(&kind);
        // Match Smithay's render offset: location + window geometry +
        // ancestor popup offset + candidate offset - candidate geometry.
        let x0 = i64::from(loc.x) + i64::from(geometry.loc.x) + i64::from(parent_offset.x)
            - i64::from(kind.geometry().loc.x);
        let y0 = i64::from(loc.y) + i64::from(geometry.loc.y) + i64::from(parent_offset.y)
            - i64::from(kind.geometry().loc.y);
        let cursor = popup.text_input_rectangle();
        let bbox = bbox_from_surface_tree(popup.wl_surface(), (0, 0));
        let caret = (
            bounded(x0 + i64::from(cursor.loc.x)),
            bounded(y0 + i64::from(cursor.loc.y)),
        );
        let output = self
            .space
            .outputs()
            .filter_map(|o| self.space.output_geometry(o))
            .find(|r| r.contains(Point::<i32, Logical>::from(caret)))
            .or_else(|| {
                self.space
                    .outputs()
                    .filter_map(|o| self.space.output_geometry(o))
                    .find(|r| r.contains(loc))
            });
        let Some(output) = output else {
            return false;
        };
        let x_min = i64::from(output.loc.x) - x0 - i64::from(bbox.loc.x);
        let y_min = i64::from(output.loc.y) - y0 - i64::from(bbox.loc.y);
        let x_max = (x_min + i64::from(output.size.w) - i64::from(bbox.size.w.max(0))).max(x_min);
        let y_max = (y_min + i64::from(output.size.h) - i64::from(bbox.size.h.max(0))).max(y_min);
        let below = i64::from(cursor.loc.y) + i64::from(cursor.size.h);
        let above = i64::from(cursor.loc.y) - i64::from(bbox.size.h.max(0));
        let y = if below > y_max && above >= y_min {
            above
        } else {
            below
        };
        popup.set_location(
            (
                bounded(i64::from(cursor.loc.x).clamp(x_min, x_max)),
                bounded(y.clamp(y_min, y_max)),
            )
                .into(),
        );
        true
    }
}
fn bounded(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

impl InputMethodHandler for MyWm {
    fn new_popup(&mut self, popup: PopupSurface) {
        if self.position_ime_popup(&popup) {
            let _ = self.popups.track_popup(PopupKind::InputMethod(popup));
        }
    }
    fn dismiss_popup(&mut self, popup: PopupSurface) {
        let kind = PopupKind::InputMethod(popup);
        if let Ok(root) = find_popup_root_surface(&kind) {
            let _ = PopupManager::dismiss_popup(&root, &kind);
        }
        self.popups.cleanup();
        self.retired_buffers = true;
    }
    fn popup_repositioned(&mut self, popup: PopupSurface) {
        if !self.position_ime_popup(&popup) {
            self.dismiss_popup(popup);
        }
    }
    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        if let Some(kind) = self.popups.find_popup(parent) {
            return kind.geometry();
        }
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == parent))
            .map(|w| w.geometry())
            .unwrap_or_default()
    }
}

/// Not Smithay's generic virtual keyboard; this endpoint can only return
/// one hardware event previously delivered to the same active method, once.
/// The client keymap and modifiers are not installed or forwarded.
pub(crate) struct PassthroughKeyboard {
    seat: Option<Seat<MyWm>>,
    keymap: AtomicBool,
}
pub(crate) fn register_passthrough(dh: &DisplayHandle) {
    dh.create_global::<MyWm, ZwpVirtualKeyboardManagerV1, _>(1, ());
}
impl GlobalDispatch<ZwpVirtualKeyboardManagerV1, ()> for MyWm {
    fn can_view(client: Client, _: &()) -> bool {
        trusted_ime_client(&client)
    }
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        client: &Client,
        resource: New<ZwpVirtualKeyboardManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        if trusted_ime_client(client) {
            init.init(resource, ());
        } else {
            init.post_error(
                resource,
                0u32,
                "virtual keyboard requires private IME connection",
            );
        }
    }
}
impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for MyWm {
    fn request(
        state: &mut Self,
        client: &Client,
        _: &ZwpVirtualKeyboardManagerV1,
        request: zwp_virtual_keyboard_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_virtual_keyboard_manager_v1::Request::CreateVirtualKeyboard { seat, id } =
            request
        {
            let seat = if trusted_ime_client(client) {
                Seat::<Self>::from_resource(&seat).filter(|s| s == &state.seat)
            } else {
                None
            };
            init.init(
                id,
                PassthroughKeyboard {
                    seat,
                    keymap: AtomicBool::new(false),
                },
            );
        }
    }
}
impl Dispatch<ZwpVirtualKeyboardV1, PassthroughKeyboard> for MyWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwpVirtualKeyboardV1,
        request: zwp_virtual_keyboard_v1::Request,
        data: &PassthroughKeyboard,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if !trusted_ime_client(client) {
            return;
        }
        let Some(seat) = data.seat.as_ref() else {
            return;
        };
        match request {
            zwp_virtual_keyboard_v1::Request::Keymap { format, fd, size } => {
                // No parsing/mapping attacker-controlled fd; only record the
                // provider sent a bounded compatible keymap. Real hardware
                // keymap is always used by the passthrough implementation.
                drop(fd);
                data.keymap.store(
                    format == KeymapFormat::XkbV1 as u32 && size > 0 && size <= 1024 * 1024,
                    Ordering::Relaxed,
                );
            }
            zwp_virtual_keyboard_v1::Request::Key {
                time,
                key,
                state: key_state,
            } => {
                if !data.keymap.load(Ordering::Relaxed) {
                    resource.post_error(
                        zwp_virtual_keyboard_v1::Error::NoKeymap,
                        "key before supported keymap",
                    );
                    return;
                }
                if state.locked {
                    return;
                }
                let key_state = match key_state {
                    0 => KeyState::Released,
                    1 => KeyState::Pressed,
                    _ => return,
                };
                let handle = seat.input_method().clone();
                if handle.forward_hardware_key(state, seat, &resource.id(), time, key, key_state) {
                    state.keyboard_delivery_pending=true;
                }
            }
            zwp_virtual_keyboard_v1::Request::Modifiers { .. } => {} // original hardware mods are sent with admitted event
            zwp_virtual_keyboard_v1::Request::Destroy => {}
            _ => {}
        }
    }
}
