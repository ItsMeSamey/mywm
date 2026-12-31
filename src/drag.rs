//! Draw a drag icon from its Wayland surface tree. The compositor never
//! takes a screenshot or creates a texture the size of the dragged window.
use crate::MyWm;
use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            Element, Kind,
        },
        gles::GlesRenderer,
    },
    input::pointer as pt,
    output::Output,
    reexports::wayland_server::{protocol::{wl_surface::WlSurface, wl_data_source::WlDataSource}, Resource},
    utils::{Logical, Physical, Point, Rectangle, Serial, Transform},
    wayland::compositor::{with_states, SurfaceAttributes},
};
pub struct Icon {
    pub surface: Option<WlSurface>,
    source: Option<WlDataSource>,
    offset: Point<i32, Logical>,
}
impl Icon {
    pub fn new(surface: Option<WlSurface>, source: Option<WlDataSource>) -> Self {
        let mut icon = Self {
            surface: surface.clone(),
            source,
            // wl_data_device.start_drag: initially place the icon origin at the
            // pointer hotspot; only the icon surface offsets move that origin.
            offset: Default::default(),
        };
        if let Some(s) = surface {
            icon.committed(&s);
        }
        icon
    }
    pub fn committed(&mut self, s: &WlSurface) {
        with_states(s, |states| {
            if let Some(delta) = states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .buffer_delta
                .take()
            {
                self.apply_offset(delta);
            }
        });
    }

    fn apply_offset(&mut self, delta: Point<i32, Logical>) {
        self.offset.x = self.offset.x.saturating_add(delta.x);
        self.offset.y = self.offset.y.saturating_add(delta.y);
    }

    fn physical_location(&self, pointer: Point<f64, Logical>, scale: f64) -> Point<i32, Physical> {
        (pointer + self.offset.to_f64()).to_physical_precise_round::<f64, i32>(scale)
    }
}

#[test]
fn drag_icon_origin_tracks_only_its_own_offsets_and_output_scale() {
    let mut icon = Icon::new(None, None);
    // Pointer coordinates already denote the hotspot; a cursor image's
    // independent hotspot is not an icon-placement input.
    let pointer: Point<f64, Logical> = (100., 200.).into();
    for cursor_hotspot in [Point::<i32, Logical>::from((7, 11)), (20, 3).into()] {
        let cursor_origin = pointer - cursor_hotspot.to_f64();
        assert_ne!(cursor_origin, pointer);
        assert_eq!(icon.physical_location(pointer, 1.), Point::<i32, Physical>::from((100, 200)));
    }
    assert_eq!(icon.physical_location(pointer, 1.25), (125, 250).into());
    icon.apply_offset((-4, -4).into()); // actual Qt MyFM protocol delta
    assert_eq!(icon.physical_location(pointer, 1.25), (120, 245).into());
    icon.apply_offset((2, 0).into());
    let carried_pointer: Point<f64, Logical> = (200., 300.).into();
    assert_eq!(icon.physical_location(carried_pointer, 1.5), (297, 444).into());
}
/// The pointer grab, not the optional icon, is the authoritative lifetime.
pub(crate) fn pointer_grab_active(pointer: &smithay::input::pointer::PointerHandle<MyWm>) -> bool {
    use smithay::wayland::selection::data_device::{DnDGrab, ServerDnDGrab};
    pointer.with_grab(|_, grab|
        grab.downcast_ref::<DnDGrab<MyWm>>().is_some() ||
        grab.downcast_ref::<ServerDnDGrab<MyWm>>().is_some()
    ).unwrap_or(false)
}

// Only the active client pointer grab owns this operation. A client may
// explicitly destroy its source, or its original press surface may die
// on disconnect, while both the physical button and target remain held.
// An absent icon or local (source-less) drag does not imply owner death.
pub(crate) fn retire_dead_client_pointer_dnd(state: &mut MyWm) {
    let Some(dnd) = state.dnd.as_ref() else { return; };
    let Some(pointer) = state.pointer_seat().get_pointer() else { return; };
    use smithay::wayland::selection::data_device::DnDGrab;
    let client_grab = pointer.with_grab(|_, grab|
        grab.downcast_ref::<DnDGrab<MyWm>>().is_some()).unwrap_or(false);
    let source_dead = dnd.source.as_ref().is_some_and(|source| !source.is_alive());
    let origin_dead = state.bridged_origin_dead()||pointer.grab_start_data().is_some_and(|start|
        start.focus.as_ref().is_some_and(|(surface, _)| !surface.is_alive()));
    if !dead_client_dnd_owner(client_grab, source_dead, origin_dead) { return; }
    // Existing cancellation leaves/inactivates the exact target offer
    // before unsetting the grab, releases icon ownership and installs a
    // release drain. Smithay's dead-origin unset also cannot validate a
    // drop. Do not wait for a future pointer event or compositor redraw.
    let serial = smithay::utils::SERIAL_COUNTER.next_serial();
    let time = state.start_time.elapsed().as_millis() as u32;
    cancel_pointer_dnd(state, &pointer, serial, time);
}

fn dead_client_dnd_owner(client_grab: bool, source_dead: bool, origin_dead: bool) -> bool {
    client_grab && (source_dead || origin_dead)
}

#[test]
fn only_dead_exact_client_pointer_drag_owner_retires() {
    for (client, source, origin, expected) in [
        (true,false,false,false), (true,true,false,true),
        (true,false,true,true), (true,true,true,true),
        (false,false,false,false), (false,true,false,false),
        (false,false,true,false), (false,true,true,false),
    ] {
        assert_eq!(dead_client_dnd_owner(client, source, origin), expected);
    }
}

/// Only a real client pointer DnD with its original live press surface
/// can be carried by an explicit workspace command or shortcut.
pub(crate) fn live_client_pointer_dnd(pointer: &pt::PointerHandle<MyWm>) -> bool {
    use smithay::wayland::selection::data_device::DnDGrab;
    pointer.with_grab(|_, grab| grab.downcast_ref::<DnDGrab<MyWm>>().is_some())
        .unwrap_or(false)
        && pointer.grab_start_data().is_some_and(|start|
            start.focus.as_ref().is_some_and(|(surface, _)| surface.is_alive()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WorkspaceTransfer { None, File, Window }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WorkspaceSwitch { Ordinary, Command, Shortcut }

pub(crate) fn workspace_transfer(
    via: WorkspaceSwitch, live_file: bool, explicit_move: bool,
) -> WorkspaceTransfer {
    use WorkspaceSwitch::{Command, Shortcut};
    match (via, live_file, explicit_move) {
        (Command | Shortcut, true, false) => WorkspaceTransfer::File,
        (Shortcut, false, true) => WorkspaceTransfer::Window,
        _ => WorkspaceTransfer::None,
    }
}

#[test]
fn workspace_command_preserves_only_a_single_live_client_drag() {
    use WorkspaceSwitch::*;
    use WorkspaceTransfer::*;
    for via in [Ordinary, Command, Shortcut] {
        assert_eq!(workspace_transfer(via, false, false), None);
        assert_eq!(workspace_transfer(via, true, true), None);
    }
    assert_eq!(workspace_transfer(Ordinary, true, false), None);
    assert_eq!(workspace_transfer(Ordinary, false, true), None);
    assert_eq!(workspace_transfer(Command, true, false), File);
    assert_eq!(workspace_transfer(Command, false, true), None);
    assert_eq!(workspace_transfer(Shortcut, true, false), File);
    assert_eq!(workspace_transfer(Shortcut, false, true), Window);
}

/// After compositor cancellation, absorb the remaining physical button
/// stream. Restoring ordinary pointer focus immediately could send a release
/// (without its press) to another client or let a modal consume the release
/// before Smithay updates its physical pressed-button set.
struct CancelledPointerDrain {
    start: pt::GrabStartData<MyWm>,
}

macro_rules! drain_gestures {
    ($($method:ident: $kind:ident),+ $(,)?) => {
        $(fn $method(&mut self, _: &mut MyWm, _: &mut pt::PointerInnerHandle<'_, MyWm>,
                      _: &pt::$kind) {})+
    };
}

impl pt::PointerGrab<MyWm> for CancelledPointerDrain {
    fn motion(&mut self, state: &mut MyWm, handle: &mut pt::PointerInnerHandle<'_, MyWm>,
              _: Option<(WlSurface, Point<f64, Logical>)>, event: &pt::MotionEvent) {
        handle.motion(state, None, event);
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, state, event.serial, event.time, true);
        }
    }
    fn relative_motion(&mut self, _: &mut MyWm, _: &mut pt::PointerInnerHandle<'_, MyWm>,
                       _: Option<(WlSurface, Point<f64, Logical>)>, _: &pt::RelativeMotionEvent) {}
    fn button(&mut self, state: &mut MyWm, handle: &mut pt::PointerInnerHandle<'_, MyWm>,
              event: &pt::ButtonEvent) {
        // PointerHandle::button has already updated the physical pressed list.
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, state, event.serial, event.time, true);
        }
    }
    fn axis(&mut self, _: &mut MyWm, _: &mut pt::PointerInnerHandle<'_, MyWm>, _: pt::AxisFrame) {}
    fn frame(&mut self, state: &mut MyWm, handle: &mut pt::PointerInnerHandle<'_, MyWm>) {
        handle.frame(state);
    }
    drain_gestures!(
        gesture_swipe_begin: GestureSwipeBeginEvent,
        gesture_swipe_update: GestureSwipeUpdateEvent,
        gesture_swipe_end: GestureSwipeEndEvent,
        gesture_pinch_begin: GesturePinchBeginEvent,
        gesture_pinch_update: GesturePinchUpdateEvent,
        gesture_pinch_end: GesturePinchEndEvent,
        gesture_hold_begin: GestureHoldBeginEvent,
        gesture_hold_end: GestureHoldEndEvent,
    );
    fn start_data(&self) -> &pt::GrabStartData<MyWm> { &self.start }
    fn unset(&mut self, _: &mut MyWm) {}
}

pub(crate) fn cancel_drain_active(pointer: &pt::PointerHandle<MyWm>) -> bool {
    pointer.with_grab(|_, grab| grab.downcast_ref::<CancelledPointerDrain>().is_some())
        .unwrap_or(false)
}

/// Escape must be authoritative at the compositor: forwarding the key to
/// the drag source and awaiting its destroy request races a physical release.
/// Smithay's DnD unset hook can commit an accepted target, so first leave it.
pub(crate) fn cancel_pointer_dnd(state: &mut MyWm, pointer: &pt::PointerHandle<MyWm>,
                                 serial: Serial, time: u32) -> bool {
    if !pointer_grab_active(pointer) { return false; }
    let Some(mut start) = pointer.grab_start_data() else { return false; };
    let event = pt::MotionEvent { location: pointer.current_location(), serial, time };
    pointer.motion(state, None, &event);
    // Do not associate the discard grab with the former source surface:
    // destroying that surface must not bypass release draining.
    start.focus = None;
    pointer.set_grab(state, CancelledPointerDrain { start }, serial, pt::Focus::Clear);
    state.dnd = None;state.mark_bridged_drag_cancelled();
    state.retired_buffers = true;
    // A compositor-controlled drag may already have no held buttons. In
    // that case the drain's motion retires it immediately.
    pointer.motion(state, None, &event);
    pointer.frame(state);
    true
}

/// Retire a grabbed pointer whose exact owning window is being hidden.
/// The caller may already have dismissed its popup grab, so use the
/// captured start data rather than assuming a grab still exists. DnD must
/// take its authoritative cancellation path before any generic replacement.
pub(crate) fn cancel_hidden_pointer_grab(
    state: &mut MyWm, pointer: &pt::PointerHandle<MyWm>,
    mut start: pt::GrabStartData<MyWm>, serial: Serial, time: u32,
) {
    if cancel_drain_active(pointer) || cancel_pointer_dnd(state, pointer, serial, time) {
        return;
    }
    // Do not keep the hidden/destroyed surface alive or forward a release
    // without its corresponding press to whichever client is revealed.
    start.focus = None;
    pointer.set_grab(state, CancelledPointerDrain { start }, serial, pt::Focus::Clear);
    let event = pt::MotionEvent { location: pointer.current_location(), serial, time };
    pointer.motion(state, None, &event);
    pointer.frame(state);
    state.retired_buffers = true;
}

/// Real desktop drop target. Modal compositor UI never receives a client's
/// offer, and a release in that state must cancel (not drop on an old target).
pub(crate) fn pointer_target(
    state: &MyWm,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    if state.locked || state.selecting || state.share.prompt().is_some()
        || crate::render::drawer_open(state) || state.drag.is_some() || state.panel_drag.is_some() {
        None
    } else {
        state.surface_under(pos)
    }
}
smithay::backend::renderer::element::render_elements! {
 pub Overlay<=GlesRenderer>;
 Memory=MemoryRenderBufferRenderElement<GlesRenderer>,
 Surface=WaylandSurfaceRenderElement<GlesRenderer>,
}

pub fn frame(state: &MyWm, output: &Output) {
    if let Some(surface)=crate::cursor::client_surface(state){
        smithay::desktop::utils::send_frames_surface_tree(surface,output,state.start_time.elapsed(),Some(std::time::Duration::from_millis(16)),|_,_|Some(output.clone()));
    }
    if let Some(surface) = state
        .dnd
        .as_ref()
        .and_then(|i| i.surface.as_ref())
        .filter(|s| s.is_alive())
    {
        smithay::desktop::utils::send_frames_surface_tree(
            surface,
            output,
            state.start_time.elapsed(),
            Some(std::time::Duration::from_millis(16)),
            |_, _| Some(output.clone()),
        );
    }
}

// A single translucent texel is enough for a tile outline or iconless drag.
fn outline(renderer: &mut GlesRenderer, rect: Rectangle<i32, Logical>, scale: f64) -> Vec<Overlay> {
    thread_local! {static BLUE:MemoryRenderBuffer=MemoryRenderBuffer::from_slice(&[64,151,221,232],smithay::backend::allocator::Fourcc::Abgr8888,(1,1),1,Transform::Normal,None);}
    let (x, y) = (rect.loc.x, rect.loc.y);
    let (w, h) = (rect.size.w, rect.size.h);
    if w < 6 || h < 6 {
        return vec![];
    }
    BLUE.with(|pixel| {
        [
            (x, y, w, 2),
            (x, y + h - 2, w, 2),
            (x, y + 2, 2, h - 4),
            (x + w - 2, y + 2, 2, h - 4),
        ]
        .into_iter()
        .filter_map(|(x, y, w, h)| {
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (x as f64 * scale, y as f64 * scale),
                pixel,
                None,
                Some(Rectangle::from_size((1., 1.).into())),
                Some((w, h).into()),
                Kind::Unspecified,
            )
            .ok()
            .map(Overlay::Memory)
        })
        .collect()
    })
}

pub fn preview(state: &mut MyWm, renderer: &mut GlesRenderer, output: &Output) -> Vec<Overlay> {
    if state.locked || state.selecting || state.screenshot {
        return vec![];
    }
    let Some(dnd) = state.dnd.as_ref() else {
        if let Some(d) = state.drag.as_ref().filter(|d| d.moved && !d.resize) {
            // Keep a visible outline of the slot being vacated.
            return outline(renderer, d.rect, output.current_scale().fractional_scale());
        }
        return vec![];
    };
    let scale = output.current_scale().fractional_scale();
    let pos = state.pointer_seat().get_pointer().unwrap().current_location();
    if let Some(surface) = dnd.surface.as_ref().filter(|s| s.is_alive()) {
        let loc = dnd.physical_location(pos, scale);
        let icons: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(renderer, surface, loc, scale, 1., Kind::Unspecified);
        if !icons.is_empty() {
            #[cfg(debug_assertions)]
            { state.stats.icon_frames += 1; }
            return icons.into_iter().map(Overlay::Surface).collect();
        }
    }
    outline(
        renderer,
        Rectangle::new(
            pos.to_i32_round::<i32>() + Point::from((12, 12)),
            (28, 22).into(),
        ),
        scale,
    )
}

// Front to back. Keep an exact size hint so native Vec::splice can shift
// the desktop once and the nested renderer can collect straight into its scene.
pub fn front_layers<T>(
    client: impl Iterator<Item = T>,
    mut ui: impl Iterator<Item = T>,
    cursor_first: bool,
    preview: impl Iterator<Item = T>,
) -> impl Iterator<Item = T> {
    let cursor = if cursor_first { ui.next() } else { None };
    client.chain(cursor).chain(preview).chain(ui)
}

pub fn cursor_first(ui: &[MemoryRenderBufferRenderElement<GlesRenderer>]) -> bool {
    ui.first().is_some_and(|e| e.kind() == Kind::Cursor)
}

#[test]
fn front_layers_move_scene_once_without_temporary_allocations() {
    use crate::render::cache_tests::count_allocations;
    for (cursor, expected) in [
        (true, [1, 2, 3, 4, 5, 6, 7]),
        (false, [1, 2, 4, 5, 3, 6, 7]),
    ] {
        let mut scene = Vec::with_capacity(7);
        scene.push(7);
        let layers = front_layers([1, 2].into_iter(), [3, 6].into_iter(), cursor, [4, 5].into_iter());
        assert_eq!(layers.size_hint(), (6, Some(6)));
        let allocations = count_allocations(|| drop(scene.splice(..0, layers)));
        assert_eq!(allocations, [0; 3]);
        assert_eq!(scene, expected);
    }
}
