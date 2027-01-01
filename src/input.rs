use crate::resource_identity::{same_object,same_optional};
use crate::state::{PanelDrag, SettingDragOwner};
use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Device, Event, GestureBeginEvent,
        GestureEndEvent, GestureSwipeUpdateEvent, GesturePinchUpdateEvent, InputBackend, InputEvent, KeyboardKeyEvent,
        PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    input::{
        keyboard::FilterResult,
        pointer::{self as pt, AxisFrame, ButtonEvent, MotionEvent, RelativeMotionEvent},
    },
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Serial, SERIAL_COUNTER},
    wayland::input_method::InputMethodSeat,
};

use crate::state::MyWm;
use mywm::ui::{DISPLAY_MODE_ROW, DISPLAY_CONFIRM_ROW};
use crate::pointer_protocol::ClientGesture;

type ImplicitPress = crate::focus_policy::ImplicitPopupPress<Serial, crate::session_domain::DomainObjectId>;

// The public handle only exposes its first implicit-grab serial. Validate
// the exact current ClickGrab, live start surface and actual focused
// surface, never just the client name or a numerical button/serial guess.
pub(crate) fn implicit_popup_owner(pointer: &pt::PointerHandle<MyWm>,
    press: &ImplicitPress) -> Option<WlSurface> {
    let focus = pointer.current_focus()?.clone();
    if !focus.is_alive() { return None; }
    pointer.with_grab(|serial, grab| {
        grab.downcast_ref::<pt::ClickGrab<MyWm>>()?;
        let start = grab.start_data();
        let (owner, _) = start.focus.as_ref()?;
        let identity = crate::session_domain::object_id(owner)?;
        (crate::session_domain::same_object(owner, &focus) && owner.is_alive()
            && press.owns_click(serial, &identity, start.button)).then(|| owner.clone())
    }).flatten()
}

// Bare F6 is the user's independent microphone shortcut; modified F6
// remains available to clients. The physical mic media key has the same
// semantic action. Never route either into media seek or speaker mute.
fn mic_shortcut(sym:u32,modified:bool)->bool{sym==0x1008ffb2||(sym==0xffc3&&!modified)}
fn media_seek_delta(sym:u32)->Option<i64>{(sym==0xffc4).then_some(10_000_000)}
fn media_transport_hit(x: f64, y: f64, multiple: bool) -> bool {
    // The single-player play button starts at y=301, below the player selector.
    let top = if multiple { 304. } else { 301. };
    (250.0..388.).contains(&x) && (top..354.).contains(&y)
}
#[test]
fn media_transport_includes_play_button_and_excludes_selector_and_seek_bar() {
    assert!(media_transport_hit(321., 302., false));
    assert!(!media_transport_hit(321., 302., true));
    assert!(media_transport_hit(321., 328., true));
    assert!(!media_transport_hit(321., 354., false));
    assert!(!media_transport_hit(240., 320., false));
}
// A deliberate press asks for an exact level even if the cache agrees.
// Drag motion, including repeated samples at a clamped edge, stays deduplicated.
fn slider_write(i:usize, previous:Option<u8>, target:u8, press:bool)->bool{
    previous!=Some(target) || (i==2 && press)
}
#[test]
fn speaker_press_reasserts_cached_levels_without_drag_spam(){
    for level in [0,42,100,200] {
        assert!(slider_write(2,Some(level),level,true));
        assert!(!slider_write(2,Some(level),level,false));
        assert!(!slider_write(0,Some(level),level,true));
    }
    assert!(slider_write(2,Some(60),61,false));
}
fn volume_boundary_target(previous:Option<u8>,delta:i32)->Option<u8>{
    match previous{Some(0) if delta<0=>Some(0),Some(200) if delta>0=>Some(200),_=>None}
}
#[test]
fn volume_boundary_reissues_exact_absolute_target_even_when_cached(){
    assert_eq!(volume_boundary_target(Some(0),-5),Some(0));
    assert_eq!(volume_boundary_target(Some(200),5),Some(200));
    assert_eq!(volume_boundary_target(Some(198),5),None);
    assert_eq!(volume_boundary_target(Some(50),5),None);
    assert_eq!(volume_boundary_target(None,-5),None);
}
#[test]
fn microphone_shortcut_has_priority_over_media_panel(){
    assert!(mic_shortcut(0xffc3,false));assert!(!mic_shortcut(0xffc3,true));
    assert!(mic_shortcut(0x1008ffb2,false));assert!(!mic_shortcut(0x1008ff12,false));
    assert_eq!(media_seek_delta(0xffc3),None);
    assert_eq!(media_seek_delta(0x1008ffb2),None);
    assert_eq!(media_seek_delta(0xffc4),Some(10_000_000));
}

// A pointer click cannot bypass the shared focus/modal admission.
fn click_drag_admitted(focus_accepted: bool, exclusive_keyboard_grab: bool, exact_clicked_target: bool) -> bool {
    focus_accepted && !exclusive_keyboard_grab && exact_clicked_target
}
fn blank_deactivation_admitted(grabbed: bool, no_focus: bool) -> bool {
    !grabbed && no_focus
}
#[test]
fn click_activation_cannot_bypass_refused_keyboard_or_modal_focus() {
    assert!(click_drag_admitted(true,false,true));
    assert!(!click_drag_admitted(false,false,true));
    assert!(!click_drag_admitted(true,false,false));
    assert!(!click_drag_admitted(false,false,false));
    assert!(!click_drag_admitted(true,true,true));
    assert!(blank_deactivation_admitted(false,true));
    assert!(!blank_deactivation_admitted(true,true));
    assert!(!blank_deactivation_admitted(false,false));
    assert!(!blank_deactivation_admitted(true,false));
}

// Smithay tracks one pressed state per mapped seat key, not per device.
// Keep physical mic ownership (device + raw key) separately, with the
// original mapped key until that aggregate seat press is retired. A
// repeat or a second keyboard holding the same seat key cannot toggle
// again or release the other keyboard's ownership.
#[derive(Default)]
pub(crate) struct PhysicalKeys {
    held: Vec<(String,u32,u32)>,
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
enum MicKeyRoute { Forward, Consume, Release(u32) }
impl PhysicalKeys {
    fn is_empty(&self)->bool{self.held.is_empty()}
    fn begin(&mut self,device:String,raw:u32,mapped:u32)->bool{
        if self.held.iter().any(|(id,key,_)|id==&device&&*key==raw){return false;}
        self.held.push((device,raw,mapped));true
    }
    fn route(&mut self,device:&str,raw:u32,mapped:u32,press:bool)->MicKeyRoute{
        let exact=self.held.iter().position(|(id,key,_)|id==device&&*key==raw);
        if let Some(i)=exact{
            if press{return MicKeyRoute::Consume;}
            let (_,_,owned)=self.held.swap_remove(i);
            return if self.held.iter().any(|(_,_,key)|*key==owned){MicKeyRoute::Consume}
                else{MicKeyRoute::Release(owned)};
        }
        if !self.held.iter().any(|(_,_,key)|*key==mapped){return MicKeyRoute::Forward;}
        if press{
            // An additional physical hold joins the already intercepted
            // seat key; no duplicate down reaches XKB or the clients.
            self.held.push((device.to_owned(),raw,mapped));
        }
        // An unrelated release has no claim on the aggregate.
        MicKeyRoute::Consume
    }
    /// Only the first physical down and last physical up of a mapped seat
    /// key reach XKB. A release must name an exact outstanding raw/device
    /// owner, even if the device's mapping changed while held.
    fn edge(&mut self,device:String,raw:u32,mapped:u32,press:bool)->Option<u32>{
        if press {
            if self.held.iter().any(|(id,key,_)|id==&device&&*key==raw){return None;}
            let first=!self.held.iter().any(|(_,_,key)|*key==mapped);
            self.held.push((device,raw,mapped));
            return first.then_some(mapped);
        }
        let i=self.held.iter().position(|(id,key,_)|id==&device&&*key==raw)?;
        let (_,_,owned)=self.held.swap_remove(i);
        (!self.held.iter().any(|(_,_,key)|*key==owned)).then_some(owned)
    }
    // A special consumed press owns its own physical lifetime.
    fn forget(&mut self,device:&str,raw:u32){
        if let Some(i)=self.held.iter().position(|(id,key,_)|id==device&&*key==raw){
            self.held.swap_remove(i);
        }
    }
    fn drain(&mut self)->Vec<u32>{
        let mut keys:Vec<_>=self.held.drain(..).map(|(_,_,key)|key).collect();
        keys.sort_unstable();keys.dedup();keys
    }
    fn remove_device(&mut self,device:&str)->Vec<u32>{
        let mut retired=Vec::new();
        self.held.retain(|(id,_,mapped)|{
            if id==device{retired.push(*mapped);false}else{true}
        });
        retired.retain(|mapped|!self.held.iter().any(|(_,_,key)|key==mapped));
        retired.sort_unstable();retired.dedup();retired
    }
}
#[test]
fn mic_key_repeat_and_same_mapped_key_on_two_devices_keep_exact_ownership(){
    use MicKeyRoute::*;
    let mut keys=PhysicalKeys::default();
    assert!(keys.begin("keyboard-a".into(),41,75));
    assert!(!keys.begin("keyboard-a".into(),41,75));
    assert_eq!(keys.route("keyboard-a",41,75,true),Consume);
    assert_eq!(keys.route("keyboard-b",41,75,true),Consume);
    assert_eq!(keys.route("unrelated",41,75,false),Consume);
    assert_eq!(keys.route("unrelated",82,82,true),Forward);
    // Even if remapping changes while held, release the original seat key.
    assert_eq!(keys.route("keyboard-a",41,82,false),Consume);
    assert_eq!(keys.route("keyboard-b",41,75,true),Consume);
    assert_eq!(keys.route("keyboard-b",41,75,false),Release(75));
    assert!(keys.is_empty());
    assert_eq!(keys.route("keyboard-a",41,75,true),Forward);
    assert!(keys.begin("keyboard-a".into(),41,75));
}
#[test]
fn mic_key_unplug_retires_only_last_physical_owner_and_no_stale_next_press(){
    use MicKeyRoute::*;
    let mut keys=PhysicalKeys::default();
    assert!(keys.begin("keyboard-a".into(),41,75));
    assert!(keys.begin("keyboard-a".into(),42,190));
    assert_eq!(keys.route("keyboard-b",61,75,true),Consume);
    assert!(keys.remove_device("unrelated").is_empty());
    assert_eq!(keys.remove_device("keyboard-a"),vec![190]);
    assert_eq!(keys.route("keyboard-b",61,75,true),Consume);
    assert_eq!(keys.remove_device("keyboard-b"),vec![75]);
    assert!(keys.is_empty());
    assert!(keys.remove_device("keyboard-b").is_empty());
    // A new device may reuse an old backend id; no stale owner remains.
    assert_eq!(keys.route("keyboard-b",61,75,true),Forward);
    assert!(keys.begin("keyboard-b".into(),61,75));
    assert_eq!(keys.route("keyboard-b",61,75,false),Release(75));
}

#[test]
fn ordinary_device_edges_keep_one_mapped_seat_press(){
    let mut keys=PhysicalKeys::default();
    let a="a".to_owned();let b="b".to_owned();
    assert_eq!(keys.edge(a.clone(),38,101,true),Some(101));
    assert_eq!(keys.edge(a.clone(),38,101,true),None);
    assert_eq!(keys.edge(b.clone(),55,101,true),None);
    assert_eq!(keys.edge("foreign".into(),38,101,false),None);
    assert_eq!(keys.edge(a.clone(),38,222,false),None);
    assert_eq!(keys.edge(b.clone(),55,222,false),Some(101));
    assert_eq!(keys.edge(b.clone(),55,101,false),None);
    assert_eq!(keys.edge(a.clone(),38,101,true),Some(101));
    assert_eq!(keys.edge(b.clone(),55,101,true),None);
    assert_eq!(keys.edge(a.clone(),39,102,true),Some(102));
    assert_eq!(keys.remove_device(&a),vec![102]);
    assert_eq!(keys.remove_device(&b),vec![101]);
    assert_eq!(keys.edge(a.clone(),38,101,true),Some(101));
    assert_eq!(keys.edge(b,55,101,true),None);
    assert_eq!(keys.drain(),vec![101]);
    assert_eq!(keys.edge(a,38,101,false),None);
}

// Physical button identity only for raw edges actually delivered to Smithay.
// The seat has one logical pressed state per button code. Do not change
// compositor-gesture initiating device or deferred popup ownership.
#[derive(Default)]
pub(crate) struct WirePointerButtons {
    held:Vec<(String,u32,crate::session_domain::DomainId)>,
    // A disconnected domain's actual physical down cannot be replayed on
    // another client. Suppress only those matching later device releases.
    retired:Vec<(String,u32)>,
}
impl WirePointerButtons {
    pub(crate) fn owner(&self,button:u32)->Option<crate::session_domain::DomainId>{self.held.iter().find(|(_,b,_)|*b==button).map(|(_,_,owner)|*owner)}
    // Consume additional same-code owners locally, forwarding only the last
    // exact held owner's release through its real pointer/grab.
    fn consume_existing(&mut self, device:&str, button:u32, pressed:bool)->bool {
        if let Some(index)=self.retired.iter().position(|(d,b)|d==device&&*b==button){
            if !pressed{self.retired.swap_remove(index);}return true;
        }
        let Some(owner)=self.owner(button)else{return false;};
        let exact=self.held.iter().position(|(d,b,_)|d==device&&*b==button);
        if pressed {
            if exact.is_none(){self.held.push((device.to_owned(),button,owner));}
            return true;
        }
        let Some(index)=exact else{return true;};
        self.held.swap_remove(index);
        self.owns(button)
    }
    fn owns(&self,button:u32)->bool {self.owner(button).is_some()}
    fn remove_device(&mut self,device:&str)->Vec<u32> {
        self.retired.retain(|(d,_)|d!=device);
        let mut retired=Vec::new();
        self.held.retain(|(d,b,_)|if d==device {retired.push(*b);false}else{true});
        retired.sort_unstable();retired.dedup();retired.retain(|b|!self.owns(*b));retired
    }
    fn drain(&mut self)->Vec<u32> {
        self.retired.clear();
        let mut retired=std::mem::take(&mut self.held).into_iter().map(|(_,b,_)|b).collect::<Vec<_>>();
        retired.sort_unstable();retired.dedup();retired
    }
    #[cfg(test)]
    fn record_forwarded(&mut self,device:String,button:u32,state:ButtonState){self.record_forwarded_domain(device,button,state,crate::session_domain::DomainId::INITIAL);}
    fn record_forwarded_domain(&mut self,device:String,button:u32,state:ButtonState,domain:crate::session_domain::DomainId){
        if state==ButtonState::Pressed {
            debug_assert!(self.held.iter().all(|(_,b,_)|*b!=button));
            if self.held.iter().all(|(d,b,_)|*b!=button||d!=&device){self.held.push((device,button,domain));}
        }
    }
    pub(crate) fn suppress_press(&mut self,device:String,button:u32){if !self.retired.iter().any(|(d,b)|d==&device&&*b==button){self.retired.push((device,button));}}
    pub(crate) fn retire_domain(&mut self,domain:crate::session_domain::DomainId)->Vec<u32>{
        let mut buttons=Vec::new();let retired=&mut self.retired;
        self.held.retain(|(device,button,owner)|if *owner==domain{buttons.push(*button);retired.push((device.clone(),*button));false}else{true});
        buttons.sort_unstable();buttons.dedup();buttons
    }
}
#[test]
fn actual_wire_button_retains_other_physical_owner_until_last_release() {
    for button in [272,273] {
        for first in ["a","b"] {
            let last=if first=="a"{"b"}else{"a"};
            let mut owners=WirePointerButtons::default();
            assert!(!owners.consume_existing("a",button,true));
            // A withheld or compositor-local edge never acquires wire ownership.
            assert!(!owners.consume_existing("a",button,false));
            assert!(!owners.consume_existing("a",button,true));
            owners.record_forwarded("a".into(),button,ButtonState::Pressed);
            assert!(owners.consume_existing("a",button,true));
            assert!(owners.consume_existing("b",button,true));
            assert!(owners.consume_existing("unrelated",button,false));
            assert!(!owners.consume_existing("unrelated",button+7,false));
            assert!(owners.consume_existing(first,button,false));
            assert!(owners.consume_existing(first,button,false));
            assert!(!owners.consume_existing(last,button,false));
            assert!(owners.held.is_empty());
            assert!(!owners.consume_existing("a",button,true));
        }
    }
}

#[test]
fn removed_wire_owner_retires_only_its_last_logical_button() {
    for first in ["a","b"] {
        let last=if first=="a"{"b"}else{"a"};
        let mut owners=WirePointerButtons::default();
        owners.record_forwarded("a".into(),272,ButtonState::Pressed);
        assert!(owners.consume_existing("b",272,true));
        owners.record_forwarded("a".into(),273,ButtonState::Pressed);
        let removed=owners.remove_device(first);
        assert_eq!(removed,if first=="a"{vec![273]}else{vec![]});
        assert!(owners.owns(272));
        assert_eq!(owners.remove_device(last),if first=="a"{vec![272]}else{vec![272,273]});
        assert!(owners.drain().is_empty());
    }
    let mut owners=WirePointerButtons::default();
    owners.record_forwarded("a".into(),272,ButtonState::Pressed);
    assert!(owners.consume_existing("b",272,true));
    owners.record_forwarded("b".into(),273,ButtonState::Pressed);
    assert_eq!(owners.drain(),vec![272,273]);
}

#[test]
fn disconnected_wire_domain_swallows_only_its_real_held_releases(){
    let mut ids=crate::session_domain::DomainIds::default();let one=ids.next().unwrap();let two=ids.next().unwrap();
    let mut owners=WirePointerButtons::default();
    owners.record_forwarded_domain("a".into(),272,ButtonState::Pressed,one);
    assert!(owners.consume_existing("b",272,true));assert_eq!(owners.owner(272),Some(one));
    owners.record_forwarded_domain("c".into(),273,ButtonState::Pressed,two);
    assert_eq!(owners.retire_domain(one),vec![272]);assert_eq!(owners.owner(273),Some(two));
    assert!(owners.consume_existing("a",272,false));assert!(owners.consume_existing("b",272,false));
    assert!(!owners.consume_existing("c",272,true));assert!(!owners.consume_existing("c",273,false));
}

// A compositor-consumed press has never entered Smithay's physical
// pressed set. Its exact device/button release must stay local, even if
// workspace, lock, owner or modal transitions retire the visual Drag.
#[derive(Default)]
pub(crate) struct CompositorDragButtons {
    owner: Option<(String, u32)>,
    held: Vec<(String, u32)>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CompositorButton { Forward, Consume, Finish }
impl CompositorDragButtons {
    fn begin(&mut self, device: String, button: u32) {
        let key = (device, button);
        if !self.held.contains(&key) { self.held.push(key.clone()); }
        self.owner = Some(key);
    }
    fn route(&mut self, device: &str, button: u32, press: bool, active: bool) -> CompositorButton {
        if !active { self.owner = None; }
        if let Some(i) = self.held.iter().position(|(id, code)| id == device && *code == button) {
            if !press {
                let key = self.held.swap_remove(i);
                if self.owner.as_ref() == Some(&key) {
                    self.owner = None;
                    return CompositorButton::Finish;
                }
            }
            return CompositorButton::Consume;
        }
        if press && active {
            // Secondary presses suppressed during the move need their own
            // paired releases, even after the initiating button finishes.
            self.held.push((device.to_owned(), button));
            return CompositorButton::Consume;
        }
        CompositorButton::Forward
    }
    fn remove_device(&mut self, device: &str) -> bool {
        self.held.retain(|(id, _)| id != device);
        if self.owner.as_ref().is_some_and(|(id, _)| id == device) {
            self.owner = None;
            true
        } else { false }
    }
}
#[test]
fn ordinary_button_routing_borrows_the_backend_id() {
    let mut drag = CompositorDragButtons::default();
    let mut wire = WirePointerButtons::default();
    let device = std::hint::black_box("event12");
    let counts = crate::render::cache_tests::count_allocations(|| {
        for _ in 0..100 {
            for pressed in [true, false] {
                assert!(!wire.consume_existing(device, 273, pressed));
                assert_eq!(drag.route(device, 273, pressed, false), CompositorButton::Forward);
            }
        }
    });
    assert_eq!(counts, [0; 3]);
}

#[test]
fn compositor_drag_press_lifetime_outlives_visual_and_other_devices() {
    use CompositorButton::*;
    let mut b = CompositorDragButtons::default();
    let key = |id: &str| id.to_string();
    b.begin(key("mouse"), 272);
    assert_eq!(b.route("mouse",273,true,true), Consume);
    assert_eq!(b.route("different",272,false,true), Forward);
    assert_eq!(b.route("mouse",272,false,true), Finish);
    assert_eq!(b.route("different",273,false,false), Forward);
    assert_eq!(b.route("mouse",273,false,false), Consume);
    assert_eq!(b.route("mouse",272,true,false), Forward);
    assert_eq!(b.route("mouse",272,false,false), Forward);
    b.begin(key("mouse"),273);
    // A workspace/modal clears the visual before releasing. A different
    // client grab or new compositor owner cannot inherit that release.
    assert_eq!(b.route("different",272,true,false), Forward);
    b.begin(key("different"),272);
    assert_eq!(b.route("mouse",273,false,true), Consume);
    assert_eq!(b.route("different",272,false,true), Finish);
    b.begin(key("mouse"),272);
    assert!(!b.remove_device("different"));
    assert!(b.remove_device("mouse"));
    assert_eq!(b.route("mouse",272,true,false), Forward);
}

// The native LED owner and shortcut interpretation must choose the same
// physical keyboard. Without independent domains the existing seat owns both.
fn interpretation_keyboard_for<D:smithay::input::SeatHandler+'static>(
    physical:Option<&smithay::input::Seat<D>>,active:&smithay::input::Seat<D>,
)->smithay::input::keyboard::KeyboardHandle<D>{
    physical.and_then(|seat|seat.get_keyboard()).or_else(||active.get_keyboard()).expect("physical keyboard")
}

#[cfg(test)]
mod interpretation_led_tests {
    use super::interpretation_keyboard_for;
    use smithay::{input::{SeatHandler,SeatState,keyboard::KeyboardHandle},
        backend::input::KeyState,reexports::wayland_server::protocol::wl_surface::WlSurface};
    struct TestState{seats:SeatState<Self>}
    impl SeatHandler for TestState{
        type KeyboardFocus=WlSurface;
        type PointerFocus=WlSurface;
        type TouchFocus=WlSurface;
        fn seat_state(&mut self)->&mut SeatState<Self>{&mut self.seats}
    }
    fn caps(state:&mut TestState,k:&KeyboardHandle<TestState>){
        // XKB keycode 66 is evdev KEY_CAPSLOCK (58) + 8.
        for edge in [KeyState::Pressed,KeyState::Released]{
            k.input_intercept(state,66u32.into(),edge,|_,_,_|());
        }
    }
    #[test]
    fn physical_leds_do_not_follow_an_independent_logical_bank(){
        let mut state=TestState{seats:SeatState::new()};
        let mut physical=state.seats.new_seat("physical");
        let mut normal=state.seats.new_seat("normal");
        let mut special=state.seats.new_seat("special");
        let pk=physical.add_keyboard(Default::default(),190,40).unwrap();
        let nk=normal.add_keyboard(Default::default(),190,40).unwrap();
        let sk=special.add_keyboard(Default::default(),190,40).unwrap();
        let initially=pk.led_state();
        assert_eq!(initially,nk.led_state());
        assert_eq!(initially,sk.led_state());
        caps(&mut state,&pk);caps(&mut state,&nk);
        let on=pk.led_state();
        assert_ne!(initially,on);
        assert_eq!(on,nk.led_state());
        assert_eq!(initially,sk.led_state());
        assert_eq!(on,interpretation_keyboard_for(Some(&physical),&normal).led_state());
        assert_eq!(on,interpretation_keyboard_for(Some(&physical),&special).led_state());
        // A physical toggle in the other logical bank produces opposite
        // historical logical LEDs without moving the physical authority.
        caps(&mut state,&pk);caps(&mut state,&sk);
        assert_eq!(initially,pk.led_state());
        assert_eq!(on,sk.led_state());
        assert_eq!(initially,interpretation_keyboard_for(Some(&physical),&special).led_state());
        assert_eq!(initially,interpretation_keyboard_for(Some(&physical),&normal).led_state());
        // Legacy mode has no separate physical seat and is unchanged.
        assert_eq!(on,interpretation_keyboard_for(None,&special).led_state());
        assert_eq!(on,interpretation_keyboard_for(None,&normal).led_state());
    }
}

impl MyWm {
    pub(crate) fn interpretation_keyboard(&self)->smithay::input::keyboard::KeyboardHandle<Self>{
        interpretation_keyboard_for(self.physical_keyboard_seat.as_ref(),&self.seat)
    }
    /// Enable only when independent domains are admitted. Existing single
    /// display remains one XKB state and incurs no extra hardware processing.
    pub(crate) fn init_physical_keyboard(&mut self)->Result<(),smithay::input::keyboard::Error>{
        let seat=self.physical_keyboard_seat.get_or_insert_with(||self.seat_state.new_seat("mywm-physical"));
        if seat.get_keyboard().is_none(){
            seat.add_keyboard(Default::default(),self.input_config.repeat_delay,self.input_config.repeat_rate)?;
        }
        Ok(())
    }
    /// The interpretation step already saw this physical key. In isolated
    /// mode update XKB only on the exact receiving logical seat; hidden
    /// domains never receive a new key. A matching old press release is the
    /// only permitted old-domain edge. No synthetic modifier presses.
    fn forward_interpreted_key(&mut self,domain:crate::session_domain::DomainId,mapped:u32,
        state:smithay::backend::input::KeyState,serial:Serial,time:u32,physical_mods:bool){
        let Some(keyboard)=self.domain_seats.seat(domain).and_then(|seat|seat.get_keyboard()) else {return;};
        let mods=if self.physical_keyboard_seat.as_ref().is_some_and(|seat|seat.get_keyboard().is_some()){
            keyboard.input_intercept(self,mapped.into(),state,|_,_,_|()).1
        }else{physical_mods};
        keyboard.input_forward(self,mapped.into(),state,serial,time,mods);
    }
    fn forward_owned_release(&mut self,mapped:u32,serial:Serial,time:u32,physical_mods:bool){
        use smithay::backend::input::KeyState;
        if let Some(domain)=self.forwarded_keys.take_owner(&mapped){
            self.forward_interpreted_key(domain,mapped,KeyState::Released,serial,time,physical_mods);
        }else if !self.physical_keyboard_seat.as_ref().is_some_and(|seat|seat.get_keyboard().is_some())&&physical_mods{
            // Preserve legacy single-seat modifier receipt behavior. In
            // isolated mode a physical-only modifier cannot leak into a new
            // active domain that never received the original press.
            self.forward_interpreted_key(self.domain_seats.active_domain(),mapped,KeyState::Released,serial,time,physical_mods);
        }
    }
}

impl MyWm {
    fn compositor_drag_active(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| !d.client_drag)
    }
    fn cancel_compositor_drag(&mut self) {
        let Some(drag) = self.drag.as_ref().filter(|d| !d.client_drag) else { return; };
        // A resize already in progress must exit Resizing on its existing
        // group; a move must not run drop/join policy during cancellation.
        if drag.resize && drag.moved { self.finish_drag(drag.start); }
        else { self.drag = None; }
    }
    fn release_mic_seat_key(&mut self,mapped:u32){
        let keyboard=self.interpretation_keyboard();
        // Retire only physical XKB state. This press never went to a client.
        keyboard.input_intercept(self,mapped.into(),smithay::backend::input::KeyState::Released,|_,_,_|());
    }
    fn retire_ordinary_seat_key(&mut self,mapped:u32,time:u32){
        if self.held_control.is_some_and(|(key,_,_,_)|key==mapped){self.held_control=None;}
        if self.text_repeat.as_ref().is_some_and(|(key,_)|*key==mapped){self.cancel_text_repeat();}
        if self.consumed_dnd_keys.remove(&mapped){
            self.release_mic_seat_key(mapped);return;
        }
        let keyboard=self.interpretation_keyboard();
        let state=smithay::backend::input::KeyState::Released;
        // An ordinary key (including the starting Logo modifier) does not
        // own an intercepted dictation hold. Its real XKB/client release is
        // independent; the captured physical key or lifecycle fence retires it.
        let (_,mods)=keyboard.input_intercept(self,mapped.into(),state,|_,_,_|());
        self.forward_owned_release(mapped,SERIAL_COUNTER.next_serial(),time,mods);
    }
    /// A removed device or suspended seat cannot produce another real
    /// release. Retire only the lost logical button codes, not every held
    /// button. A disappearing origin must never complete an accepted DnD
    /// drop, and cancellation must not forward an orphan release to a peer.
    pub(crate) fn retire_lost_wire_buttons(&mut self,mut buttons:Vec<u32>,time:u32) {
        buttons.retain(|button|!self.retire_lost_bridged_button(*button,time));
        if buttons.is_empty(){return;}
        let Some(pointer)=self.pointer_seat().get_pointer() else{return;};
        self.implicit_popup_press=None;
        let serial=SERIAL_COUNTER.next_serial();
        let dnd=crate::drag::pointer_grab_active(&pointer);
        // A different logical button may disappear while the actual DnD
        // initiating button remains held. Only preserve this grab if we
        // still have its exact previously delivered physical ownership.
        let surviving_origin = pointer.grab_start_data().is_some_and(|start|
            !buttons.contains(&start.button) && (self.wire_pointer_buttons.owns(start.button)
                || self.popup_handoff.delivered_button_owned(start.button)));
        let preserve_dnd=dnd && surviving_origin;
        // Exact ordinary implicit grabs retain the original live focused
        // surface. A lost secondary cannot cancel the surviving gesture.
        // Explicit popup, modal and unrecognized grabs are not equivalent.
        let current_focus=pointer.current_focus();
        let preserve_click=surviving_origin && !self.modal_pointer_owner()
            && pointer.with_grab(|_,grab| {
                grab.downcast_ref::<pt::ClickGrab<MyWm>>()?;
                let (owner,_)=grab.start_data().focus.as_ref()?;
                (owner.is_alive() && same_optional(current_focus.as_ref(),Some(owner))).then_some(())
            }).flatten().is_some();
        let preserve_grab=preserve_dnd || preserve_click;
        if !preserve_grab {
            if dnd {
                // Leave the actual accepted offer BEFORE changing its
                // grab or releasing the pressed bit; the unset hook can
                // otherwise commit a drop.
                if !crate::drag::cancel_pointer_dnd(self,&pointer,serial,time){return;}
            } else if self.active_popup_grab.as_ref().is_some_and(|g|g.owns_pointer_grab(&pointer)) {
                self.dismiss_tracked_popup_grab(None);
            } else if let Some(start)=pointer.grab_start_data() {
                crate::drag::cancel_hidden_pointer_grab(self,&pointer,start,serial,time);
            } else {
                // No exact current input owner: no fabricated release may
                // reach whichever client happens to be under the cursor.
                pointer.motion(self,None,&MotionEvent{location:pointer.current_location(),serial,time});
            }
        }
        for button in buttons {
            // The active DnD grab (only with a surviving known origin) or
            // existing cancellation drain owns these local seat releases.
            pointer.button(self,&ButtonEvent{button,state:ButtonState::Released,
                serial:SERIAL_COUNTER.next_serial(),time});
        }
        pointer.frame(self);
        if !preserve_grab && self.drag.as_ref().is_some_and(|d|d.client_drag) {
            // Do not run the ordinary client-drag drop/join policy on
            // device loss. Reproject the established tiled layout.
            self.drag=None;
            self.retile_with_hover_focus(false);
        }
        if !pointer.is_grabbed(){self.refresh_workspace_pointer();}
        self.keyboard_delivery_pending=true;
    }

    /// Losing a nested window's keyboard focus can suppress the real up.
    /// Retire only this device's keyboard edges. Pointer grabs, remote
    /// devices and retained workspace focus have independent lifetimes.
    pub(crate) fn retire_keyboard_device(&mut self,id:&str){
        self.cancel_keyboard_drag_device(id);
        let dictation_retired=self.dictation_keys.remove_device(id);
        if self.dictating.is_some_and(|active|dictation_retired.contains(&active)){
            self.dictating=None;
            if let Some(control)=&self.dictation{let _=control.send(b"x");}
        }
        for mapped in dictation_retired{self.release_mic_seat_key(mapped);}
        let time=self.start_time.elapsed().as_millis() as u32;
        for mapped in self.physical_keys.remove_device(id){
            self.retire_ordinary_seat_key(mapped,time);
        }
        for mapped in self.consumed_mic_keys.remove_device(id){
            self.release_mic_seat_key(mapped);
        }
        self.keyboard_delivery_pending=true;
    }
    /// The backend stops receiving physical events during a logind pause.
    /// Retire every outstanding physical owner before input.suspend(); a
    /// missing later key-up must never leave the seat/client repeat armed.
    pub(crate) fn retire_suspended_keys(&mut self){
        self.popup_handoff_suspend();
        self.keyboard_drag=None;
        let had_keys=!self.physical_keys.is_empty()
            || !self.dictation_keys.is_empty() || !self.consumed_mic_keys.is_empty();
        let time=self.start_time.elapsed().as_millis() as u32;
        let buttons=self.wire_pointer_buttons.drain();
        self.retire_lost_wire_buttons(buttons,time);
        self.held_control=None;self.cancel_text_repeat();
        if self.dictating.take().is_some(){if let Some(control)=&self.dictation{let _=control.send(b"x");}}
        for mapped in self.dictation_keys.drain(){self.release_mic_seat_key(mapped);}
        for mapped in self.consumed_mic_keys.drain(){self.release_mic_seat_key(mapped);}
        for mapped in self.physical_keys.drain(){self.retire_ordinary_seat_key(mapped,time);}
        if had_keys { self.keyboard_delivery_pending=true; }
        self.flush_keyboard_delivery();
    }
    fn reconcile_compositor_drag(&mut self) {
        if self.locked || self.selecting || self.share.prompt().is_some()
            || crate::render::drawer_open(self) || self.submenu_open() {
            self.cancel_compositor_drag();
        }
    }
    pub(crate) fn modal_pointer_owner(&self) -> bool {
        self.locked || self.selecting || self.share.prompt().is_some()
            || crate::render::drawer_open(self) || self.submenu_open()
    }
    fn reconcile_modal_client_click(&mut self) {
        if !self.modal_pointer_owner() { return; }
        self.cancel_popup_handoff();
        let Some(pointer) = self.pointer_seat().get_pointer() else { return; };
        // A modal can open between a client press and its physical release.
        // A live explicit popup with a held button must be dismissed through
        // its exact tracked ownership path: modal routing cannot complete a
        // click inside the covered popup. The dismissal drains that stream.
        // An unheld popup remains alone; unrelated grabs retain their own
        // cancellation paths.
        if self.active_popup_grab.as_ref().is_some_and(|g| g.owns_pointer_grab(&pointer))
            && pointer.has_pressed_buttons() {
            self.implicit_popup_press = None;
            self.dismiss_tracked_popup_grab(None);
            return;
        }
        // Ordinary ClickGrab has the same release-accounting obligation.
        let start = pointer.with_grab(|_, grab| {
            grab.downcast_ref::<pt::ClickGrab<MyWm>>()
                .map(|_| grab.start_data().clone())
        }).flatten();
        if let Some(start) = start {
            self.implicit_popup_press = None;
            let time = self.start_time.elapsed().as_millis() as u32;
            crate::drag::cancel_hidden_pointer_grab(self, &pointer, start,
                SERIAL_COUNTER.next_serial(), time);
        }
    }
    /// Flush only genuine keyboard stream changes, outside protocol
    /// dispatch locks and before expensive work. The normal render flush
    /// remains responsible for frame/presentation/configure events.
    pub(crate) fn flush_keyboard_delivery(&mut self) {
        if std::mem::take(&mut self.keyboard_delivery_pending) {
            self.domain_displays.flush_all();
        }
    }
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        let keyboard_edge=matches!(&event,InputEvent::Keyboard{..}|InputEvent::DeviceRemoved{..});
        let modal_before = self.modal_pointer_owner();
        self.reconcile_modal_client_click();
        let ime_before=self.sync_ime_input_owner();
        let changes_owner = !matches!(&event, InputEvent::PointerMotion { .. } | InputEvent::PointerMotionAbsolute { .. });
        self.process_input_event_inner(event);
        // A keyboard or pointer action can open another owner before the
        // next event. Retire the old setting even if that action returned early.
        if changes_owner { self.reconcile_settings_drag(); }
        self.reconcile_compositor_drag();
        self.reconcile_modal_client_click();
        if modal_before && !self.modal_pointer_owner()
            && self.pointer_seat().get_pointer().is_some_and(|p|
                !p.is_grabbed() || crate::drag::cancel_drain_active(&p)) {
            // The drain keeps focus local until the final held release; a
            // closed modal should otherwise restore the real stationary hit.
            self.refresh_workspace_pointer();
        }
        self.refresh_pointer_protocol();
        let ime_after=self.sync_ime_input_owner();
        // A client runs its key-repeat timer independently of our renderer.
        // Once a physical release has been processed, deliver it before any
        // potentially expensive frame/import/fence work. Ordinary frame and
        // presentation callbacks still use their normal post-render flush.
        if keyboard_edge||ime_before||ime_after{self.keyboard_delivery_pending=true;}
        self.flush_keyboard_delivery();
    }
    pub(crate) fn dispatch_pointer_wire_button(&mut self,pointer:&pt::PointerHandle<MyWm>,button:u32,button_state:ButtonState,serial:Serial,time:u32) {
        // Capture only ordinary wire dispatch, then revalidate the
        // actual ClickGrab after button delivery. Explicit popup,
        // DnD, cancellation and compositor-owned paths never mint
        // this receipt. The first grab remains entirely unchanged.
        let first = if button_state == ButtonState::Pressed && !pointer.is_grabbed() {
            pointer.current_focus().filter(|s| s.is_alive())
                .and_then(|s| crate::session_domain::object_id(&s))
                .map(|identity| ImplicitPress::new(serial, identity, button))
        } else { None };
        let second_right = button_state == ButtonState::Pressed && button == 273
            && self.implicit_popup_press.as_ref().is_some_and(|press|
                implicit_popup_owner(pointer, press).is_some());
        pointer.button(
            self,
            &ButtonEvent {
                button,
                state: button_state,
                serial,
                time,
            },
        );
        if let Some(press) = first.filter(|press| implicit_popup_owner(pointer, press).is_some()) {
            self.implicit_popup_press = Some(press);
        } else if second_right {
            if let Some(press) = self.implicit_popup_press.as_mut()
                .filter(|press| implicit_popup_owner(pointer, press).is_some()) {
                press.delivered_right(serial);
            }
        }
        pointer.frame(self);
    }
    fn process_input_event_inner<I: InputBackend>(&mut self, event: InputEvent<I>) {
        self.last_activity = std::time::Instant::now();
        // Modal ownership can change asynchronously between physical press
        // and release. Fence it before *any* event dispatch or early return.
        self.reconcile_settings_drag();
        if matches!(&event, InputEvent::DeviceRemoved { .. }) ||
            matches!(&event, InputEvent::PointerButton { event, .. }
                if event.button_code() == 272 && event.state() == ButtonState::Pressed)
        {
            // A fresh left press or removed device cannot be a continuation
            // of a previously armed setting gesture.
            self.cancel_settings_drag();
        }
        if self.menu.is_none()&&self.quick_panel.is_none(){self.workspace_page=None;}
        // Keep an intercepted DnD Escape paired even if a session lock
        // or new keyboard owner appears before its physical release.
        let physical_key=if let InputEvent::Keyboard { event, .. } = &event {
            let raw=event.key_code().raw();
            let mapped = mywm::remap::keycode(event.device().usb_id(), raw);
            let pressed=event.state()==smithay::backend::input::KeyState::Pressed;
            // The WM owns repeats and key-up, even if Super or the editor was released first.
            if !self.dictation_keys.is_empty(){
                match self.dictation_keys.route(&event.device().id(),raw,mapped,event.state()==smithay::backend::input::KeyState::Pressed){
                    MicKeyRoute::Forward=>{},
                    MicKeyRoute::Consume=>return,
                    MicKeyRoute::Release(key)=>{
                        if self.dictating==Some(key){
                            self.dictating=None;
                            if let Some(control)=&self.dictation{let _=control.send(b"u");}
                        }
                        self.release_mic_seat_key(key);
                        return;
                    }
                }
            }
            if !self.consumed_mic_keys.is_empty(){
                match self.consumed_mic_keys.route(&event.device().id(),raw,mapped,event.state()==smithay::backend::input::KeyState::Pressed){
                    MicKeyRoute::Forward=>{},
                    MicKeyRoute::Consume=>return,
                    MicKeyRoute::Release(key)=>{self.release_mic_seat_key(key);return;}
                }
            }
            let Some(mapped)=self.physical_keys.edge(event.device().id(),raw,mapped,pressed) else{return;};
            if self.consumed_dnd_keys.contains(&mapped) {
                if !pressed {
                    self.consumed_dnd_keys.remove(&mapped);
                    self.release_mic_seat_key(mapped);
                }
                return;
            }
            Some(mapped)
        } else {None};
        match &event {
            InputEvent::Keyboard { event, .. }
                if event.state() == smithay::backend::input::KeyState::Pressed
                    || self
                        .text_repeat
                        .as_ref()
                        .is_some_and(|(key, _)| Some(*key) == physical_key) =>
            {
                self.cancel_text_repeat()
            }
            InputEvent::PointerButton { event, .. } if event.state() == ButtonState::Pressed => {
                self.cancel_text_repeat()
            }
            InputEvent::DeviceRemoved { .. } => self.cancel_text_repeat(),
            _ => {}
        }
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
        self.reconcile_compositor_drag();
        if let InputEvent::DeviceRemoved { device } = &event {
            self.implicit_popup_press = None;
            let id=device.id();
            self.popup_handoff_remove_device(&id);
            self.retire_keyboard_device(&id);
            let time=self.start_time.elapsed().as_millis() as u32;
            let buttons=self.wire_pointer_buttons.remove_device(&id);
            self.retire_lost_wire_buttons(buttons,time);
            if self.compositor_drag_buttons.remove_device(&id) {
                self.cancel_compositor_drag();
                self.refresh_workspace_pointer();
            }
        }
        let mut pending_popup_compositor_press=false;
        let mut unwired_release = false;
        // This precedes lock, selection, prompt and data-device routing:
        // Smithay must not see a release for a press it never received.
        // Device::id allocates an owned string. Resolve it once per edge,
        // then move it into the wire ledger only when the press is sent.
        let button_device = if let InputEvent::PointerButton { event, .. } = &event {
            let device = event.device().id();
            if event.button_code()==272 && event.state()==ButtonState::Released {
                self.cancel_keyboard_drag_device(&device);
            }
            // Snapshot before either ledger consumes its final physical up.
            // Each rejects a foreign device or an intermediate release below.
            // A local UI press can outlive its drawer, even over a new client.
            unwired_release = event.state() == ButtonState::Released
                && !self.wire_pointer_buttons.owns(event.button_code())
                && !self.popup_handoff.delivered_button_owned(event.button_code());
            if self.wire_pointer_buttons.consume_existing(&device,event.button_code(),
                event.state()==ButtonState::Pressed) {return;}
            // Invalidate receipts even when the compositor owns this event.
            if self.implicit_popup_press.as_mut().is_some_and(|press|
                !press.observe_button(event.button_code(),event.state()==ButtonState::Pressed)) {
                self.implicit_popup_press = None;
            }
            match self.popup_handoff_button(&device,event.button_code(),event.state(),event.time_msec()) {
                crate::popup_handoff::PendingButtonRoute::Forward => {},
                crate::popup_handoff::PendingButtonRoute::Consumed => return,
                crate::popup_handoff::PendingButtonRoute::CompositorGesture => pending_popup_compositor_press=true,
            }
            if event.state()==ButtonState::Released&&self.finish_bridged_drag_release(event.button_code(),event.time_msec()){return;}
            if event.state()==ButtonState::Pressed&&self.cancel_bridged_extra_press(&device,event.button_code(),event.time_msec()){return;}
            let active = self.compositor_drag_active();
            let owned = self.compositor_drag_buttons.route(&device,
                event.button_code(), event.state() == ButtonState::Pressed, active);
            match owned {
                CompositorButton::Forward => {},
                CompositorButton::Consume => return,
                CompositorButton::Finish => {
                    if let Some(pointer) = self.pointer_seat().get_pointer() {
                        let pos = pointer.current_location();
                        self.finish_drag(pos);
                        self.focus_hovered_window(pos);
                        let under = self.surface_under(pos);
                        self.route_domain_pointer_motion(under,&MotionEvent{location:pos,serial:SERIAL_COUNTER.next_serial(),time:event.time_msec()});
                    } else { self.cancel_compositor_drag(); }
                    return;
                }
            }
            Some(device)
        } else { None };
        if self.locked {
            // An Escape cancellation can still have a physical press to
            // drain when the lock appears. Keep it local, never to a client.
            if let InputEvent::PointerButton { event, .. } = &event {
                if let Some(pointer) = self.pointer_seat().get_pointer().filter(crate::drag::cancel_drain_active) {
                    let serial = SERIAL_COUNTER.next_serial();
                    let time = event.time_msec();
                    let location = pointer.current_location();
                    pointer.motion(self, None, &MotionEvent { location, serial, time });
                    self.wire_pointer_buttons.record_forwarded_domain(button_device.expect("pointer button device"),event.button_code(),event.state(),self.domain_seats.pointer_domain());
                    pointer.button(self, &ButtonEvent {
                        button: event.button_code(), state: event.state(), serial, time,
                    });
                    pointer.frame(self);
                    return;
                }
            }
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
                let keyboard = self.interpretation_keyboard();
                let mapped=physical_key.expect("normalized keyboard edge");
                if self.internal_lock {
                    let (sym,mods)=keyboard.input_intercept(self,mapped.into(),event.state(),
                        |_,_,key|key.modified_sym().raw());
                    // An old ordinary press can outlive the lock boundary;
                    // retire its client stream after focus has been cleared.
                    if event.state()==smithay::backend::input::KeyState::Released && self.forwarded_keys.contains(&mapped){
                        self.forward_owned_release(mapped,SERIAL_COUNTER.next_serial(),event.time_msec(),mods);
                    }
                    let key=Some(sym);
                    if event.state() == smithay::backend::input::KeyState::Pressed
                        && !self.auth_pending
                    {
                        if self.text_input(mapped, key) {
                            return;
                        }
                        match key {
                            Some(0xff0d) => {
                                self.auth_pending = true;
                                self.auth_failed = false;
                                let password = std::mem::take(&mut self.lock_password);
                                let tx = self.auth_tx.clone();
                                mywm::worker::spawn(move || {
                                    let _ = tx.send(crate::auth::authenticate(password));
                                });
                            }
                            Some(0xff1b) => {
                                for b in &mut self.lock_password {
                                    unsafe {
                                        std::ptr::write_volatile(b, 0);
                                    }
                                }
                                self.lock_password.clear();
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
                // Bind the actual lock surface's home logical seat;
                // foreign authentication focus may never enter another
                // independent display's keyboard or editor stream.
                let valid=self.activate_isolated_lock_surface(focus.as_ref());
                if valid{self.seat.get_keyboard().unwrap().set_focus(self,focus.clone(),SERIAL_COUNTER.next_serial());}
                let (_,mods)=keyboard.input_intercept(self,mapped.into(),event.state(),|_,_,_|());
                let serial=SERIAL_COUNTER.next_serial();
                if !valid || focus.is_none(){return;}
                if event.state()==smithay::backend::input::KeyState::Pressed{
                    let domain=self.domain_seats.active_domain();
                    if self.forwarded_keys.insert(mapped,domain)||mods{
                        self.forward_interpreted_key(domain,mapped,event.state(),serial,event.time_msec(),mods);
                    }
                }else{self.forward_owned_release(mapped,serial,event.time_msec(),mods);}
            }
            return;
        }
        match event {
            InputEvent::Keyboard { event, .. } => {
                let raw = event.key_code().raw();
                let mapped=physical_key.expect("normalized keyboard edge");
                if event.state() == smithay::backend::input::KeyState::Released
                    && self.held_control.is_some_and(|(key, _, _, _)| key == mapped)
                {
                    // Stop the repeat timer, preserving the last requested value.
                    self.held_control = None;
                }
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time_msec(&event);

                let keyboard = self.interpretation_keyboard();
                use smithay::wayland::text_input::TextInputSeat;
                let mut editor=false;
                if self.dictation_key!=0 {
                    self.seat.text_input().with_active_text_input(|_,_|editor=true);
                }
                let pressed=event.state()==smithay::backend::input::KeyState::Pressed;
                let allow_voice=!self.locked && self.visibility.is_output_active()
                    && !self.compositor_text_input_owned() && !self.grab_owns_focus();
                let (decision, mods_changed) =
                    keyboard.input_intercept::<FilterResult<u32>, _>(
                        self,
                        mapped.into(),
                        event.state(),
                        |state, modifiers, key| {
                            // Logo admits the chord, not its capture lifetime.
                            // The captured physical key is retired above, so
                            // normal keys and modifier releases keep their real wire semantics.
                            // A forwarded release also carries the current modifier mask.
                            // Keep modifier transitions paired even inside a drawer.
                            if key.raw_syms().iter().any(|k| {
                                matches!(k.raw(), 0xffe1..=0xffee | 0xfe03 | 0xff7f | 0xff14)
                            }) {
                                return FilterResult::Forward;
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

                            if pressed && allow_voice && modifiers.logo && !(modifiers.shift||modifiers.alt||modifiers.ctrl)
                                && state.dictation_key!=0 && sym==state.dictation_key && !state.forwarded_keys.contains(&mapped) {
                                if let Some(control)=&state.dictation{
                                    let mut msg=[if editor {b'i'} else {b'd'};9];
                                    msg[1..].copy_from_slice(&state.clipboard_lock_epoch.to_le_bytes());
                                    let device=event.device().id();
                                    state.dictation_keys.begin(device.clone(),raw,mapped);
                                    state.physical_keys.forget(&device,raw);
                                    // One active capture owner. A differently mapped
                                    // duplicate chord is consumed, never replaces it.
                                    if state.dictating.is_none() && control.send(&msg).is_ok(){state.dictating=Some(mapped);}
                                    return FilterResult::Intercept(0);
                                }
                            }
                            if mic_shortcut(sym,modifiers.logo||modifiers.ctrl||modifiers.alt||modifiers.shift){
                                // Exact press ownership is recorded below; repeated
                                // presses and the matching release stay consumed.
                                return FilterResult::Intercept(0x20000008);
                            }
                            if sym == 0xff1b && state.pointer_seat().get_pointer().is_some_and(|pointer|
                                crate::drag::pointer_grab_active(&pointer) || crate::drag::cancel_drain_active(&pointer)) {
                                return FilterResult::Intercept(0x20000007);
                            }
                            if state.type_pending && modifiers.logo {
                                return FilterResult::Intercept(0);
                            }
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
                                || state.compositor_text_input_owned()
                                || (modifiers.logo
                                    && (mywm::policy::workspace_digit(sym).is_some()
                                        || sym == 0x67
                                        || sym == 0x63
                                        || sym == 0x61
                                        || (sym == 0x64 && !modifiers.alt && !modifiers.ctrl && !modifiers.shift)
                                        || sym == 0x6e
                                        || sym == 0x68
                                        || sym == 0x6c
                                        || (sym == 0x74 && modifiers.ctrl && !modifiers.alt && !modifiers.shift)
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
                                    && mywm::policy::workspace_digit(sym).is_some()
                                    && modifiers.shift
                                {
                                    sym + 0x30000000
                                } else if modifiers.logo
                                    && mywm::policy::workspace_digit(sym).is_some()
                                    && modifiers.ctrl
                                {
                                    sym + 0x40000000
                                } else if modifiers.logo && sym == 0x74 && modifiers.ctrl {
                                    0x20000009
                                } else if modifiers.logo && sym == 0x73 && modifiers.shift {
                                    0x20000004
                                } else if modifiers.logo && sym == 0x73 {
                                    // Distinguish a physical bank shortcut
                                    // from a plain s intercepted by a modal.
                                    0x20000006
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
                // XKB sees every transition. A client must receive the matching release
                // even when the press opened a drawer or a shortcut closed one.
                let shortcut = if event.state() == smithay::backend::input::KeyState::Released {
                    // A focus/auth boundary may have retired the key
                    // stream while XKB retained the real modifier hold.
                    // Forward the changed mask without an orphan key-up.
                    self.forward_owned_release(mapped,serial,time,mods_changed);
                    None
                } else {
                    match decision {
                        FilterResult::Intercept(sym) => Some(sym),
                        FilterResult::Forward => {
                            let domain=self.domain_seats.active_domain();
                            self.forwarded_keys.insert(mapped,domain);
                            // If an already forwarded normalized press is
                            // repeated, its original seat remains the owner.
                            let owner=self.forwarded_keys.owner(&mapped).unwrap_or(domain);
                            if owner==domain {self.forward_interpreted_key(owner,mapped,event.state(),serial,time,mods_changed);}
                            None
                        }
                    }
                };
                if event.state() == smithay::backend::input::KeyState::Released
                    && self.type_pending
                    && self.interpretation_keyboard().pressed_keys().is_empty()
                {
                    self.type_pending = false;
                    self.type_clipboard();
                    return;
                }
                if event.state() == smithay::backend::input::KeyState::Pressed {
                    if shortcut==Some(0x20000008){
                        // A press already forwarded with modifiers cannot be
                        // converted to a toggle by a subsequent held repeat.
                        let device=event.device().id();
                        if !self.forwarded_keys.contains(&mapped)&&self.consumed_mic_keys.begin(device.clone(),raw,mapped){
                            self.physical_keys.forget(&device,raw);
                            self.adjust_control(mywm::ui::Control::Microphone,0,String::new());
                        }
                        return;
                    }
                    if shortcut == Some(0x20000007) {
                        // Retain ownership across lock and modal transitions.
                        // An already-forwarded press must still get its release.
                        if !self.forwarded_keys.contains(&mapped) {
                            self.consumed_dnd_keys.insert(mapped);
                        }
                        if let Some(pointer) = self.pointer_seat().get_pointer() {
                            crate::drag::cancel_pointer_dnd(self, &pointer, serial, time);
                        }
                        return;
                    }
                    // A deliberate bank switch must be able to retire a
                    // picker or screenshot bound to the outgoing bank. The
                    // ordinary modal's unmodified s remains consumed.
                    if shortcut == Some(0x20000006) {
                        if let Some(index) = self.workspace_selection.other_target(self.active_workspace) {
                            self.switch_workspace_by_shortcut(index);
                        }
                        return;
                    }
                    if self.share.prompt().is_some() {
                        if shortcut == Some(0xff1b) {
                            self.share.stop();
                        }
                        return;
                    }
                    if self.type_pending {
                        return;
                    }
                    if shortcut == Some(0x20000005) {
                        self.cancel_panel_drag();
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
                        self.mode_list = None;
                        self.settings_menu = None;
                        self.wireless_menu = None;
                        self.clipboard_menu = None;
                        self.notice_history = false;
                        self.timer_menu = None;
                        self.logout_confirm = false;
                        self.dialog_query.clear();
                        self.history_expanded = false;
                        if !open {
                            self.history_motion = None;
                            self.history_offset = 0;
                            self.mode_list = None;
                            self.running_offset = 0;
                            if self.notices.as_ref().is_some_and(|s| s.active_count() > 0) {
                                self.history_notifications = true;
                                self.history_motion = None;
                                self.history_offset = 0;
                            }
                            self.menu.get_or_insert((String::new(), 0));
                            self.quick_panel = Some(0);
                            self.request_launcher_refresh();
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
                        self.cancel_settings_drag();
                        self.frozen = None;
                        if shortcut == Some(0x20000002) {
                            self.full_shots = self.full_shots.saturating_add(1);
                        }
                        let region = if shortcut == Some(0x20000001) {
                            self.space
                                .elements()
                                .find(|w| {
                                    w.toplevel().is_some_and(|t| {
                                        same_optional(self.seat.get_keyboard().unwrap().current_focus().as_ref(),Some(t.wl_surface()))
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
                        self.cancel_settings_drag();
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
                    use mywm::ui::Control;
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
                                mapped,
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
                    if self.text_input(mapped, shortcut) {
                        return;
                    }
                    if self.history_expanded {
                        match shortcut {
                            Some(0xff1b) => self.leave_history(),
                            Some(0xff52 | 0xff55) => {
                                self.history_action(-100);
                            }
                            Some(0xff54 | 0xff56) => {
                                self.history_action(100);
                            }
                            _ => {}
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
                            Some(0xff52) => {
                                self.quick_panel =
                                    Some(if i == 9 { 5 } else { i.saturating_sub(1) })
                            }
                            Some(0xff54) => {
                                self.quick_panel = Some(if i == 5 {
                                    9
                                } else {
                                    (i + 1).min(crate::panel::ROWS.len() - 1)
                                })
                            }
                            Some(0xff51) => self.panel_action(i, -1),
                            Some(sym) if i==11&&media_seek_delta(sym).is_some() => {
                                if let (Some(m),Some(delta))=(&self.media,media_seek_delta(sym)){
                                    if let Some(action) = m.seek_by(delta) {
                                        let _ = self.media_jobs.try_send((m.bus.clone(), action));
                                    }
                                }
                            }
                            Some(0xffc2) if i == 11 => self.next_player(),
                            Some(0xff53) if i == 11 => self.panel_action(i, 2),
                            Some(0xff53) | Some(0xff0d) => self.panel_action(i, 1),
                            _ => {}
                        }
                        return;
                    }
                    if shortcut == Some(0xff09) && self.quick_panel.is_some() {
                        self.cancel_panel_drag();
                        if self.settings_menu.is_some() {
                            self.revert_display();
                            self.mode_list = None;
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
                        if matches!(shortcut, Some(0xff1b | 0xff52 | 0xff54 | 0xff51 | 0xff53 | 0xff0d)) {
                            // Keyboard navigation and explicit adjustment own
                            // the row; never leave an old pointer preview armed.
                            self.cancel_settings_drag();
                            if self.mode_list.take().is_some() && shortcut == Some(0xff1b) {
                                return;
                            }
                        }
                        match shortcut {
                            Some(0xff1b) => {
                                self.revert_display();
                                self.cancel_panel_drag();
                                self.menu.get_or_insert((String::new(), 0));
                                self.mode_list = None;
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
                                self.cancel_panel_drag();
                                self.menu = None;
                                self.quick_panel = None;
                            }
                            Some(0xff52) => *selected = selected.saturating_sub(cols),
                            Some(0xff51) => *selected = selected.saturating_sub(1),
                            Some(0xff54) | Some(0xff53) => {
                                let target = *selected + if shortcut == Some(0xff54) { cols } else { 1 };
                                *selected = mywm::launcher::match_count_up_to(
                                    self.app_refresh.items(&self.apps), query, target + 1,
                                ).saturating_sub(1);
                            }
                            Some(0xff0d) => {
                                self.activate_launcher();
                            }
                            _ => {}
                        }
                        return;
                    }
                    match shortcut {
                        Some(0x20000009) => self.type_pending = true,
                        Some(0x20000004) => {
                            if let Some(index) = self.workspace_selection.other_target(self.active_workspace) {
                                self.move_workspace(index, false);
                            }
                        }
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
                                self.toggle_group(&w);
                            }
                        }
                        Some(key @ (0x71 | 0x62 | 0x64 | 0x65 | 0x76 | 0x6e)) => {
                            if let Some(mut command) = mywm::launcher::shortcut_command(key, &self.socket_name) {
                                if let Err(e) = self.spawn_application(&mut command) {
                                    eprintln!("shortcut: {e}");
                                }
                            }
                        }
                        Some(0x66) => self.toggle_fullscreen(),
                        Some(0x20) => self.toggle_float(),
                        Some(0xff09) => self.cycle_window(),
                        Some(0x20000003) => self.cycle_direction(true),
                        Some(n @ 0xff51..=0xff54) => self.directional_window(n, false),
                        Some(n @ 0x3000ff51..=0x3000ff54) => {
                            self.directional_window(n - 0x30000000, true)
                        }
                        Some(n @ 0x30000030..=0x30000039) => {
                            if let Some(slot)=mywm::policy::workspace_digit(n-0x30000000){self.move_workspace_slot(slot,true);}
                        }
                        Some(n @ 0x40000030..=0x40000039) => {
                            if let Some(slot)=mywm::policy::workspace_digit(n-0x40000000){self.move_workspace_slot(slot,false);}
                        }
                        Some(0x61) => {
                            self.menu.get_or_insert((String::new(), 0));
                            self.quick_panel = Some(0);
                            self.request_launcher_refresh();
                            self.refresh_panel_controls();
                        }
                        Some(n @ 0x30..=0x39) => {if let Some(slot)=mywm::policy::workspace_digit(n){self.select_workspace(slot);}},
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
                self.cancel_client_gesture();
                self.swipe = crate::gesture::Swipe::begin(event.fingers());
                if !crate::gesture::Swipe::reserved_fingers(event.fingers()) {
                    if let Some(pointer)=self.pointer_seat().get_pointer() {
                        if self.protocol_focus(&pointer).is_some() {
                            self.client_gesture=Some(ClientGesture::Swipe);
                            pointer.gesture_swipe_begin(self,&pt::GestureSwipeBeginEvent{serial:SERIAL_COUNTER.next_serial(),time:event.time_msec(),fingers:event.fingers()});
                        }
                    }
                }
            }
            InputEvent::GestureSwipeUpdate { event, .. } => {
                if crate::gesture::Swipe::reserved_fingers(self.swipe.fingers) {self.swipe.update(event.delta_x(), event.delta_y());}
                else if self.client_gesture==Some(ClientGesture::Swipe) {
                    if let Some(pointer)=self.pointer_seat().get_pointer() {if self.protocol_focus(&pointer).is_some(){pointer.gesture_swipe_update(self,&pt::GestureSwipeUpdateEvent{time:event.time_msec(),delta:(event.delta_x(),event.delta_y()).into()});}}
                }
            }
            InputEvent::GestureSwipeEnd { event, .. } => {
                if self.client_gesture==Some(ClientGesture::Swipe) {
                    self.client_gesture=None;
                    if let Some(pointer)=self.pointer_seat().get_pointer() {let cancelled=event.cancelled()||self.protocol_focus(&pointer).is_none();pointer.gesture_swipe_end(self,&pt::GestureSwipeEndEvent{serial:SERIAL_COUNTER.next_serial(),time:event.time_msec(),cancelled});}
                }
                use crate::gesture::Action;
                let action = std::mem::take(&mut self.swipe)
                    .finish(event.cancelled(), self.input_config.swipe_threshold as f64);
                if !self.selecting
                    && self.menu.is_none()
                    && self.clipboard_menu.is_none()
                    && !self.notice_history
                {
                    match action {
                        Some(Action::Workspace(d)) => {
                            if let Some(index) = self.workspace_selection.cycle_target(self.active_workspace, d) {
                                self.switch_workspace(index);
                            }
                        }
                        Some(Action::Move(d)) => {
                            if let Some(index) = self.workspace_selection.cycle_target(self.active_workspace, d) {
                                self.move_workspace(index, true);
                            }
                        }
                        Some(Action::Resize(dy)) => self.resize_swipe(dy),
                        Some(Action::Fullscreen) => self.toggle_fullscreen(),
                        Some(Action::Float) => self.toggle_float(),
                        None => {}
                    }
                }
            }
            InputEvent::GesturePinchBegin { event, .. } => {
                self.cancel_client_gesture();
                if let Some(pointer)=self.pointer_seat().get_pointer() {if self.protocol_focus(&pointer).is_some(){self.client_gesture=Some(ClientGesture::Pinch);pointer.gesture_pinch_begin(self,&pt::GesturePinchBeginEvent{serial:SERIAL_COUNTER.next_serial(),time:event.time_msec(),fingers:event.fingers()});}}
            }
            InputEvent::GesturePinchUpdate { event, .. } => {
                if self.client_gesture==Some(ClientGesture::Pinch) {if let Some(pointer)=self.pointer_seat().get_pointer() {if self.protocol_focus(&pointer).is_some(){pointer.gesture_pinch_update(self,&pt::GesturePinchUpdateEvent{time:event.time_msec(),delta:event.delta(),scale:event.scale(),rotation:event.rotation()});}}}
            }
            InputEvent::GesturePinchEnd { event, .. } => {
                if self.client_gesture==Some(ClientGesture::Pinch) {self.client_gesture=None;if let Some(pointer)=self.pointer_seat().get_pointer(){let cancelled=event.cancelled()||self.protocol_focus(&pointer).is_none();pointer.gesture_pinch_end(self,&pt::GesturePinchEndEvent{serial:SERIAL_COUNTER.next_serial(),time:event.time_msec(),cancelled});}}
            }
            InputEvent::GestureHoldBegin { event, .. } => {
                self.cancel_client_gesture();
                if let Some(pointer)=self.pointer_seat().get_pointer() {if self.protocol_focus(&pointer).is_some(){self.client_gesture=Some(ClientGesture::Hold);pointer.gesture_hold_begin(self,&pt::GestureHoldBeginEvent{serial:SERIAL_COUNTER.next_serial(),time:event.time_msec(),fingers:event.fingers()});}}
            }
            InputEvent::GestureHoldEnd { event, .. } => {
                if self.client_gesture==Some(ClientGesture::Hold) {self.client_gesture=None;if let Some(pointer)=self.pointer_seat().get_pointer(){let cancelled=event.cancelled()||self.protocol_focus(&pointer).is_none();pointer.gesture_hold_end(self,&pt::GestureHoldEndEvent{serial:SERIAL_COUNTER.next_serial(),time:event.time_msec(),cancelled});}}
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
                let pointer = self.pointer_seat().get_pointer().unwrap();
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
                let (constrained,locked)=self.constrain_pointer(&pointer,pos);
                pos=constrained;
                if !locked && self.popup_handoff_motion(&pointer,pos,event.time_msec()) {return;}
                // Relative events target the previously entered surface;
                // Smithay keeps wl_pointer focus until the motion below.
                if let Some(focus)=self.protocol_focus(&pointer) {
                    pointer.relative_motion(self,Some(focus),&RelativeMotionEvent{delta:event.delta(),delta_unaccel:event.delta_unaccel(),utime:event.time()});
                }
                if locked {self.cancel_settings_drag();pointer.frame(self);return;}
                if self.panel_drag.is_some() {
                    self.drag_panel_at(pos);
                }
                self.move_keyboard(pos);
                self.move_drag(pos);
                let under = if crate::drag::pointer_grab_active(&pointer) {
                    crate::drag::pointer_target(self,pos)
                } else if self.share.prompt().is_some()
                    || self.submenu_open()
                    || self.drag.is_some()
                    || self.menu.is_some()
                    || self.settings_menu.is_some()
                    || self.quick_panel.is_some()
                    || self.wireless_menu.is_some()
                    || self.timer_menu.is_some()
                    || self.logout_confirm || self.clipboard_menu.is_some() || self.notice_history
                {
                    None
                } else {
                    self.surface_under(pos)
                };
                self.focus_hovered_window(pos);
                self.route_domain_pointer_motion(under,&MotionEvent{location:pos,serial:SERIAL_COUNTER.next_serial(),time:event.time_msec()});
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let output = self.space.outputs().next().unwrap();

                let output_geo = self.space.output_geometry(output).unwrap();

                let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();

                let serial = SERIAL_COUNTER.next_serial();

                let pointer = self.pointer_seat().get_pointer().unwrap();

                if self.selecting {
                    self.update_capture_pointer(pos);
                    return;
                }
                let (pos,locked)=self.constrain_pointer(&pointer,pos);
                if !locked && self.popup_handoff_motion(&pointer,pos,event.time_msec()) {return;}
                if locked {self.cancel_settings_drag();return;}
                if self.panel_drag.is_some() {
                    self.drag_panel_at(pos);
                }
                self.move_keyboard(pos);
                self.move_drag(pos);
                let under = if crate::drag::pointer_grab_active(&pointer) {
                    crate::drag::pointer_target(self,pos)
                } else if self.share.prompt().is_some()
                    || self.submenu_open()
                    || self.drag.is_some()
                    || self.menu.is_some()
                    || self.settings_menu.is_some()
                    || self.quick_panel.is_some()
                    || self.wireless_menu.is_some()
                    || self.timer_menu.is_some()
                    || self.logout_confirm || self.clipboard_menu.is_some() || self.notice_history
                {
                    None
                } else {
                    self.surface_under(pos)
                };

                self.focus_hovered_window(pos);
                self.route_domain_pointer_motion(under,&MotionEvent{location:pos,serial:serial,time:event.time_msec()});
            }
            InputEvent::PointerButton { event, .. } => {
                let device = button_device.expect("pointer button device");
                let mut pointer = self.pointer_seat().get_pointer().unwrap();
                let keyboard = self.seat.get_keyboard().unwrap();

                let mut serial = SERIAL_COUNTER.next_serial();

                let button = event.button_code();

                let button_state = event.state();
                if crate::drag::pointer_grab_active(&pointer) || crate::drag::cancel_drain_active(&pointer) {
                    // The data-device grab and its cancellation drain own their button stream,
                    // even if a compositor prompt appeared after start_drag.
                    // Revalidate the current target before release, cancel if
                    // UI took over or the target vanished, then deliver the
                    // release so Smithay can terminate the grab exactly once.
                    let pos=pointer.current_location();
                    let target=crate::drag::pointer_target(self,pos);
                    let time=event.time_msec();
                    // Keep the established data-device grab on its own
                    // domain until the explicit cross-display bridge moves
                    // it. No foreign surface may reach the old backend.
                    let target=if self.isolation_enabled(){target.filter(|(surface,_)|crate::session_domain::object_id(surface).is_some_and(|id|id.domain==self.domain_seats.pointer_domain()))}else{target};
                    pointer.motion(self,target,&MotionEvent{location:pos,serial,time});
                    self.wire_pointer_buttons.record_forwarded_domain(device,button,button_state,self.domain_seats.pointer_domain());
                    pointer.button(self,&ButtonEvent{button,state:button_state,serial,time});
                    pointer.frame(self);
                    return;
                }
                if self.selecting {
                    self.cancel_settings_drag();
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
                            if self.frozen.is_some() {
                                if let Some((a, b)) = self.selection_start.zip(self.selection_end) {
                                    if let Some(g) = self
                                        .space
                                        .outputs()
                                        .next()
                                        .and_then(|o| self.space.output_geometry(o))
                                    {
                                        let origin = mywm::ui::capture_label_origin(
                                            a.x.min(b.x) as i32,
                                            a.y.min(b.y) as i32,
                                            a.x.max(b.x) as i32,
                                            a.y.max(b.y) as i32,
                                            g.size.w,
                                            g.size.h,
                                        );
                                        if let Some(accept) =
                                            mywm::ui::capture_label_hit(pos.x, pos.y, origin)
                                        {
                                            if accept
                                                && (a.x - b.x).abs() >= 1.
                                                && (a.y - b.y).abs() >= 1.
                                            {
                                                self.capture_region = Some((a, b));
                                                self.screenshot = true;
                                                self.selecting = false;
                                            } else if !accept {
                                                self.selecting = false;
                                                self.frozen = None;
                                            }
                                            self.selection_drag = None;
                                            self.notice_buttons |= 1;
                                            return;
                                        }
                                    }
                                }
                            }
                            let rect = self
                                .selection_start
                                .zip(self.selection_end)
                                .map(|(a, b)| (a.x, a.y, b.x, b.y));
                            self.selection_drag =
                                Some(mywm::capture::Drag::begin((pos.x, pos.y), rect));
                            self.update_capture_pointer(pos);
                        } else {
                            self.selection_drag = None;
                        }
                    }
                    return;
                }

                if button == 272
                    && button_state == ButtonState::Released
                    && std::mem::take(&mut self.share.pressed)
                {
                    return;
                }
                if matches!(button, 272 | 273) {
                    let bit = 1u8 << (button - 272);
                    if button_state == ButtonState::Released && self.notice_buttons & bit != 0 {
                        self.notice_buttons &= !bit;
                        return;
                    }
                    if button_state == ButtonState::Pressed
                        && !self.locked
                        && !self.selecting
                        && self.drag.is_none()
                        && self.dnd.is_none()
                        && self.share.prompt().is_none()
                        && self.notice_click(button == 273)
                    {
                        self.notice_buttons |= bit;
                        return;
                    }
                }
                let prompt = self.share.prompt().is_some();
                if prompt { self.cancel_settings_drag(); }
                if prompt || (crate::render::quick_panel_visible(self) && self.share.active()) {
                    let Some(out) = self.space.outputs().next() else {
                        return;
                    };
                    let Some(g) = self.space.output_geometry(out) else {
                        return;
                    };
                    let p = pointer.current_location() - g.loc.to_f64();
                    let drawer = crate::panel::Drawer::new(g.size.w, g.size.h);
                    let stop = mywm::ui::quick_tile_hit(6, (p.x - drawer.right) / drawer.fit, p.y / drawer.fit, true);
                    let (ox, oy) = crate::cast::origin(g.size);
                    let (x, y) = (p.x - ox, p.y - oy);
                    if button == 272
                        && button_state == ButtonState::Pressed
                        && (prompt || stop)
                    {
                        self.share.pressed = true;
                        if prompt && (76.0..306.).contains(&y) && (14.0..386.).contains(&x) {
                            if let Some(mode) = out.current_mode() {
                                let scale=out.current_scale().fractional_scale();
                                self.refresh_capture_bank();
                                self.share.pick(((y - 76.) / 46.) as usize,mode.size,scale);
                            }
                        } else if prompt && y >= 309. && x >= 230. {
                            self.share.cycle(x >= 309.);
                        } else if !prompt
                            || (y >= 309. && x < 150.)
                            || !(0.0..400.).contains(&x)
                            || !(0.0..360.).contains(&y)
                        {
                            self.share.stop();
                        }
                        return;
                    }
                    if prompt {
                        return;
                    }
                }
                if let Some(d) = self.drag.as_ref().filter(|d| d.client_drag) {
                    if button == d.button && button_state == ButtonState::Released {
                        let pos = pointer.current_location();
                        if d.client_drag {
                            pointer.button(
                                self,
                                &ButtonEvent {
                                    button,
                                    state: button_state,
                                    serial,
                                    time: event.time_msec(),
                                },
                            );
                        }
                        self.finish_drag(pos);
                        self.focus_hovered_window(pos);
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
                    if let Some(drag) = self.panel_drag.take() {
                        if matches!(&drag, PanelDrag::Setting(..)) {
                            // Revalidate again at the destructive boundary,
                            // even if another owner changed during dispatch.
                            let owner = self.settings_drag_owner();
                            if let Some(i) = drag.commit_history_preview(&mut self.input_config, owner) {
                                self.adjust_setting(i, 0);
                            }
                            self.config_writer.flush(&self.input_config);
                        }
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
                if self.history_expanded {
                    if button == 273 && button_state == ButtonState::Pressed {
                        self.leave_history();
                    }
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
                        if p.x >= d.right && p.y < mywm::ui::PANEL_HEIGHT as f64 * d.fit {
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
                    #[cfg(debug_assertions)]
                    if std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
                        eprintln!("Drawer click {px:.1} {py:.1}");
                    }
                    if self.settings_menu.is_none() && py < 64. * drawer.fit {
                        let header_x = (px - g.size.w as f64 / 2.) / drawer.fit + 200.;
                        let header_y = py / drawer.fit;
                        let page=mywm::ui::workspace_header_page(self.active_workspace,self.workspace_page);
                        if let Some(hit) = mywm::ui::workspace_header_hit(header_x, header_y,page) {
                            let target = match hit {
                                mywm::ui::WorkspaceHeaderHit::PreviousPage => {self.workspace_page=Some(page.saturating_sub(1));self.notice_buttons|=1;return;}
                                mywm::ui::WorkspaceHeaderHit::NextPage => {self.workspace_page=Some(page+1);self.notice_buttons|=1;return;}
                                mywm::ui::WorkspaceHeaderHit::Bank => self.workspace_selection.other_target(self.active_workspace),
                                mywm::ui::WorkspaceHeaderHit::Slot(slot) => mywm::policy::WorkspaceBank::of(self.active_workspace).and_then(|bank| bank.index(slot)),
                            };
                            if let Some(target) = target {
                                // The drawer owns this press; consume its
                                // release even after switching to a client.
                                self.notice_buttons |= 1;
                                self.menu = None;
                                self.quick_panel = None;
                                self.workspace_page=None;
                                if target == self.active_workspace {
                                    self.refresh_workspace_pointer();
                                } else {
                                    self.switch_workspace(target);
                                }
                            }
                            return;
                        }
                        if header_y < 34. && (header_x - 200.).abs() < 140. {
                            self.open_alarm();
                            return;
                        }
                        if px < 400. * drawer.fit {
                            let idx = (px / (130. * drawer.fit)) as usize;
                            #[cfg(debug_assertions)]
                            if std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
                                eprintln!("Background item {idx} at {px:.0},{py:.0}");
                            }
                            if let (Some(item),Some(actions))=(self.background_page().get(idx),&self.background_actions){
                                if actions.try_send(item.activation(p.x.round() as i32,p.y.round() as i32)).is_ok(){
                                    self.notice_buttons|=1;
                                    self.menu=None;self.quick_panel=None;
                                    self.refresh_workspace_pointer();
                                }
                            }
                            return;
                        }
                    }
                    let y = (p.y - g.loc.y as f64 - drawer.top) / drawer.fit;
                    let x = (px - drawer.right) / drawer.fit;
                    if self.quick_panel.is_some()
                        && (0.0..400.).contains(&x)
                        && (0.0..mywm::ui::PANEL_HEIGHT as f64).contains(&y)
                    {
                        if (76.0..=324.0).contains(&x) && (354.0..=383.0).contains(&y) {
                            if let Some(m) = &self.media {
                                if let Some(action) = m.seek_at(x) {
                                    let _ = self.media_jobs.try_send((m.bus.clone(), action));
                                }
                            }
                            return;
                        }

                        self.panel_click(x, y);
                        return;
                    }
                    let x = (px - drawer.settings_x) / drawer.settings_fit;
                    let y = (p.y - g.loc.y as f64 - drawer.settings_y) / drawer.settings_fit;
                    if self.settings_menu.is_some() && !(0.0..960.).contains(&x) {
                        self.revert_display();
                        self.mode_list = None;
                        self.settings_menu = None;
                        self.quick_panel = Some(0);
                    } else if self.settings_menu.is_some() {
                        if let Some(start) = self
                            .mode_list
                            .take()
                            .filter(|_| self.settings_menu == Some(DISPLAY_MODE_ROW))
                        {
                            if (525.0..900.).contains(&x) && (338.0..548.).contains(&y) {
                                let target = start + ((y - 338.) / 42.) as usize;
                                let delta = self.space.outputs().next().and_then(|o| {
                                    let modes = o.modes();
                                    modes.get(target)?;
                                    Some(
                                        target as i32
                                            - modes
                                                .iter()
                                                .position(|m| Some(*m) == o.current_mode())?
                                                as i32,
                                    )
                                });
                                if let Some(d) = delta.filter(|d| *d != 0) {
                                    self.adjust_display(0, d);
                                }
                            }
                            return;
                        }
                        if x < 120. && y < 58. {
                            self.revert_display();
                            self.mode_list = None;
                            self.settings_menu = None;
                            self.quick_panel = Some(0);
                            self.menu.get_or_insert((String::new(), 0));
                            return;
                        }
                        if let Some((i, d)) =
                            mywm::ui::settings_hit(x, y, self.settings_menu.unwrap_or(0))
                        {
                            if i >= self.settings_rows().len() {
                                return;
                            }
                            self.settings_menu = Some(i);
                            if x < 284. {
                                return;
                            }
                            match i {
                                DISPLAY_MODE_ROW => self.mode_list = Some(0),
                                DISPLAY_CONFIRM_ROW if d != 0 => self.adjust_setting(i, d),
                                4..=6 => self.adjust_setting(i, 1),
                                0..=3 | 7..=18 | 20 if x >= 615. => {
                                    self.panel_drag = Some(PanelDrag::Setting(i, None));
                                    self.setting_at(i, x);
                                }
                                _ => {}
                            }
                        }
                    } else if let Some(row) = drawer.app_hit(px, p.y - g.loc.y as f64) {
                        if let Some((q, selected)) = self.menu.as_mut() {
                            let offset = drawer.offset(*selected);
                            let count = mywm::launcher::match_count_up_to(
                                self.app_refresh.items(&self.apps), q, offset + row + 1,
                            );
                            if offset + row < count {
                                *selected = offset + row;
                                self.activate_launcher();
                            }
                        }
                    }
                    return;
                }

                // Super's fresh window gesture has no client click. Release
                // only a verified unheld popup grab before drag admission;
                // regular data-device/client grabs were handled above.
                let popup_compositor_press = if pending_popup_compositor_press {
                    // This fresh edge reached the regular compositor
                    // gesture path. Cancel only the obsolete withheld
                    // clicks; retain live retirement receipts for later
                    // ordinary presses. Never replay this initiating edge.
                    self.cancel_popup_handoff();
                    self.refresh_workspace_pointer();
                    pointer=self.pointer_seat().get_pointer().unwrap();
                    true
                } else {
                    button_state == ButtonState::Pressed
                        && matches!(button, 272 | 273) && self.interpretation_keyboard().modifier_state().logo
                        && self.dismiss_popup_for_compositor_drag(&pointer)
                };
                if popup_compositor_press {
                    // Once our exact popup is dismissed for this gesture,
                    // the initiating edge stays owned even if the target
                    // disappears or focus admission fails before drag start.
                    self.compositor_drag_buttons.begin(device.clone(), button);
                    serial = SERIAL_COUNTER.next_serial();
                }

                // A fresh right press outside the actual popup tree must
                // retire the old menu before normal implicit-grab dispatch,
                // including clicks on the same client's root. Otherwise the
                // old popup may consume the real press solely to close.
                // Distinct-client input during a held stream still drains
                // locally so another client cannot receive unmatched releases.
                if button_state == ButtonState::Pressed {
                    use crate::focus_policy::OutsidePopupPress;
                    match self.route_outside_popup_press(&pointer, button,&device,event.time_msec(),!self.interpretation_keyboard().modifier_state().logo) {
                        OutsidePopupPress::Ignore => {},
                        OutsidePopupPress::Deferred => return,
                        OutsidePopupPress::Handoff => { pointer=self.pointer_seat().get_pointer().unwrap();serial = SERIAL_COUNTER.next_serial(); },
                        OutsidePopupPress::Drain => {
                            serial = SERIAL_COUNTER.next_serial();
                            self.wire_pointer_buttons.record_forwarded_domain(device,button,button_state,self.domain_seats.pointer_domain());
                            pointer.button(self, &ButtonEvent { button, state: button_state,
                                serial, time: event.time_msec() });
                            pointer.frame(self);
                            return;
                        },
                    }
                }

                if button_state==ButtonState::Pressed && button==273
                    && !self.interpretation_keyboard().modifier_state().logo
                    && self.retry_popup_handoff(&pointer,&device,button,event.time_msec()) {
                    return;
                }
                if ButtonState::Pressed == button_state && !pointer.is_grabbed() {
                    let pos=pointer.current_location();
                    // Candidate surface owns ordinary pointer input even
                    // above an adjacent tile. Preserve the real text editor
                    // keyboard focus; do not activate the window below it.
                    let ime_hit=if self.interpretation_keyboard().modifier_state().logo{None}else{self.ime_popup_hit(pos)};
                    if let Some(hit)=ime_hit {
                        if !same_optional(pointer.current_focus().as_ref(),Some(&hit.0)){
                            if let Some(new)=self.route_domain_pointer_motion(Some(hit.clone()),&MotionEvent{location:pos,serial,time:event.time_msec()}){pointer=new;}
                            serial=SERIAL_COUNTER.next_serial();
                        }
                        if button==272 && same_optional(pointer.current_focus().as_ref(),Some(&hit.0)) {
                            self.begin_keyboard_drag(&hit.0,pos,device.clone());
                        }
                    } else {
                    // An asynchronously closed modal may have left no
                    // client pointer focus, even if the hardware stayed
                    // stationary. Restore only the missing actual hit.
                    if pointer.current_focus().is_none() {
                        let pos = pointer.current_location();
                        if let Some(hit) = self.surface_under(pos) {
                            if let Some(new)=self.route_domain_pointer_motion(Some(hit),&MotionEvent{location:pos,serial,time:event.time_msec()}){pointer=new;}
                            serial = SERIAL_COUNTER.next_serial();
                        }
                    }
                    if let Some((window, _loc)) = self
                        .space
                        .element_under(pointer.current_location())
                        .map(|(w, l)| (w.clone(), l))
                    {
                        // Resolve modal policy and admit the *actual*
                        // keyboard transfer before activating or beginning
                        // a compositor drag. A refused keyboard-only grab
                        // still receives ordinary pointer button routing.
                        let had_grab = keyboard.is_grabbed();
                        let accepted = self.focus_client(&window,serial,true);
                        if had_grab {
                            // Transfer may emit a newer focus/enter serial.
                            serial = SERIAL_COUNTER.next_serial();
                        }
                        // The trusted input-method keyboard grab follows the actual editor.
                        // It does not own pointer focus or veto compositor gestures.
                        if click_drag_admitted(accepted, self.grab_owns_focus(), self.modal_focus(&window) == window) {
                            let mods = self.interpretation_keyboard().modifier_state();
                            use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
                            let expanded = window.toplevel().is_none_or(|t| t.with_pending_state(|s| {
                                s.states.contains(State::Fullscreen)
                                    || s.states.contains(State::Maximized)
                            }));
                            if mods.logo && matches!(button, 272 | 273) {
                                if let Some(rect) = self.space.element_geometry(&window) {
                                    if !popup_compositor_press {
                                        self.compositor_drag_buttons.begin(device.clone(), button);
                                    }
                                    let resize = button == 273 || mods.shift;
                                    // Expanded windows may move or cross workspaces; resizing
                                    // them is deliberately a compositor-owned no-op.
                                    if expanded && resize { return; }
                                    self.drag = Some(crate::layout::Drag {
                                        client_drag: false,
                                        members: self.drag_members(&window),
                                        window: window.clone(),
                                        rect,
                                        button,
                                        resize,
                                        initial_splits: self.splits[self.active_workspace].clone(),
                                        start: pointer.current_location(),
                                        moved: false,
                                        workspace_transferred: false,
                                    });
                                }
                            }
                        }
                    } else if !self.grab_owns_focus() {
                        keyboard.set_focus(self, Option::<WlSurface>::None, serial);
                        if blank_deactivation_admitted(self.grab_owns_focus(), keyboard.current_focus().is_none()) {
                            self.space.elements().for_each(|window| {
                                window.set_activated(false);
                                window.toplevel().unwrap().send_pending_configure();
                            });
                        }
                    }
                    }
                };

                if popup_compositor_press || (self.drag.is_some() && button_state == ButtonState::Pressed) {
                    // The just-admitted compositor press is recorded above.
                    // Unowned releases from other devices keep ordinary routing.
                    return;
                }
                // Local selection, panel and gesture owners above still need
                // their releases. Only a matching wired down may reach clients.
                if unwired_release { return; }
                self.wire_pointer_buttons.record_forwarded_domain(device,button,button_state,self.domain_seats.pointer_domain());
                self.dispatch_pointer_wire_button(&pointer,button,button_state,serial,event.time_msec());
            }
            InputEvent::PointerAxis { event, .. } => {
                if self.share.prompt().is_some() {
                    if let Some(v) = event
                        .amount_v120(Axis::Vertical)
                        .or_else(|| event.amount(Axis::Vertical))
                        .filter(|v| *v != 0.)
                    {
                        self.share.cycle(v > 0.);
                    }
                    return;
                }
                if crate::render::drawer_open(self) {
                    let dy = event
                        .amount_v120(Axis::Vertical)
                        .or_else(|| event.amount(Axis::Vertical))
                        .unwrap_or_default();
                    if dy != 0.
                        && self.history_action(if event.amount_v120(Axis::Vertical).is_some() {
                            ((dy / 3.).abs().round().max(1.) * dy.signum()) as i32
                        } else {
                            (dy.abs().round().max(1.) * dy.signum()) as i32
                        })
                    {
                        return;
                    }
                }
                if self.submenu_open() {
                    let dy = event
                        .amount_v120(Axis::Vertical)
                        .or_else(|| event.amount(Axis::Vertical))
                        .unwrap_or_default();
                    if dy != 0. {
                        if let Some(m) = self.wireless_menu.as_mut() {
                            if m.password.is_none() {
                                if let Some(g) = self
                                    .space
                                    .outputs()
                                    .next()
                                    .and_then(|o| self.space.output_geometry(o))
                                {
                                    let count = crate::panel::wireless_rows(
                                        crate::panel::HistoryView::new_scaled(g.size.w, g.size.h, true, crate::panel::space_raster(&self.space))
                                            .height,
                                    );
                                    m.first = m
                                        .first
                                        .saturating_add_signed(if dy > 0. { 1 } else { -1 })
                                        .min(m.rows.len().saturating_sub(count));
                                    m.selected = m.selected.clamp(m.first, m.first + count - 1);
                                }
                            }
                            return;
                        }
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
                    let pos = self.pointer_seat().get_pointer().unwrap().current_location();
                    let x = pos.x - g.loc.x as f64;
                    if x >= d.right
                        && pos.y - (g.loc.y as f64) < d.top + mywm::ui::PANEL_HEIGHT as f64 * d.fit
                    {
                        return;
                    }
                    if let Some(i) = self.settings_menu {
                        if let Some(start) = self.mode_list.as_mut().filter(|_| i == DISPLAY_MODE_ROW) {
                            let len = self
                                .space
                                .outputs()
                                .next()
                                .map(|o| o.modes().len())
                                .unwrap_or(0);
                            *start = start
                                .saturating_add_signed(dy.signum() as isize)
                                .min(len.saturating_sub(5));
                            return;
                        }
                        self.settings_menu = Some(if dy > 0. {
                            (i + 1).min(self.settings_rows().len().saturating_sub(1))
                        } else {
                            i.saturating_sub(1)
                        });
                    } else if let Some((q, i)) = self.menu.as_mut() {
                        let page = d.rows * d.cols;
                        let start = d.offset(*i);
                        if dy > 0. && start + page < mywm::launcher::match_count_up_to(
                            self.app_refresh.items(&self.apps), q, start + page + 1,
                        ) {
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

                let pointer = self.pointer_seat().get_pointer().unwrap();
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
                        self.clipboard_menu_cache
                            .matches(&self.clipboard, self.clipboard_generation, &self.history_query)
                            .len()
                            .saturating_sub(1),
                    )
                }
                Some(0xff0d) => {
                    if let Some(index) = self.clipboard_menu_cache
                        .matches(&self.clipboard, self.clipboard_generation, &self.history_query)
                        .get(*selected)
                    {
                        if let Some(blob)=self.clipboard.history.get(index).cloned(){
                            self.advance_clipboard_generation();
                            if let Some(bytes)=blob.hot(){
                                if self.clipboard.select_loaded(&blob,bytes).is_ok(){
                                    self.history_cache=Default::default();
                                    if let Some(w)=&self.clipboard_writer{w.submit(&self.clipboard);}
                                    self.publish_clipboard();
                                }
                            }else{
                                // At most one pending cold selection; rapid
                                // choices supersede old results by generation.
                                self.clipboard_loader.submit_owned(crate::state::ClipboardWork::History(blob,self.clipboard_generation));
                            }
                        }
                    }
                    self.clipboard_menu = None;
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
                _ => {}
            }
            return;
        }
        let page = || {
            self.space
                .outputs()
                .next()
                .and_then(|o| self.space.output_geometry(o))
                .map(|g| {
                    crate::panel::wireless_rows(
                        crate::panel::HistoryView::new_scaled(g.size.w, g.size.h, true, crate::panel::space_raster(&self.space)).height,
                    )
                })
                .unwrap_or(10)
        };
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
                    if let Some(crate::wireless::Entry::Wifi(s)) = m
                        .rows
                        .get(m.selected)
                        .filter(|e| matches!(e,crate::wireless::Entry::Wifi(w) if w.connected))
                        .cloned()
                    {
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
                Some(0xff52) if m.password.is_none() => {
                    m.selected = m.selected.saturating_sub(1);
                    m.first = m.first.min(m.selected);
                }
                Some(0xff54) if m.password.is_none() => {
                    m.selected = (m.selected + 1).min(m.rows.len().saturating_sub(1));
                    m.first = m.first.max((m.selected + 1).saturating_sub(page()));
                }
                Some(0xff0d) => {
                    if let Some(e) = m.rows.get(m.selected).cloned() {
                        if matches!(&e,crate::wireless::Entry::Wifi(w) if w.connected) {
                            self.submenu_input(Some(0xffc5));
                            return;
                        }
                        if (matches!(&e, crate::wireless::Entry::Wifi(w) if w.secured && !w.saved && !w.connected)
                            || matches!(&e,crate::wireless::Entry::Bluetooth(d) if !d.paired && !d.connected))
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
                _ => {}
            }
            return;
        }
        if self.logout_confirm {
            match shortcut {
                Some(0xff0d) => {
                    self.confirm_power();
                }
                Some(0xff51 | 0xff53) if self.power_action == 15 && !self.boots.is_empty() => {
                    self.boot_index =
                        (self.boot_index as i32 + if shortcut == Some(0xff51) { -1 } else { 1 })
                            .rem_euclid(self.boots.len() as i32) as usize;
                }
                Some(0xff1b) => self.logout_confirm = false,
                _ => {}
            }
            return;
        }
        if let Some(page) = self.timer_menu {
            match shortcut {
                Some(0xff09) => self.clock_page((page + 1) % 4),
                Some(0xff0d | 32) => self.clock_start(page),
                Some(0xff51 | 0xff53) if page == 1 || page == 2 => {
                    let c = &mut self.clock_app;
                    c.field =
                        (c.field + if shortcut == Some(0xff51) { page } else { 1 }) % (page + 1);
                    c.typing = false;
                }
                Some(0xff52 | 0xff54) => {
                    self.clock_app
                        .adjust(page, if shortcut == Some(0xff52) { 1 } else { -1 }, None)
                }

                _ => {}
            }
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
        let p = self.pointer_seat().get_pointer().unwrap().current_location() - g.loc.to_f64();
        if let Some(m) = self.wireless_menu.as_mut() {
            let v = crate::panel::HistoryView::new_scaled(g.size.w, g.size.h, true, crate::panel::space_raster(&self.space));
            let (x, y, w) = ((p.x - v.x) / v.fit, p.y / v.fit, v.width as f64);
            if x < 0. || x >= w || y<0. || y>=v.height as f64 || (x < 150. && y < 56.) {
                self.submenu_input(Some(0xff1b));
                return;
            }
            if m.busy {
                return;
            }
            let on = self.radios[m.bluetooth as usize].on == Some(true);
            if (15.0..53.).contains(&y) {
                let pass = m.password.is_some();
                let key = if (w - 146. ..w - 26.).contains(&x) {
                    if pass {
                        0xff0d
                    } else if on {
                        0xffc4
                    } else {
                        0xffc3
                    }
                } else if (w - 278. ..w - 158.).contains(&x) && (pass || on) {
                    if pass {
                        0xff1b
                    } else {
                        0xffc2
                    }
                } else {
                    return;
                };
                self.submenu_input(Some(key));
                return;
            }
            if !on
                || m.password.is_some()
                || x < 16.
                || x > w - 20.
                || y < 96.
                || (y - 96.) % 62. >= 56.
            {
                return;
            }
            let count = crate::panel::wireless_rows(v.height);
            let row = ((y - 96.) / 62.) as usize;
            let i = m.first.min(m.rows.len().saturating_sub(count)) + row;
            if row >= count || i >= m.rows.len() {
                return;
            }
            m.selected = i;
            if (w - 260. ..w - 146.).contains(&x) {
                if let crate::wireless::Entry::Bluetooth(d) = &m.rows[i] {
                    m.busy = self
                        .wireless_jobs
                        .try_send(crate::wireless::Job::Trust(d.clone()))
                        .is_ok();
                    return;
                }
            }
            self.submenu_input(Some(0xff0d));
            return;
        }
        let (ox, oy, fit) = if self.timer_menu.is_some() {
            crate::panel::timer_geometry(g.size.w, g.size.h)
        } else {
            crate::panel::submenu_geometry(g.size.w, g.size.h)
        };
        let x = (p.x - ox) / fit;
        let y = (p.y - oy) / fit;
        if (self.logout_confirm && y >= 122.)
            || !(0.0..640.).contains(&x)
            || (self.timer_menu.is_none() && !(0.0..456.).contains(&y))
            || (x < if self.timer_menu.is_some() { 60. } else { 150. } && y < 55.)
        {
            self.submenu_input(Some(0xff1b));
            return;
        }
        if self.logout_confirm {
            if self.power_action == 15 && y < 58. && x >= 520. {
                self.submenu_input(Some(if x < 575. { 0xff51 } else { 0xff53 }));
                return;
            }
            if (68.0..109.).contains(&y) && (12.0..628.).contains(&x) {
                self.submenu_input(Some(if x < 320. { 0xff1b } else { 0xff0d }));
            }
            return;
        }
        if self.timer_menu.is_some() {
            let mut local = y;
            if x < 372. && y >= 64. {
                local -= (g.size.h as f64 / fit - 456.) / 2.;
                if local < 64. {
                    return;
                }
            }
            self.alarm_click(x, local, crate::panel::clock_rows(g.size.h as f64 / fit));
            return;
        }
        if !(67.0..417.).contains(&y) || !(12.0..628.).contains(&x) {
            return;
        }
        let row = ((y - 67.) / 35.) as usize;
        if let Some(selected) = self.clipboard_menu.as_mut() {
            let i = selected.saturating_sub(9) + row;
            if i >= self.clipboard_menu_cache.matches(&self.clipboard, self.clipboard_generation, &self.history_query).len() {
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
        let Some(file) = mywm::launcher::matching(self.app_refresh.items(&self.apps), &query)
            .nth(selected)
            .map(|a| a.file.clone())
        else {
            return;
        };
        if let Err(e) = self.spawn_application(
            mywm::launcher::client("gio", &self.socket_name)
                .arg("launch")
                .arg(file),
        ) {
            eprintln!("launch: {e}");
            return;
        }
        self.menu = None;
        self.quick_panel = None;
    }
    fn focused_window(&self) -> Option<smithay::desktop::Window> {
        let focus = self.popup_keyboard_root().or_else(|| self.seat.get_keyboard()?.current_focus())?;
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| same_object(t.wl_surface(),&focus)))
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
        self.focus_client(w,SERIAL_COUNTER.next_serial(),true);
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
        let current_group = self.group_members(&current);
        if swap && current_group.len() > 1 {
            self.pop_tab(&current, key, rect);
            return;
        }
        let target = self
            .space
            .elements()
            .filter(|w| !current_group.contains(w))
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
                self.swap_slots(&current_group, &target);
            } else {
                self.focus_client(&target,SERIAL_COUNTER.next_serial(),true);
            }
        }
    }
    fn select_workspace(&mut self, slot: usize) {
        if let Some(target) = self.workspace_selection.relative_target(self.active_workspace, slot) {
            self.switch_workspace_by_shortcut(target);
        }
    }

    fn move_workspace_slot(&mut self, slot: usize, follow: bool) {
        if let Some(index) = mywm::policy::WorkspaceBank::of(self.active_workspace)
            .and_then(|bank| bank.index(slot)) {
            self.move_workspace(index, follow);
        }
    }

    pub(crate) fn refresh_hover_focus(&mut self) {
        self.refresh_pointer_protocol();
        if let Some(pointer) = self.pointer_seat().get_pointer() {
            self.focus_hovered_window(pointer.current_location());
        }
    }

    pub(crate) fn focus_hovered_window(
        &mut self,
        pos: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        if self.locked
            || self.selecting
            || self.share.prompt().is_some()
            || self.submenu_open()
            || self.drag.is_some()
            || self.dnd.is_some()
            || self.panel_drag.is_some()
            || self.keyboard_drag.is_some()
            || self.menu.is_some()
            || self.settings_menu.is_some()
            || self.quick_panel.is_some()
            || self.pointer_seat().get_pointer().is_some_and(|p| p.is_grabbed())
        {
            return;
        }
        if self.ime_popup_hit(pos).is_some(){return;}
        let Some(window) = self.space.element_under(pos).map(|(w, _)| w.clone()) else {
            return;
        };
        let window=self.modal_focus(&window);
        let keyboard = self.seat.get_keyboard().unwrap();
        let focus = window
            .toplevel()
            .filter(|t| t.alive())
            .map(|t| t.wl_surface().clone());
        if focus.is_none() || self.grab_owns_focus() || same_optional(keyboard.current_focus().as_ref(),focus.as_ref()) {
            return;
        }
        self.focus_client(&window,SERIAL_COUNTER.next_serial(),false);
    }

    fn move_workspace(&mut self, index: usize, follow: bool) {
        if self.locked || index == self.active_workspace || index >= self.workspaces.len()
            || mywm::policy::WorkspaceBank::of(index).is_none() {
            return;
        }
        if let Some(w) = self.focused_window() {
            // IPC shares the family/group transfer and focus repair. Do
            // not change banks as a side effect of moving the last window.
            self.ipc_move_workspace(&w, index);
            if follow {
                self.switch_workspace(index);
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
        let on = t.with_pending_state(|s| !s.states.contains(State::Fullscreen));
        self.set_window_mode(t, State::Fullscreen, on);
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
        if t.with_pending_state(|s| {
            s.states.contains(State::Fullscreen) || s.states.contains(State::Maximized)
        }) {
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
            let height = rect.size.h.saturating_add(dy).clamp(64, area.size.h.max(64));
            let _=self.resize_floating_group(&w,(rect.size.w,height).into(),false);
        } else if rect.size.w < area.size.w {
            let start = self.pointer_seat().get_pointer().unwrap().current_location();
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
        if self.floating.contains(&w) {
            if self.is_transient(&w){return;}
            let members = self.group_members(&w);
            self.floating.retain(|v| !members.contains(v));
        } else {
            self.float_group(&w, Some((800, 600).into()), false);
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
    fn settings_drag_owner(&self) -> SettingDragOwner {
        SettingDragOwner {
            row: self.settings_menu,
            drawer_open: crate::render::drawer_open(self),
            capture: self.selecting || self.screenshot,
            share_prompt: self.share.prompt().is_some(),
            competing_owner: self.locked || self.type_pending || self.submenu_open() || self.history_expanded
                || self.mode_list.is_some() || self.drag.is_some() || self.dnd.is_some()
                || self.share.pressed || self.notice_buttons & 1 != 0 || self.space.outputs().next().is_none()
                || self.pointer_seat().get_pointer().is_some_and(|p| crate::drag::pointer_grab_active(&p) || crate::drag::cancel_drain_active(&p)),
        }
    }
    fn reconcile_settings_drag(&mut self) {
        if self.panel_drag.as_ref().is_some_and(|drag|
            matches!(drag, PanelDrag::Setting(..)) && !drag.setting_valid(self.settings_drag_owner()))
        { self.cancel_panel_drag(); }
    }
    pub(crate) fn cancel_settings_drag(&mut self) {
        if matches!(self.panel_drag.as_ref(), Some(PanelDrag::Setting(..))) {
            self.cancel_panel_drag();
        }
    }
    pub(crate) fn cancel_panel_drag(&mut self) {
        if let Some(PanelDrag::Setting(..)) = self.panel_drag.take() {
            // Already-applied normal settings are retained on any cancel;
            // an uncommitted destructive history preview simply disappears.
            self.config_writer.flush(&self.input_config);
        }
    }
    fn setting_at(&mut self, i: usize, x: f64) {
        let target = mywm::ui::slider_value(i, x);
        if i == 16 || i == 17 {
            if let Some(PanelDrag::Setting(index, preview)) = self.panel_drag.as_mut() {
                if *index == i { *preview = Some(target as usize); }
            }
            return;
        }
        let Some(current) = self
            .settings_rows()
            .get(i)
            .and_then(|r| r.split_once(" = "))
            .and_then(|(_, v)| v.parse::<f64>().ok())
        else {
            return;
        };
        let delta = ((target - current) / mywm::ui::slider_range(i).2).round() as i32;
        if delta != 0 {
            self.adjust_setting(i, delta);
        }
    }
    pub(crate) fn adjust_setting(&mut self, i: usize, d: i32) {
        if i >= DISPLAY_MODE_ROW {
            self.adjust_display(i - DISPLAY_MODE_ROW, d);
            return;
        }
        let old_repeat=(self.input_config.repeat_rate,self.input_config.repeat_delay);
        let mut cfg = self.input_config.clone();
        cfg.adjust(i, d);
        self.input_config = cfg;
        if i == 16 {
            self.clipboard.limit = Some(self.input_config.clipboard_history_limit);
            self.history_cache = Default::default();
            self.clipboard_menu_cache.clear();
            self.clipboard.prune();
            if let Some(w) = &self.clipboard_writer {
                w.submit(&self.clipboard);
            }
        }
        if i == 17 {
            if let Some(n) = &self.notices {
                n.set_limit(self.input_config.notification_history_limit);
            }
        }
        let repeat=(self.input_config.repeat_rate,self.input_config.repeat_delay);
        if repeat!=old_repeat {
            // A settings change is global even while independent
            // application seats are parked. No work added to key dispatch.
            for domain in self.domain_seats.domains(){
                if let Some(keyboard)=self.domain_seats.seat(domain).and_then(|seat|seat.get_keyboard()){
                    keyboard.change_repeat_info(repeat.0,repeat.1);
                    self.domain_displays.flush_domain(domain);
                }
            }
            if let Some(keyboard)=self.physical_keyboard_seat.as_ref().and_then(|seat|seat.get_keyboard()){
                keyboard.change_repeat_info(repeat.0,repeat.1);
            }
            self.seat.input_method().update_keyboard_grab_repeat_info(repeat.0,repeat.1);
        }
        let defer = matches!(self.panel_drag.as_ref(), Some(PanelDrag::Setting(index, _)) if *index == i);
        self.config_writer.submit(self.input_config.clone(), defer);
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
    fn adjust_control(&mut self, kind: mywm::ui::Control, delta: i32, output: String) {
        use mywm::ui::Control;
        if kind==Control::Microphone{
            if delta==0 && self.control_jobs.submit(kind,0,output,false) && !self.locked {
                // Reserve the OSD on input. Only the receipt can claim on/off.
                self.osd=Some((kind,255,std::time::Instant::now()
                    +std::time::Duration::from_secs(self.input_config.osd_seconds)));
            }
            return;
        }
        let i = match kind {
            Control::Brightness => 0,
            Control::Contrast => 1,
            Control::Volume => 2,
            Control::Microphone=>unreachable!(),
        };
        {
            let cached=self.panel_values[i];
            let previous=if kind==Control::Volume&&self.audio_receipt_epochs[0]!=self.control_jobs.audio_epoch(kind){
                // Never derive an ordinary absolute target from an old
                // default device. Explicit cached boundary commands remain
                // exact (the user asked to reassert 0/200 even on desync).
                if (cached==Some(0)&&delta<0)||(cached==Some(200)&&delta>0){cached}else{None}
            }else{cached};
            let value = previous
                .filter(|v| *v != 255)
                .map(|v| {
                    (v as i16 + delta.clamp(-200, 200) as i16)
                        .clamp(0, if i == 2 { 200 } else { 100 }) as u8
                })
                .unwrap_or(255);
            if kind==Control::Volume{
                // Ordinary steps are relative to the actual default sink,
                // never a stale externally changed cached percentage.
                // At an already-cached boundary explicitly reassert it.
                let accepted=if let Some(target)=volume_boundary_target(previous,delta){self.control_jobs.set(kind,output,target)}
                    else{self.control_jobs.submit(kind,delta,output,false)};
                if !accepted{return;}
            }else if value != 255 && delta != 0 {
                if previous!=Some(value)&&!self.control_jobs.set(kind,output,value){return;}
            }else if !self.control_jobs.submit(kind,delta,output,false){return;}
            if value != 255 {
                self.panel_values[i] = Some(value);
            }
            #[cfg(debug_assertions)]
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
    pub fn refresh_panel_controls(&mut self) {
        // Share admission with the native frame immediately following open.
        let panel = crate::render::quick_panel_visible(self) && !self.locked && self.frozen.is_none();
        mywm::media_time::refresh_visible(
            &self.media_refresh, &mut self.media_checked, std::time::Instant::now(),
            panel, self.internal_lock,
        );
        let _ = self.radio_refresh.try_send(());
        let output = self
            .space
            .outputs()
            .next()
            .map(|o| o.name())
            .unwrap_or_default();
        for kind in [
            mywm::ui::Control::Brightness,
            mywm::ui::Control::Contrast,
            mywm::ui::Control::Volume,
            mywm::ui::Control::Microphone,
        ] {
            if output == "winit" && !matches!(kind, mywm::ui::Control::Volume|mywm::ui::Control::Microphone) {
                continue;
            }
            self.control_jobs.submit(kind, 0, output.clone(), true);
        }
    }
    fn drag_panel_at(&mut self, pos: smithay::utils::Point<f64, smithay::utils::Logical>) {
        self.reconcile_settings_drag();
        let Some(ref drag) = self.panel_drag else {
            return;
        };
        let Some(g) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        if self.quick_panel.is_none() && matches!(drag, PanelDrag::Control(_)) {
            self.cancel_panel_drag();
            return;
        }
        let drawer = crate::panel::Drawer::new(g.size.w, g.size.h);
        match *drag {
            PanelDrag::Control(i) => {
                self.slider_at(i, (pos.x - g.loc.x as f64 - drawer.right) / drawer.fit, false)
            }
            PanelDrag::Setting(i, _) => self.setting_at(
                i,
                (pos.x - g.loc.x as f64 - drawer.settings_x) / drawer.settings_fit,
            ),
            PanelDrag::History => {
                let view =
                    crate::panel::HistoryView::new_scaled(g.size.w, g.size.h, self.history_expanded, crate::panel::space_raster(&self.space));
                self.history_scroll_to((pos.y - g.loc.y as f64 - view.y) / view.fit, view.height);
            }
        }
    }
    fn slider_at(&mut self, i: usize, x: f64, press: bool) {
        let target = crate::panel::slider_target(i, x);
        if !slider_write(i,self.panel_values[i],target,press) {
            return;
        }
        let kind = [
            mywm::ui::Control::Brightness,
            mywm::ui::Control::Contrast,
            mywm::ui::Control::Volume,
        ][i];
        let output = self
            .space
            .outputs()
            .next()
            .map(|o| o.name())
            .unwrap_or_default();
        if !self.control_jobs.set(kind, output, target){return;}
        self.panel_values[i] = Some(target);
        crate::render::cancel_osd(self);
        #[cfg(debug_assertions)]
        if std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
            eprintln!("slider {kind:?} {target}");
        }
    }
    fn next_player(&mut self) {
        self.select_player(1)
    }
    fn select_player(&mut self, delta: i32) {
        if self.media_players.is_empty() {
            return;
        }
        let i = self.media_index();
        let m = self.media_players
            [(i as i32 + delta).rem_euclid(self.media_players.len() as i32) as usize]
            .clone();
        self.media_selected = Some(m.bus.clone());
        self.media = Some(m);
    }
    pub fn media_index(&self) -> usize {
        self.media
            .as_ref()
            .and_then(|m| self.media_players.iter().position(|p| p.bus == m.bus))
            .unwrap_or(0)
    }
    fn panel_click(&mut self, x: f64, y: f64) {
        if let Some(kind)=crate::panel::audio_mute_hit(x,y){
            self.adjust_control(kind,0,String::new());
            return;
        }
        let multiple = self.media_players.len() > 1;
        if multiple && (276.0..301.).contains(&y) && (265.0..378.).contains(&x) {
            self.select_player(if x < 300. { -1 } else { 1 });
            return;
        }
        if y >= 268. && (!media_transport_hit(x, y, multiple) || self.media.is_none()) {
            return;
        }
        if let Some((i, d)) = crate::panel::hit(x, y, self.share.active()) {
            if matches!(i, 3 | 4) && x - (mywm::ui::tile_x(i) as f64) < 145. {
                let j = i - 3;
                if !self.radio_pending[j] {
                    if let Some(on) = self.radios[j].on {
                        self.radio_pending[j] = self
                            .wireless_jobs
                            .try_send(crate::wireless::Job::Power(j == 1, !on))
                            .is_ok();
                        if self.radio_pending[j] {
                            self.radios[j].on = Some(!on);
                        }
                    } else {
                        let _ = self.radio_refresh.try_send(());
                    }
                }
                return;
            }
            if matches!(i, 6 | 7) {
                self.history_notifications = i == 7;
                self.history_motion = None;
                self.history_offset = 0;
                return;
            }
            self.quick_panel = Some(i);
            if i < 3 && crate::panel::slider_hit(i,x) {
                self.panel_drag = Some(PanelDrag::Control(i));
                self.slider_at(i, x, true);
            } else if i >= 3 || d != 0 {
                if i >= 3 && i != 11 && i != 5 {
                    if self.settings_menu.is_some() {
                        self.revert_display();
                        self.mode_list = None;
                        self.settings_menu = None;
                    }
                    self.menu = None;
                }
                self.panel_action(i, d);
            }
        }
    }
    fn panel_action(&mut self, i: usize, d: i8) {
        use mywm::ui::Control;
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
                    first: 0,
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
                    self.mode_list = None;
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
                    if self
                        .media_jobs
                        .try_send((m.bus.clone(), crate::media::Action::Command(method)))
                        .is_ok()
                        && method == "PlayPause"
                    {
                        if let Some(m) = self.media.as_mut() {
                            m.playing = !m.playing;
                        }
                    }
                }
            }
            9 => self.request_lock(),
            10 | 12..=15 => {
                self.power_action = i;
                if i == 15 {
                    self.boot_index = 0;
                    self.boots.clear();
                    let _ = self.boot_refresh.try_send(());
                }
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
    fn running_count(&self) -> usize {self.background_items.len()}
    pub(crate) fn background_page(&self)->&[crate::background::Item]{
        let first=self.running_offset.min(self.running_count().saturating_sub(3));
        &self.background_items[first..(first+3).min(self.running_count())]
    }
    fn history_scroll_to(&mut self, y: f64, h: u32) {
        let total = self.history_layout(self.history_expanded).total;
        let header = mywm::ui::history_header(self.history_expanded);
        let view = h.saturating_sub(header) as usize;
        if total <= view {
            return;
        }
        let thumb = (view * view / total).max(20).min(view);
        self.history_motion = None;
        self.history_offset =
            (((y - header as f64 - thumb as f64 / 2.) / (view - thumb).max(1) as f64).clamp(0., 1.)
                * (total - view) as f64)
                .round() as usize;
    }
    fn leave_history(&mut self) {
        self.dialog_query.clear();
        self.history_expanded = false;
        self.history_motion = None;
        self.history_offset = 0;
        self.cancel_panel_drag();
        self.menu = Some((String::new(), 0));
        self.quick_panel = Some(0);
    }
    fn notice_click(&mut self, right: bool) -> bool {
        let Some(g) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return false;
        };
        let p = self.pointer_seat().get_pointer().unwrap().current_location() - g.loc.to_f64();
        let (id, dismiss) = if crate::render::drawer_open(self) {
            if self.quick_panel.is_none() || (self.history_expanded && !self.history_notifications)
            {
                return false;
            }
            let view = crate::panel::HistoryView::new_scaled(g.size.w, g.size.h, self.history_expanded, crate::panel::space_raster(&self.space));
            let x = (p.x - view.x) / view.fit;
            let y = (p.y - view.y) / view.fit;
            let header = mywm::ui::history_header(self.history_expanded) as f64;
            if !(0. ..view.width as f64 - 15.).contains(&x)
                || !(header..view.height as f64).contains(&y)
            {
                return false;
            }
            let offset = self.history_position();
            let layout = self.history_layout(self.history_expanded);
            let at = (y - header) as usize
                + offset.min(
                    layout
                        .total
                        .saturating_sub(view.height as usize - header as usize),
                );
            let index = layout.ends.partition_point(|&end| end <= at);
            let Some(&(id, _, _, true)) = layout.rows.get(index) else {
                return false;
            };
            (id, right || x >= view.width as f64 - 55.)
        } else {
            let y = p.y - 8.;
            let step = mywm::ui::NOTICE_STEP as f64;
            if !(g.size.w as f64 - 328. ..g.size.w as f64 - 8.).contains(&p.x)
                || y < 0.
                || y % step >= mywm::ui::NOTICE_HEIGHT as f64
            {
                return false;
            }
            let row = (y / step) as usize;
            if row >= ((g.size.h - 8).max(0) / mywm::ui::NOTICE_STEP) as usize {
                return false;
            }
            let Some(service) = &self.notices else {
                return false;
            };
            let Some((id, ..)) = service.visible(row, 1, false).1.pop() else {
                return false;
            };
            (id, right)
        };
        if let Some(service) = self.notices.clone() {
            if dismiss {
                let _ = service.dismiss(id);
            } else {
                service.activate(id, || {
                    // A notification click is explicit activation intent. Close the drawer
                    // before the recipient can submit this one-use capability.
                    if self.settings_menu.is_some() { self.revert_display(); }
                    self.cancel_panel_drag();
                    self.menu = None;
                    self.quick_panel = None;
                    self.mode_list = None;
                    self.settings_menu = None;
                    self.wireless_menu = None;
                    self.clipboard_menu = None;
                    self.notice_history = false;
                    self.timer_menu = None;
                    self.logout_confirm = false;
                    self.dialog_query.clear();
                    self.history_expanded = false;
                    self.history_motion = None;
                    self.notification_activation_token()
                });
            }
        }
        true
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
        let p = self.pointer_seat().get_pointer().unwrap().current_location() - g.loc.to_f64();
        if !self.history_expanded
            && scroll != 0
            && p.y < 64. * d.fit
            && p.x < 400. * d.fit
            && self.settings_menu.is_none()
            && !self.submenu_open()
        {
            self.running_offset = self
                .running_offset
                .saturating_add_signed(scroll.signum() as isize)
                .min(self.running_count().saturating_sub(3));
            return true;
        }
        if p.x >= d.right {
            let sx = (p.x - d.right) / d.fit;
            let sy = p.y / d.fit - mywm::ui::PANEL_HEIGHT as f64;
            let clip_h = mywm::ui::CLIP_HEIGHT as f64;
            if scroll == 0
                && (342.0..394.).contains(&sx)
                && ((3.0..45.).contains(&sy) || (3.0..45.).contains(&(sy - clip_h)))
            {
                if self.settings_menu.is_some() {
                    self.revert_display();
                }
                self.settings_menu = None;
                self.mode_list = None;
                self.menu = None;
                self.timer_menu = None;
                self.wireless_menu = None;
                self.logout_confirm = false;
                self.quick_panel = Some(0);
                self.dialog_query.clear();
                self.history_notifications = sy >= clip_h;
                self.history_expanded = true;
                self.history_motion = None;
                self.history_offset = 0;
                return true;
            }
            if (0.0..clip_h + 54.).contains(&sy) {
                return true;
            }
        }
        if self.history_expanded && scroll == 0 && p.x >= d.right {
            self.leave_history();
        }
        let view = crate::panel::HistoryView::new_scaled(g.size.w, g.size.h, self.history_expanded, crate::panel::space_raster(&self.space));
        let x = (p.x - view.x) / view.fit;
        let y = (p.y - view.y) / view.fit;
        let width = view.width as f64;
        if !self.history_expanded && (!(0.0..width).contains(&x)||!(0.0..view.height as f64).contains(&y)) {
            return false;
        }
        if self.history_expanded && scroll != 0 && !(0.0..view.height as f64).contains(&y) {return false;}
        if self.history_expanded
            && scroll == 0
            && (!(0.0..width).contains(&x) || !(0.0..view.height as f64).contains(&y))
        {
            self.leave_history();
            return true;
        }
        let total = self.history_layout(self.history_expanded).total;
        let header = mywm::ui::history_header(self.history_expanded);
        let max = total.saturating_sub(view.height.saturating_sub(header) as usize);
        if scroll != 0 {
            self.history_motion = Some((self.history_position(), std::time::Instant::now()));
            self.history_offset = self
                .history_offset
                .saturating_add_signed(scroll as isize)
                .min(max);
        } else if y < 54. {
            if self.history_expanded && x < 135. {
                self.leave_history();
                return true;
            }
        } else if y < header as f64 {
            if x >= width - 58. {
                self.dialog_query.clear();
                self.history_motion = None;
                self.history_offset = 0;
            }
        } else if x >= width - 15. {
            self.panel_drag = Some(PanelDrag::History);
            self.history_scroll_to(y, view.height);
        } else {
            self.history_offset = self.history_position().min(max);
            self.history_motion = None;
            let at = (y - header as f64) as usize + self.history_offset;
            let layout = self.history_layout(self.history_expanded);
            let index = layout.ends.partition_point(|&end| end <= at);
            if let Some(&(id, _, _, active)) = layout.rows.get(index) {
                if !self.history_expanded || self.history_notifications {
                    if x >= width - 55. {
                        if let Some(n) = &self.notices {
                            if active {
                                let _ = n.dismiss(id);
                            } else {
                                n.remove_history(id);
                            }
                        }
                    }
                } else {
                    if x >= width - 55. {
                        self.history_cache = Default::default();
                        self.clipboard.history.remove(id as usize);
                        self.clipboard.images.remove(id as usize);
                        self.advance_clipboard_generation();
                        if let Some(w) = &self.clipboard_writer {
                            w.submit(&self.clipboard);
                        }
                    } else {
                        self.history_query.clear();
                        self.clipboard_menu = Some(id as usize);
                        self.submenu_input(Some(0xff0d));
                        self.history_motion = None;
                        self.history_offset = 0;
                    }
                }
            }
        }
        true
    }
    fn open_alarm(&mut self) {
        self.menu = None;
        self.quick_panel = Some(0);
        self.clock_page(0);
    }
    fn clock_page(&mut self, page: usize) {
        self.timer_menu = Some(page);
        let c = &mut self.clock_app;
        c.field = 0;
        c.typing = false;
        c.message.clear();
        c.offset = 0;
    }
    fn clock_start(&mut self, page: usize) {
        let c = &mut self.clock_app;
        match page {
            0 => self.clock_page(1),
            1 | 2 => {
                let [h, m] = c.alarm;
                let delay = if page == 1 {
                    crate::panel::schedule(&format!("@{h}:{m}"))
                        .map(|v| v.as_secs())
                        .unwrap_or(0)
                } else {
                    c.seconds()
                };
                if delay == 0 {
                    c.message = "Choose a duration".into();
                    return;
                }
                if self.timers.len() >= 100 {
                    c.message = "Schedule is full".into();
                    return;
                }
                let when = crate::panel::epoch().saturating_add(delay);
                let mut next = self.timers.clone();
                let i = next.partition_point(|t| *t < when);
                if page == 1 && next.get(i) == Some(&when) {
                    c.message = "Alarm already set".into();
                    return;
                }
                next.insert(i, when);
                if crate::panel::save_timers(&next).is_ok() {
                    self.timers = next;
                    c.offset = i;
                    c.typing = false;
                    c.message = if page == 1 {
                        "Alarm set"
                    } else {
                        "Timer started"
                    }
                    .into();
                } else {
                    c.message = "Could not save".into();
                }
            }
            _ => {
                if let Some(start) = c.started.take() {
                    c.elapsed += start.elapsed()
                } else {
                    c.started = Some(std::time::Instant::now())
                }
            }
        }
    }
    fn alarm_click(&mut self, x: f64, y: f64, capacity: usize) {
        let page = self.timer_menu.unwrap();
        if y < 60. {
            if (72.0..624.).contains(&x) {
                self.clock_page(((x - 72.) / 138.) as usize);
            }
            return;
        }
        let c = &mut self.clock_app;
        if x >= 372. {
            let count = if page == 3 {
                c.laps.len()
            } else {
                self.timers.len()
            };
            c.offset = c.offset.min(count.saturating_sub(1)) / capacity * capacity;
            if (72.0..112.).contains(&y) {
                if (532.0..575.).contains(&x) {
                    c.offset = c.offset.saturating_sub(capacity)
                } else if x >= 575. && c.offset + capacity < count {
                    c.offset += capacity
                }
            } else if page != 3 && x >= 575. && (120.0..120. + capacity as f64 * 62.).contains(&y) {
                let i = c.offset + ((y - 120.) / 62.) as usize;
                if i < count {
                    let mut next = self.timers.clone();
                    next.remove(i);
                    if crate::panel::save_timers(&next).is_ok() {
                        self.timers = next;
                        c.message.clear();
                    }
                }
            }
            return;
        }
        if (372.0..426.).contains(&y) && (28.0..350.).contains(&x) {
            if page == 0 && x >= 188. {
                self.clock_page(2);
            } else if page == 3 && x >= 188. {
                if c.started.is_some() {
                    c.laps.push(c.elapsed());
                    c.offset = 0;
                } else {
                    c.elapsed = Default::default();
                    c.laps.clear();
                    c.offset = 0;
                }
            } else {
                self.clock_start(page);
            }
            return;
        }
        if page == 1 || page == 2 {
            let left = if page == 1 { 81. } else { 27. };
            if (136.0..296.).contains(&y) && (left..left + 108. * (page + 1) as f64).contains(&x) {
                c.field = ((x - left) / 108.) as usize;
                c.typing = false;
                if y < 183. || y >= 247. {
                    c.adjust(page, if y < 183. { 1 } else { -1 }, None);
                }
            } else if page == 2 && (307.0..350.).contains(&y) && (28.0..348.).contains(&x) {
                c.timer = [0, [1, 5, 15, 25][((x - 28.) / 80.) as usize], 0];
                c.message.clear();
                c.typing = false;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextField {
    Apps,
    Dialog(bool),
    Clipboard,
    Notices,
    Wireless,
    Lock,
    Clock(usize),
}
#[derive(Clone, Copy)]
enum Edit {
    Insert(char),
    Backspace,
}
impl Edit {
    fn parse(sym: u32) -> Option<Self> {
        if sym == 0xff08 {
            return Some(Self::Backspace);
        }
        char::from_u32(smithay::input::keyboard::xkb::keysym_to_utf32(sym.into()))
            .filter(|c| !c.is_control())
            .map(Self::Insert)
    }
    fn apply(self, s: &mut String) -> bool {
        match self {
            Self::Backspace => s.pop().is_some(),
            Self::Insert(ch) if s.len() + ch.len_utf8() <= 128 => {
                s.push(ch);
                true
            }
            _ => false,
        }
    }
}
impl MyWm {
    pub fn cancel_text_repeat(&mut self) {
        if let Some((_, token)) = self.text_repeat.take() {
            self.loop_handle.remove(token);
        }
    }
    fn text_field(&self) -> Option<TextField> {
        if self.locked {
            return (self.internal_lock && !self.auth_pending).then_some(TextField::Lock);
        }
        if self.selecting || self.share.prompt().is_some() {
            return None;
        }
        if self.history_expanded {
            return Some(TextField::Dialog(self.history_notifications));
        }
        if self.clipboard_menu.is_some() {
            return Some(TextField::Clipboard);
        }
        if self.notice_history {
            return Some(TextField::Notices);
        }
        if let Some(m) = &self.wireless_menu {
            return (!m.busy && m.password.is_some()).then_some(TextField::Wireless);
        }
        if let Some(page) = self.timer_menu {
            return matches!(page, 1 | 2).then_some(TextField::Clock(page));
        }
        (self.menu.is_some() && self.settings_menu.is_none() && !self.logout_confirm)
            .then_some(TextField::Apps)
    }
    fn apply_edit(&mut self, target: TextField, edit: Edit) -> bool {
        match target {
            TextField::Apps => {
                let (q, selected) = self.menu.as_mut().unwrap();
                *selected = 0;
                edit.apply(q)
            }
            TextField::Dialog(_) => {
                self.history_motion = None;
                self.history_offset = 0;
                edit.apply(&mut self.dialog_query)
            }
            TextField::Clipboard => {
                self.clipboard_menu = Some(0);
                edit.apply(&mut self.history_query)
            }
            TextField::Notices => {
                self.notice_selected = 0;
                edit.apply(&mut self.history_query)
            }
            TextField::Wireless => self
                .wireless_menu
                .as_mut()
                .and_then(|m| m.password.as_mut())
                .is_some_and(|p| edit.apply(p)),
            TextField::Clock(page) => match edit {
                Edit::Insert(c) if c.is_ascii_digit() => {
                    self.clock_app.adjust(page, 0, Some(c as u8 - b'0'));
                    true
                }
                Edit::Backspace => {
                    let c = &mut self.clock_app;
                    if !c.typing {
                        c.field = c.field.saturating_sub(1);
                    }
                    let v = if page == 1 {
                        &mut c.alarm[c.field]
                    } else {
                        &mut c.timer[c.field]
                    };
                    *v = 0;
                    c.typing = false;
                    c.message.clear();
                    true
                }
                _ => false,
            },
            TextField::Lock => match edit {
                Edit::Backspace => {
                    let changed = !self.lock_password.is_empty();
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
                    changed
                }
                Edit::Insert(c) if self.lock_password.len() < 1020 => {
                    let mut buf = [0; 4];
                    self.lock_password
                        .extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    true
                }
                _ => false,
            },
        }
    }
    fn text_input(&mut self, raw: u32, sym: Option<u32>) -> bool {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        use std::time::Duration;
        let (Some(field), Some(edit)) = (self.text_field(), sym.and_then(Edit::parse)) else {
            return false;
        };
        if matches!(field, TextField::Clock(_))
            && matches!(edit,Edit::Insert(ch) if !ch.is_ascii_digit())
        {
            return false;
        }
        if !self.apply_edit(field, edit) || self.input_config.repeat_rate <= 0 {
            return true;
        }
        let delay = Duration::from_millis(self.input_config.repeat_delay as u64);
        let timer = Timer::from_duration(delay);
        // Repeat only edits, never dispatch a second key event or application shortcut.
        if let Ok(token) = self.loop_handle.insert_source(timer, move |_, _, data| {
            let state = &mut data.state;
            let rate = state.input_config.repeat_rate;
            if state.text_field() != Some(field) || rate <= 0 || !state.apply_edit(field, edit) {
                state.text_repeat = None;
                return TimeoutAction::Drop;
            }
            TimeoutAction::ToDuration(Duration::from_secs_f64(1. / rate as f64))
        }) {
            self.text_repeat = Some((raw, token));
        }
        true
    }
}
#[test]
fn repeated_text_is_bounded_and_deletes_unicode() {
    let mut s = String::new();
    for _ in 0..150 {
        Edit::Insert('é').apply(&mut s);
    }
    assert_eq!(s.len(), 128);
    for _ in 0..64 {
        assert!(Edit::Backspace.apply(&mut s));
    }
    assert!(!Edit::Backspace.apply(&mut s));
    assert!(Edit::parse(0xff0d).is_none());
}
