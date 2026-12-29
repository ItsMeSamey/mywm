use smithay::backend::input::*;
use std::path::PathBuf;

pub struct Remote;
#[derive(PartialEq, Eq, Hash)]
pub struct RemoteDevice(pub u8);
impl Device for RemoteDevice {
    fn id(&self) -> String {
        match self.0 {
            #[cfg(debug_assertions)] 1 => "mywm-fixture-keyboard-a",
            #[cfg(debug_assertions)] 2 => "mywm-fixture-keyboard-b",
            #[cfg(debug_assertions)] 3 => "mywm-fixture-pointer-a",
            #[cfg(debug_assertions)] 4 => "mywm-fixture-pointer-b",
            _ => "mywm-ipc",
        }.into()
    }
    fn name(&self) -> String {
        "mywm remote input".into()
    }
    fn has_capability(&self, c: DeviceCapability) -> bool {
        ((self.0<=2) && c==DeviceCapability::Keyboard) || (matches!(self.0,0|3|4) && c==DeviceCapability::Pointer)
    }
    fn usb_id(&self) -> Option<(u32, u32)> {
        None
    }
    fn syspath(&self) -> Option<PathBuf> {
        None
    }
}
pub struct Key(pub u64, pub u32, pub KeyState, pub u32, pub u8);
pub struct Button(pub u64, pub u32, pub ButtonState, pub u8);
pub struct Motion(pub u64, pub f64, pub f64);
pub struct Scroll(pub u64, pub f64, pub f64);
macro_rules! event {($($t:ty),*)=>{$(impl Event<Remote> for $t {
    fn time(&self)->u64{self.0}
    fn device(&self)->RemoteDevice{RemoteDevice(0)}
})*}}
event!(Motion, Scroll);
impl Event<Remote> for Button {
    fn time(&self)->u64 { self.0 }
    fn device(&self)->RemoteDevice { RemoteDevice(self.3) }
}
impl Event<Remote> for Key {
    fn time(&self)->u64{self.0}
    fn device(&self)->RemoteDevice{RemoteDevice(self.4)}
}
impl KeyboardKeyEvent<Remote> for Key {
    fn key_code(&self) -> Keycode {
        (self.1 + 8).into()
    }
    fn state(&self) -> KeyState {
        self.2
    }
    fn count(&self) -> u32 {
        self.3
    }
}
impl PointerButtonEvent<Remote> for Button {
    fn button_code(&self) -> u32 {
        self.1
    }
    fn state(&self) -> ButtonState {
        self.2
    }
}
impl PointerMotionEvent<Remote> for Motion {
    fn delta_x(&self) -> f64 {
        self.1
    }
    fn delta_y(&self) -> f64 {
        self.2
    }
    fn delta_x_unaccel(&self) -> f64 {
        self.1
    }
    fn delta_y_unaccel(&self) -> f64 {
        self.2
    }
}
impl PointerAxisEvent<Remote> for Scroll {
    fn amount(&self, a: Axis) -> Option<f64> {
        Some(match a {
            Axis::Horizontal => self.1,
            Axis::Vertical => self.2,
        })
    }
    fn amount_v120(&self, _: Axis) -> Option<f64> {
        None
    }
    fn source(&self) -> AxisSource {
        AxisSource::Continuous
    }
    fn relative_direction(&self, _: Axis) -> AxisRelativeDirection {
        AxisRelativeDirection::Identical
    }
}
impl InputBackend for Remote {
    type Device = RemoteDevice;
    type KeyboardKeyEvent = Key;
    type PointerAxisEvent = Scroll;
    type PointerButtonEvent = Button;
    type PointerMotionEvent = Motion;
    type PointerMotionAbsoluteEvent = UnusedEvent;
    type GestureSwipeBeginEvent = UnusedEvent;
    type GestureSwipeUpdateEvent = UnusedEvent;
    type GestureSwipeEndEvent = UnusedEvent;
    type GesturePinchBeginEvent = UnusedEvent;
    type GesturePinchUpdateEvent = UnusedEvent;
    type GesturePinchEndEvent = UnusedEvent;
    type GestureHoldBeginEvent = UnusedEvent;
    type GestureHoldEndEvent = UnusedEvent;
    type TouchDownEvent = UnusedEvent;
    type TouchUpEvent = UnusedEvent;
    type TouchMotionEvent = UnusedEvent;
    type TouchCancelEvent = UnusedEvent;
    type TouchFrameEvent = UnusedEvent;
    type TabletToolAxisEvent = UnusedEvent;
    type TabletToolProximityEvent = UnusedEvent;
    type TabletToolTipEvent = UnusedEvent;
    type TabletToolButtonEvent = UnusedEvent;
    type SwitchToggleEvent = UnusedEvent;
    type SpecialEvent = UnusedEvent;
}
