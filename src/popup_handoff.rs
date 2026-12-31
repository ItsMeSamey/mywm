// The shell's popup_done is an instruction, not a receipt that the
// application's popup dispatcher has retired. Hold only genuine physical
// edges destined for that same client until its exact roles disappear.
use crate::resource_identity::{same_object};
use smithay::{
    backend::input::ButtonState,
    input::pointer::{MotionEvent, PointerHandle},
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::shell::xdg::PopupSurface,
};
use crate::state::MyWm;

type Pos = Point<f64, Logical>;
type Owner = (String, u32);
// Bounded by input edges rather than time: an unresponsive client never
// owns an unbounded backlog. A fresh unrelated target remains independent.
const MAX_EDGES: usize = 32;
struct PressTarget {
    surface: WlSurface,
    origin: Pos,
}
impl PressTarget {
    fn matches(&self, hit: Option<&(WlSurface,Pos)>) -> bool {
        self.surface.is_alive() && hit.is_some_and(|(surface,origin)|
            same_object(surface,&self.surface) && *origin==self.origin)
    }
    fn wire_hit(&self) -> (WlSurface,Pos) { (self.surface.clone(),self.origin) }
}
struct Edge {
    button: u32,
    state: ButtonState,
    time: u32,
    pos: Pos,
    // The first logical down of each independent physical aggregate owns
    // the exact surface and origin. Overlapping downs and their ups inherit
    // that receipt: ordinary Smithay ClickGrab pins focus until all ups.
    start: Option<PressTarget>,
}
#[derive(Default)]
struct ReplayGroup {
    held: usize,
    admitted: bool,
}
impl ReplayGroup {
    fn starts(&self,down:bool)->bool { down && self.held==0 }
    fn suppress(&mut self) { self.admitted=false; }
    fn edge(&mut self,down:bool,admit_start:bool)->bool {
        if down {
            if self.held==0 {self.admitted=admit_start;}
            self.held+=1;
            self.admitted
        } else {
            if self.held==0 {return false;}
            let admitted=self.admitted;
            self.held-=1;
            if self.held==0 {self.admitted=false;}
            admitted
        }
    }
}
struct Pending {
    root: WlSurface,
    target: WlSurface,
    target_root: WlSurface,
    origin: Pos,
    workspace: usize,
    roles: Vec<PopupSurface>,
    edges: Vec<Edge>,
    held: Vec<Owner>,
    latest_motion: Option<(Pos,u32)>,
}
#[derive(Default)]
pub(crate) struct PopupHandoff {
    pending: Option<Pending>,
    // Cancellation retires only the input, not the actual popup role.
    // A later action on that same still-closing client must not bypass it.
    retiring: Vec<PopupSurface>,
    // Undelivered holds must not leak a release into a new client.
    drain: Vec<Owner>,
    // When acknowledgement precedes physical up, the admitted aggregate
    // retains the actual physical device owners until their last release.
    delivered: Vec<Owner>,
}
fn update_owners(owners: &mut Vec<Owner>, device: &str, button: u32, down: bool) -> bool {
    let exact = owners.iter().position(|(d,b)| d == device && *b == button);
    if down {
        if exact.is_some() { return false; }
        let first = !owners.iter().any(|(_,b)| *b == button);
        owners.push((device.to_owned(),button));
        first
    } else {
        let Some(i) = exact else {return false;};
        owners.swap_remove(i);
        !owners.iter().any(|(_,b)| *b == button)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PendingButtonRoute {
    Forward,
    Consumed,
    CompositorGesture,
}

#[inline]
fn fresh_compositor_gesture(down:bool, held_empty:bool, button:u32,
    authorize:impl FnOnce()->bool) -> bool {
    down && held_empty && matches!(button,272|273) && authorize()
}

impl PopupHandoff {
    pub(crate) fn waiting(&self) -> bool { self.pending.is_some() }
    pub(crate) fn delivered_button_owned(&self,button:u32)->bool {
        self.delivered.iter().any(|(_,b)|*b==button)
    }
    fn cancel(&mut self) {
        if let Some(old) = self.pending.take() {
            self.drain.extend(old.held);
            self.retiring.extend(old.roles.into_iter().filter(PopupSurface::alive));
        }
    }
    fn take_roles(&mut self,target:&WlSurface)->Vec<PopupSurface> {
        let mut matching=Vec::new();
        self.retiring.retain(|role| {
            if !role.alive() {return false;}
            if crate::session_domain::same_client(role.wl_surface(),target) {
                matching.push(role.clone());false
            }else{true}
        });
        matching
    }
}
impl MyWm {
    pub(crate) fn begin_popup_handoff(&mut self, root: WlSurface,
        mut roles: Vec<PopupSurface>, hit: (WlSurface,Pos), pos: Pos,
        device: &str, button: u32, time: u32) -> bool {
        let (target,origin) = hit;
        let Some(target_root)=self.space.element_under(pos)
            .and_then(|(w,_)|w.toplevel()).map(|t|t.wl_surface().clone()) else {return false;};
        if !crate::session_domain::same_client(&target,&root) {return false;}
        self.popup_handoff.cancel();
        roles.extend(self.popup_handoff.take_roles(&target));
        if roles.is_empty() {return false;}
        self.popup_handoff.pending=Some(Pending {
            root,target:target.clone(),target_root,origin,workspace:self.active_workspace,roles,
            edges:vec![Edge{button,state:ButtonState::Pressed,time,pos,
                start:Some(PressTarget{surface:target,origin})}],
            held:vec![(device.to_owned(),button)],latest_motion:None,
        });
        // Send the dismissal now, before rendering or another hardware
        // event. Nothing from the withheld button has entered Smithay.
        self.keyboard_delivery_pending=true;
        true
    }
    pub(crate) fn retry_popup_handoff(&mut self,pointer:&PointerHandle<MyWm>,device:&str,button:u32,time:u32)->bool {
        if self.popup_handoff.retiring.is_empty() || pointer.is_grabbed() {return false;}
        let pos=pointer.current_location();
        let Some(hit)=self.surface_under(pos) else{return false;};
        if !self.popup_handoff.retiring.iter().any(|role|role.alive() && crate::session_domain::same_client(role.wl_surface(),&hit.0)) {return false;}
        // The earlier canceled queue is gone. Admit only this new, genuine
        // physical press against its own current exact target and live roles.
        self.begin_popup_handoff(hit.0.clone(),Vec::new(),hit,pos,device,button,time)
    }
    pub(crate) fn remember_popup_retirement(&mut self, roles: Vec<PopupSurface>) {
        self.popup_handoff.retiring.retain(PopupSurface::alive);
        for role in roles.into_iter().filter(PopupSurface::alive) {
            if !self.popup_handoff.retiring.iter().any(|old| same_object(old.wl_surface(),role.wl_surface())) {
                self.popup_handoff.retiring.push(role);
            }
        }
    }
    pub(crate) fn cancel_popup_handoff(&mut self) {
        self.popup_handoff.cancel();
    }
    pub(crate) fn popup_handoff_focus(&mut self, focus: &WlSurface) {
        if self.popup_handoff.pending.as_ref().is_some_and(|p| !same_object(&p.target_root,focus)) {
            self.cancel_popup_handoff();
        }
    }
    pub(crate) fn popup_handoff_modal(&mut self) {
        if self.modal_pointer_owner() { self.cancel_popup_handoff(); }
    }
    pub(crate) fn popup_handoff_button(&mut self, device:&str,button:u32,state:ButtonState,time:u32)->PendingButtonRoute {
        use PendingButtonRoute::*;
        let down=state==ButtonState::Pressed;
        if let Some(i)=self.popup_handoff.drain.iter().position(|(d,b)| d==device && *b==button) {
            if !down {self.popup_handoff.drain.swap_remove(i);}
            return Consumed;
        }
        if self.popup_handoff.delivered.iter().any(|(_,b)|*b==button) {
            // Physical aggregate is already admitted to the normal pointer
            // grab, including releases after the retirement acknowledgement.
            return if update_owners(&mut self.popup_handoff.delivered,device,button,down) {Forward}else{Consumed};
        }
        let Some(p)=self.popup_handoff.pending.as_ref() else{return Forward;};
        let Some(pointer)=self.pointer_seat().get_pointer() else {self.cancel_popup_handoff();return Forward;};
        let pos=pointer.current_location();
        let starts=down && p.held.is_empty();
        let hit=if starts {self.surface_under(pos)}else{None};
        let same=hit.as_ref().is_some_and(|(surface,_)|crate::session_domain::same_client(surface,&p.target));
        if starts && !same {
            // A later genuine action on an independent target need not
            // wait for this old client. It also retires the obsolete click.
            self.cancel_popup_handoff();
            self.refresh_workspace_pointer();
            return Forward;
        }
        // A completed withheld click has no physical owner left. A fresh
        // Super gesture on its client is a compositor action, not another
        // click to replay after popup destruction. Preserve every older
        // drain/delivered owner and do not steal an existing pointer grab.
        // Keep the queue intact until the ordinary compositor admission
        // point, after other established input owners have had their turn.
        if fresh_compositor_gesture(down,p.held.is_empty(),button,||
            self.interpretation_keyboard().modifier_state().logo
                && !pointer.is_grabbed() && !pointer.has_pressed_buttons()
                && !self.modal_pointer_owner() && !self.grab_owns_focus()
                && self.space.element_under(pos).is_some_and(|(w,_)|self.modal_focus(w)==*w)) {
            return CompositorGesture;
        }
        let p=self.popup_handoff.pending.as_mut().unwrap();
        if !down && !p.held.iter().any(|(d,b)|d==device&&*b==button) {return Forward;}
        let edge=update_owners(&mut p.held,device,button,down);
        if edge && p.edges.len()==MAX_EDGES {
            // Keep all currently physical holds as drains, no fabricated
            // down/up or queue growth behind a client that refuses retirement.
            self.cancel_popup_handoff();
            self.refresh_workspace_pointer();
            return Consumed;
        }
        if edge {
            let start=if starts {hit.map(|(surface,origin)|PressTarget{surface,origin})}else{None};
            p.edges.push(Edge{button,state,time,pos,start});
        }
        Consumed
    }
    // Keep the cursor's actual location current without delivering
    // movement ahead of its withheld press. Consecutive motion can be
    // coalesced; every physical button retains its own exact position.
    pub(crate) fn popup_handoff_motion(&mut self,pointer:&PointerHandle<MyWm>,pos:Pos,time:u32)->bool {
        let Some(p)=self.popup_handoff.pending.as_ref() else{return false;};
        if p.held.is_empty() && !self.surface_under(pos).is_some_and(|(s,_)|crate::session_domain::same_client(&s,&p.target)) {
            self.cancel_popup_handoff();
            return false;
        }
        pointer.set_location(pos);
        self.popup_handoff.pending.as_mut().unwrap().latest_motion=Some((pos,time));
        true
    }
    pub(crate) fn popup_handoff_remove_device(&mut self,device:&str) {
        if self.popup_handoff.pending.as_ref().is_some_and(|p|p.held.iter().any(|(d,_)|d==device)) {
            self.cancel_popup_handoff();
        }
        self.popup_handoff.drain.retain(|(d,_)|d!=device);
        let mut retired=Vec::new();
        self.popup_handoff.delivered.retain(|(d,b)| {
            if d==device {retired.push(*b);false}else{true}
        });
        retired.sort_unstable();retired.dedup();
        let time=self.start_time.elapsed().as_millis() as u32;
        retired.retain(|b|!self.popup_handoff.delivered_button_owned(*b));
        self.retire_lost_wire_buttons(retired,time);
    }
    /// The active pointer domain's last client disappeared. All previously
    /// delivered real physical holds must end locally on that exact seat;
    /// later hardware releases are consumed by the handoff drain.
    pub(crate) fn popup_handoff_retire_active_domain(&mut self)->Vec<u32>{
        self.cancel_popup_handoff();
        let delivered=std::mem::take(&mut self.popup_handoff.delivered);
        let mut buttons=delivered.iter().map(|(_,button)|*button).collect::<Vec<_>>();
        buttons.sort_unstable();buttons.dedup();
        self.popup_handoff.drain.extend(delivered);buttons
    }

    pub(crate) fn popup_handoff_suspend(&mut self) {
        self.cancel_popup_handoff();
        let owners=std::mem::take(&mut self.popup_handoff.delivered);
        let mut buttons=owners.into_iter().map(|(_,b)|b).collect::<Vec<_>>();
        buttons.sort_unstable();buttons.dedup();
        let time=self.start_time.elapsed().as_millis() as u32;
        self.retire_lost_wire_buttons(buttons,time);
        self.popup_handoff.drain.clear();
    }

    // Called only after actual Wayland dispatch has returned, never while
    // Smithay is still holding a resource-destruction/request lock.
    pub(crate) fn retire_popup_handoff_if_ready(&mut self) {
        // Only an actual Wayland dispatch can retire old resource receipts.
        if !self.popup_handoff.retiring.is_empty() {
            self.popup_handoff.retiring.retain(PopupSurface::alive);
        }
        let Some(p)=self.popup_handoff.pending.as_ref() else{return;};
        let valid=!self.modal_pointer_owner() && p.workspace==self.active_workspace
            && p.root.is_alive() && p.target.is_alive()
            && self.surface_under(p.edges[0].pos).as_ref().is_some_and(|(s,origin)|same_object(s,&p.target)&&*origin==p.origin);
        if !valid {self.cancel_popup_handoff();self.refresh_workspace_pointer();return;}
        if p.roles.iter().any(PopupSurface::alive) {return;}
        let p=self.popup_handoff.pending.take().unwrap();
        let Some(pointer)=self.pointer_seat().get_pointer() else {self.popup_handoff.drain.extend(p.held);return;};
        if pointer.is_grabbed() {
            self.popup_handoff.drain.extend(p.held);
            return;
        }
        let actual_pos=pointer.current_location();
        let Some(window)=self.space.element_under(p.edges[0].pos).map(|(w,_)|w.clone()) else {
            self.popup_handoff.drain.extend(p.held);return;
        };
        if !self.focus_client(&window,SERIAL_COUNTER.next_serial(),true) {
            self.popup_handoff.drain.extend(p.held);self.refresh_workspace_pointer();return;
        }
        if !self.surface_under(p.edges[0].pos).as_ref().is_some_and(|(s,origin)|same_object(s,&p.target)&&*origin==p.origin) {
            self.popup_handoff.drain.extend(p.held);self.refresh_workspace_pointer();return;
        }
        // Allocate serials at the normal wire dispatch boundary, after any
        // newer focus/enter serial. Preserve actual hardware times/positions.
        let mut last_pos=None;
        let mut replay=ReplayGroup::default();
        let mut owner:Option<&PressTarget>=None;
        let mut wire_held=Vec::new();
        for edge in &p.edges {
            let down=edge.state==ButtonState::Pressed;
            let starts=replay.starts(down);
            let mut admit_start=false;
            if starts {
                owner=edge.start.as_ref();
                if let Some(target)=owner.filter(|target| !pointer.is_grabbed()
                    && target.matches(self.surface_under(edge.pos).as_ref())) {
                    // A new click requires its own exact receipt even at a
                    // repeated coordinate. Never send a stale press to a
                    // replacement surface or to a moved surface's new origin.
                    pointer.motion(self,Some(target.wire_hit()),&MotionEvent{
                        location:edge.pos,serial:SERIAL_COUNTER.next_serial(),time:edge.time});
                    pointer.frame(self);
                    last_pos=Some(edge.pos);
                    admit_start=target.surface.is_alive() && !pointer.is_grabbed()
                        && pointer.current_focus().as_ref().is_some_and(|s|same_object(s,&target.surface));
                }
            } else if replay.admitted {
                // During an admitted aggregate normal ClickGrab owns all
                // overlapping downs and releases. Motion cannot retarget.
                // If that exact logical grab unexpectedly ended, retire
                // only already wired buttons locally and suppress the rest.
                let owns=|target:&PressTarget| target.surface.is_alive()
                    && pointer.current_focus().as_ref().is_some_and(|s|same_object(s,&target.surface))
                    && pointer.with_grab(|_,grab| {
                        grab.downcast_ref::<smithay::input::pointer::ClickGrab<MyWm>>()?;
                        Some(target.matches(grab.start_data().focus.as_ref()))
                    }).flatten().unwrap_or(false);
                if let Some(target)=owner.filter(|target|owns(target)) {
                    if last_pos!=Some(edge.pos) {
                        pointer.motion(self,Some(target.wire_hit()),&MotionEvent{
                            location:edge.pos,serial:SERIAL_COUNTER.next_serial(),time:edge.time});
                        pointer.frame(self);
                        last_pos=Some(edge.pos);
                    }
                }
                if !owner.is_some_and(owns) {
                    self.retire_lost_wire_buttons(std::mem::take(&mut wire_held),edge.time);
                    replay.suppress();
                    last_pos=None;
                }
            }
            if !replay.edge(down,admit_start) {continue;}
            if self.implicit_popup_press.as_mut().is_some_and(|press| !press.observe_button(edge.button,down)) {
                self.implicit_popup_press=None;
            }
            self.dispatch_pointer_wire_button(&pointer,edge.button,edge.state,SERIAL_COUNTER.next_serial(),edge.time);
            if down {wire_held.push(edge.button);}else{wire_held.retain(|b|*b!=edge.button);}
        }
        // Only the final aggregate can still own physical holds. A stale
        // one never entered Smithay: drain its exact device ups, no synthetic
        // release or ownership transfer. Earlier healthy groups survive.
        if replay.admitted {self.popup_handoff.delivered.extend(p.held);}
        else {self.popup_handoff.drain.extend(p.held);}
        let hit=self.surface_under(actual_pos);
        if last_pos!=Some(actual_pos) || (!pointer.is_grabbed()
            && !crate::resource_identity::same_optional(pointer.current_focus().as_ref(),hit.as_ref().map(|(surface,_)|surface))) {
            let time=p.latest_motion.map(|(_,t)|t).unwrap_or_else(||self.start_time.elapsed().as_millis() as u32);
            pointer.motion(self,hit,&MotionEvent{location:actual_pos,serial:SERIAL_COUNTER.next_serial(),time});
            pointer.frame(self);
        }
        self.refresh_pointer_protocol();
        self.keyboard_delivery_pending=true;
    }
}
#[test]
fn deferred_button_owners_keep_last_physical_release_and_no_duplicates() {
    let mut held=Vec::new();
    assert!(update_owners(&mut held,"a",273,true));
    assert!(!update_owners(&mut held,"a",273,true));
    assert!(!update_owners(&mut held,"b",273,true));
    assert!(update_owners(&mut held,"a",272,true));
    assert!(!update_owners(&mut held,"c",273,false));
    assert!(!update_owners(&mut held,"a",273,false));
    assert!(update_owners(&mut held,"b",273,false));
    assert!(update_owners(&mut held,"a",272,false));
    assert!(held.is_empty());
}

#[test]
fn independent_stale_group_drops_only_its_edges() {
    let mut replay=ReplayGroup::default();
    assert!(replay.starts(true));
    assert!(replay.edge(true,true));
    assert!(replay.edge(false,false));
    assert!(replay.starts(true));
    assert!(!replay.edge(true,false));
    assert!(!replay.edge(false,true));
    assert!(replay.starts(true));
    assert!(replay.edge(true,true));
    assert!(replay.edge(false,false));
    assert_eq!(replay.held,0);
    assert!(!replay.admitted);
}
#[test]
fn overlapping_click_grab_edges_keep_first_group_disposition() {
    for first in [false,true] {
        let mut replay=ReplayGroup::default();
        assert_eq!(replay.edge(true,first),first);
        // Another physical button down over a different hit is not an
        // independent click while the first is held.
        assert!(!replay.starts(true));
        assert_eq!(replay.edge(true,!first),first);
        assert_eq!(replay.edge(false,!first),first);
        assert_eq!(replay.held,1);
        assert_eq!(replay.admitted,first);
        assert_eq!(replay.edge(false,!first),first);
        assert!(replay.starts(true));
        assert!(!replay.admitted);
        assert!(!replay.edge(false,true));
    }
}
#[test]
fn stale_shared_button_holds_are_drained_not_delivered() {
    let mut owners=Vec::new();
    let mut replay=ReplayGroup::default();
    assert!(update_owners(&mut owners,"a",273,true));
    assert!(!replay.edge(true,false));
    assert!(!update_owners(&mut owners,"b",273,true));
    assert!(update_owners(&mut owners,"a",272,true));
    assert!(!replay.edge(true,true));
    assert!(!update_owners(&mut owners,"a",273,false));
    assert!(update_owners(&mut owners,"a",272,false));
    assert!(!replay.edge(false,true));
    // Only the exact remaining device owner needs a local drain.
    assert_eq!(owners,vec![(String::from("b"),273)]);
    assert_eq!(replay.held,1);
    assert!(!replay.admitted);
    assert!(update_owners(&mut owners,"b",273,false));
    assert!(!replay.edge(false,true));
    assert!(owners.is_empty());
    assert!(replay.starts(true));
}
#[test]
fn lost_admitted_group_suppresses_remaining_edges_and_next_group_is_independent() {
    let mut replay=ReplayGroup::default();
    assert!(replay.edge(true,true));
    assert!(replay.edge(true,false));
    replay.suppress();
    assert!(!replay.edge(false,true));
    assert_eq!(replay.held,1);
    assert!(!replay.admitted);
    assert!(!replay.edge(false,true));
    assert!(replay.edge(true,true));
    assert!(replay.admitted);
    assert_eq!(replay.held,1);
}

#[test]
fn pending_super_preemption_requires_fresh_unheld_compositor_button() {
    for down in [false,true] {
        for empty in [false,true] {
            for button in [272,273,274,275,0] {
                for logo in [false,true] {
                    for free in [false,true] {
                        let mut checked=false;
                        assert_eq!(fresh_compositor_gesture(down,empty,button,|| {
                            checked=true;
                            logo && free
                        }),down && empty && (button==272||button==273) && logo && free);
                        assert_eq!(checked,down && empty && (button==272||button==273));
                    }
                }
            }
        }
    }
}
