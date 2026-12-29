//! Text input is ordinary focused-client protocol. Input method and its
//! hardware-key return path are capabilities of one explicitly admitted
//! private connection, never a public virtual input device.
use crate::resource_identity::{same_object,same_optional};
use crate::{state::ClientState, MyWm};
use smithay::{
    backend::{input::KeyState, renderer::{element::{Element,Id,surface::WaylandSurfaceRenderElement},gles::GlesRenderer}},
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, utils::{bbox_from_surface_tree,under_from_surface_tree},
        space::SpaceRenderElements, PopupKind, PopupManager, Window, WindowSurfaceType,
    },
    input::Seat,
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

pub(crate) struct KeyboardDrag {
    popup:PopupSurface,
    offset:Point<f64,Logical>,
    pointer_owner:crate::session_domain::DomainId,
    editor_owner:crate::session_domain::DomainId,
    device:String,
}
impl MyWm {
    /// Route the single private provider to the active actual logical seat.
    /// The old seat's editor/grab must already have been truly revoked.
    pub(crate) fn route_ime_provider(&mut self,target:crate::session_domain::DomainId)->bool{
        if !self.isolation_enabled()||target==self.ime_provider_domain{return false;}
        let Some(old)=self.domain_seats.seat(self.ime_provider_domain).cloned()else{return false;};
        let Some(new)=self.domain_seats.seat(target).cloned()else{return false;};
        if !old.input_method().relocate_idle_provider(&new){return false;}
        self.ime_provider_domain=target;true
    }
    /// Supervisor (re)connects to the original private display. After the
    /// actual provider registration request, move it to the currently
    /// active editor and re-enter that real text input if already focused.
    pub(crate) fn route_started_ime_provider(&mut self){
        if self.ime_provider_domain!=crate::session_domain::DomainId::INITIAL{return;}
        if self.route_ime_provider(self.domain_seats.active_domain()){
            let seat=self.seat.clone();let text=seat.text_input();
            if let Some(surface)=text.focus().filter(|s|self.ime_focus_allowed(s)){
                text.leave();text.set_focus(Some(surface));text.enter();
            }
        }
    }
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
            self.keyboard_drag=None;
            seat.input_method().clone().suspend_for_compositor(self,&seat);
            if text.focus().is_some(){text.leave();text.set_focus(None);}
        } else if let Some(surface)=seat.get_keyboard().and_then(|k|k.current_focus())
            .filter(|surface|self.ime_focus_allowed(surface))
        {
            if !same_optional(text.focus().as_ref(),Some(&surface)){
                text.set_focus(Some(surface));text.enter();
            }
        }
        true
    }
    /// Only a surface belonging to the mapped workspace can have text focus.
    /// This is invoked by Smithay *before* text-input.enter, including for
    /// external lock surfaces. No kernel keyboard-lock recursion here.
    pub(crate) fn ime_focus_allowed(&self, surface: &WlSurface) -> bool {
        if self.ime_input_blocked_now() || !surface.alive() || self.isolation_enabled() && crate::session_domain::object_id(surface).is_none_or(|id|id.domain!=self.domain_seats.active_domain()) {
            return false;
        }
        let root = if let Some(kind) = self.find_popup(surface) {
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
                .is_some_and(|top| same_object(top.wl_surface(),&root))
        })
    }

    /// Only the current text focus in the mapped workspace owns a candidate.
    /// A popup is never promoted merely because its surface still exists.
    fn active_ime_owner(&self) -> Option<(&Window,WlSurface)> {
        let focus=self.seat.text_input().focus()?;
        if !self.ime_focus_allowed(&focus) {return None;}
        let root=if let Some(kind)=self.find_popup(&focus){find_popup_root_surface(&kind).ok()?}else{focus.clone()};
        self.space.elements().find(|w|w.toplevel().is_some_and(|top|same_object(top.wl_surface(),&root))).map(|w|(w,focus))
    }

    /// Same top-first surface-tree order and global logical origin as the
    /// actual render stack, including input regions and subsurfaces.
    pub(crate) fn ime_popup_hit(&self,pos:Point<f64,Logical>)->Option<(WlSurface,Point<f64,Logical>)>{
        let (window,focus)=self.active_ime_owner()?;
        let location=self.space.element_location(window)?;
        let root=window.toplevel()?.wl_surface();
        for (kind,offset) in PopupManager::popups_for_surface(root){
            let PopupKind::InputMethod(ref popup)=kind else{continue;};
            if !popup.alive()||!popup.get_parent().is_some_and(|parent|same_object(&parent.surface,&focus)){continue;}
            // Space render_location = mapped location - window geometry;
            // Window popup render offset adds window geometry back.
            let origin=location+offset-kind.geometry().loc;
            if let Some((surface,origin))=under_from_surface_tree(kind.wl_surface(),pos,origin,WindowSurfaceType::ALL){return Some((surface,origin.to_f64()));}
        }
        None
    }

    /// Promote only already collected elements of the active candidate tree.
    /// No extra buffer, import, rendering, or full-window raise. The prefix
    /// of upper layer-shell elements remains above ordinary window content.
    pub(crate) fn promote_ime_scene(&self,scene:&mut [SpaceRenderElements<GlesRenderer,WaylandSurfaceRenderElement<GlesRenderer>>]){
        let Some((window,focus))=self.active_ime_owner() else{return;};
        let Some(top)=window.toplevel() else{return;};
        let mut ids=smallvec::SmallVec::<[Id;4]>::new();
        use smithay::wayland::compositor::{with_surface_tree_downward,TraversalAction};
        for (kind,_) in PopupManager::popups_for_surface(top.wl_surface()){
            let PopupKind::InputMethod(ref popup)=kind else{continue;};
            if !popup.alive()||!popup.get_parent().is_some_and(|parent|same_object(&parent.surface,&focus)){continue;}
            with_surface_tree_downward(kind.wl_surface(),(),
                |_,_,_|TraversalAction::DoChildren(()),
                |surface,_,_|ids.push(Id::from_wayland_resource(surface)),|_,_,_|true);
        }
        if ids.is_empty(){return;}
        let ordinary=scene.iter().position(|element|matches!(element,SpaceRenderElements::Element(_))).unwrap_or(scene.len());
        promote_matching_runs(scene,ordinary,|element|matches!(element,SpaceRenderElements::Element(_))&&ids.contains(element.id()));
    }

    /// A mapped/repositioned/retired candidate may change the hit under a
    /// stationary pointer. Reconcile only the actual old/new IME hit, never
    /// an ordinary window commit or an implicit/explicit pointer grab.
    pub(crate) fn refresh_ime_popup_pointer(&mut self,old:Option<&WlSurface>){
        let Some(pointer)=self.pointer_seat().get_pointer() else{return;};
        if pointer.is_grabbed(){return;}
        let hit=self.ime_popup_hit(pointer.current_location());
        let current=pointer.current_focus();
        let was_ime=current.as_ref().is_some_and(|surface|old.is_some_and(|root|{
            let mut child=surface.clone();
            loop {if same_object(&child,root){break true;}
                let Some(parent)=smithay::wayland::compositor::get_parent(&child) else{break false;};child=parent;}
        })||!surface.alive());
        if hit.is_some()||was_ime {self.refresh_workspace_pointer();}
    }

    /// Position a candidate using its active parent, cursor rectangle and
    /// actual fitted output. Reuses Smithay popup tree/render ownership.
    // The private provider reserves the upper left 34px of its full keyboard.
    // Candidate strips have no grip and continue to track the editor.
    pub(crate) fn begin_keyboard_drag(&mut self,surface:&WlSurface,pos:Point<f64,Logical>,device:String) {
        let Some((window,focus))=self.active_ime_owner() else{return;};
        let Some(location)=self.space.element_location(window) else{return;};
        let Some(top)=window.toplevel() else{return;};
        let mut root=surface.clone();
        while let Some(parent)=smithay::wayland::compositor::get_parent(&root){root=parent;}
        let Some((popup,offset))=PopupManager::popups_for_surface(top.wl_surface()).find_map(|(kind,offset)|{
            let PopupKind::InputMethod(popup)=kind else{return None;};
            (same_object(popup.wl_surface(),&root)&&popup.alive()&&popup.get_parent().is_some_and(|p|same_object(&p.surface,&focus))).then_some((popup,offset))
        }) else{return;};
        if bbox_from_surface_tree(popup.wl_surface(),(0,0)).size.h<=34{return;}
        let origin=(location+offset-PopupKind::InputMethod(popup.clone()).geometry().loc).to_f64();
        let offset=pos-origin;
        if !(0.0..34.0).contains(&offset.x)||!(0.0..34.0).contains(&offset.y){return;}
        let Some(pointer_owner)=crate::session_domain::object_id(surface).map(|id|id.domain) else{return;};
        if pointer_owner!=self.domain_seats.pointer_domain(){return;}
        self.keyboard_drag=Some(KeyboardDrag{popup,offset,pointer_owner,editor_owner:self.domain_seats.active_domain(),device});
    }

    pub(crate) fn cancel_keyboard_drag_device(&mut self,device:&str){
        if self.keyboard_drag.as_ref().is_some_and(|drag|drag.device==device){self.keyboard_drag=None;}
    }
    pub(crate) fn cancel_keyboard_drag_domain(&mut self,domain:crate::session_domain::DomainId){
        if self.keyboard_drag.as_ref().is_some_and(|drag|drag.pointer_owner==domain||drag.editor_owner==domain){self.keyboard_drag=None;}
    }
    pub(crate) fn move_keyboard(&mut self,pos:Point<f64,Logical>) {
        let Some(drag)=self.keyboard_drag.as_ref() else{return;};
        if self.domain_seats.pointer_domain()!=drag.pointer_owner
            ||self.domain_seats.active_domain()!=drag.editor_owner
            ||self.wire_pointer_buttons.owner(272)!=Some(drag.pointer_owner)
        {self.keyboard_drag=None;return;}
        let popup=drag.popup.clone();let offset=drag.offset;
        let old=self.keyboard_origin;
        self.keyboard_origin=Some(((pos.x-offset.x).round() as i32,(pos.y-offset.y).round() as i32));
        if !self.position_ime_popup(&popup) {
            self.keyboard_origin=old;
            self.keyboard_drag=None;
        }
    }

    pub(crate) fn position_ime_popup(&self, popup: &PopupSurface) -> bool {
        let Some(parent) = popup.get_parent() else {
            return false;
        };
        if !popup.alive()
            || !self.ime_focus_allowed(&parent.surface)
            || !same_optional(self.seat.text_input().focus().as_ref(),Some(&parent.surface))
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
            .find(|w| w.toplevel().is_some_and(|t| same_object(t.wl_surface(),&root)))
        else {
            return false;
        };
        let Some(loc) = self.space.element_location(window) else {
            return false;
        };
        let parent_offset = get_popup_toplevel_coords(&kind);
        // Space's render origin subtracts window geometry; the popup render
        // offset adds it back. The two cancel even with nonzero xdg geometry.
        let x0 = i64::from(loc.x) + i64::from(parent_offset.x)
            - i64::from(kind.geometry().loc.x);
        let y0 = i64::from(loc.y) + i64::from(parent_offset.y)
            - i64::from(kind.geometry().loc.y);
        let cursor = popup.text_input_rectangle();
        let bbox = bbox_from_surface_tree(popup.wl_surface(), (0, 0));
        let caret = (
            bounded(x0 + i64::from(cursor.loc.x)),
            bounded(y0 + i64::from(cursor.loc.y)),
        );
        let floating=bbox.size.h>34;
        let anchor=if floating {self.keyboard_origin.unwrap_or((loc.x,loc.y))} else {caret};
        let output = self
            .space
            .outputs()
            .filter_map(|o| self.space.output_geometry(o))
            .find(|r| r.contains(Point::<i32, Logical>::from(anchor)))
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
        if floating {
            let (x,y)=self.keyboard_origin.map_or(((x_min+x_max)/2,y_max-24),
                |(x,y)|(i64::from(x)-x0,i64::from(y)-y0));
            popup.set_location((bounded(x.clamp(x_min,x_max)),bounded(y.clamp(y_min,y_max))).into());
            return true;
        }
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
// Keep both promoted and untouched elements in original top-first order.
// Rotate contiguous runs in place; no additional scene allocation.
fn promote_matching_runs<T>(scene:&mut [T],mut front:usize,matching:impl Fn(&T)->bool){
    let mut i=front;
    while i<scene.len(){
        if !matching(&scene[i]){i+=1;continue;}
        let start=i;i+=1;
        while i<scene.len()&&matching(&scene[i]){i+=1;}
        scene[front..i].rotate_right(i-start);front+=i-start;
    }
}
#[test]
fn ime_scene_promotion_keeps_upper_layers_and_stable_tree_order(){
    let mut scene=["system","tile-a","ime-a","ime-child","tile-b","ime-b","background"];
    promote_matching_runs(&mut scene,1,|e|e.starts_with("ime"));
    assert_eq!(scene,["system","ime-a","ime-child","ime-b","tile-a","tile-b","background"]);
    promote_matching_runs(&mut scene,1,|e|e.starts_with("ime"));
    assert_eq!(scene,["system","ime-a","ime-child","ime-b","tile-a","tile-b","background"]);
}
fn bounded(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

impl InputMethodHandler for MyWm {
    fn new_popup(&mut self, popup: PopupSurface) {
        if self.position_ime_popup(&popup) {
            if let Some(owner)=crate::session_domain::object_id(popup.wl_surface()){
                if let Some(protocol)=self.domain_protocols.get_mut(&owner.domain){
                    let _=protocol.popups.track_popup(PopupKind::InputMethod(popup));
                }
            }
        }
    }
    fn dismiss_popup(&mut self, popup: PopupSurface) {
        if self.keyboard_drag.as_ref().is_some_and(|drag|same_object(drag.popup.wl_surface(),popup.wl_surface())){self.keyboard_drag=None;}
        let kind = PopupKind::InputMethod(popup);
        if let Ok(root) = find_popup_root_surface(&kind) {
            let _ = PopupManager::dismiss_popup(&root, &kind);
        }
        self.cleanup_domain_popups();
        self.retired_buffers = true;
        self.refresh_ime_popup_pointer(Some(kind.wl_surface()));
    }
    fn popup_repositioned(&mut self, popup: PopupSurface) {
        if !self.position_ime_popup(&popup) {
            self.dismiss_popup(popup);
        } else { self.refresh_ime_popup_pointer(Some(popup.wl_surface())); }
    }
    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        if let Some(kind) = self.find_popup(parent) {
            return kind.geometry();
        }
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| same_object(t.wl_surface(),parent)))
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
        _state: &mut Self,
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
                Seat::<Self>::from_resource(&seat).filter(|s| crate::domain_seats::DomainSeats::owner(s)==Some(crate::session_domain::DomainId::INITIAL))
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
                let active=if state.isolation_enabled(){state.seat.clone()}else{seat.clone()};
                let handle = active.input_method().clone();
                if handle.forward_hardware_key(state, &active, &resource.id(), time, key, key_state) {
                    state.keyboard_delivery_pending=true;
                }
            }
            zwp_virtual_keyboard_v1::Request::Modifiers { .. } => {} // original hardware mods are sent with admitted event
            zwp_virtual_keyboard_v1::Request::Destroy => {}
            _ => {}
        }
    }
}
