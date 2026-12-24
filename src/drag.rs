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
    output::Output,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point, Rectangle, Transform},
    wayland::compositor::{with_states, SurfaceAttributes},
};
pub struct Icon {
    pub surface: Option<WlSurface>,
    offset: Point<i32, Logical>,
}
impl Icon {
    pub fn new(surface: Option<WlSurface>, hotspot: Point<i32, Logical>) -> Self {
        let mut icon = Self {
            surface: surface.clone(),
            offset: (hotspot.x.saturating_neg(), hotspot.y.saturating_neg()).into(),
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
                self.offset.x = self.offset.x.saturating_add(delta.x);
                self.offset.y = self.offset.y.saturating_add(delta.y);
            }
        });
    }
}
/// The pointer grab, not the optional icon, is the authoritative lifetime.
pub(crate) fn pointer_grab_active(pointer: &smithay::input::pointer::PointerHandle<MyWm>) -> bool {
    use smithay::wayland::selection::data_device::{DnDGrab, ServerDnDGrab};
    pointer.with_grab(|_, grab|
        grab.downcast_ref::<DnDGrab<MyWm>>().is_some() ||
        grab.downcast_ref::<ServerDnDGrab<MyWm>>().is_some()
    ).unwrap_or(false)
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
    let pos = state.seat.get_pointer().unwrap().current_location();
    if let Some(surface) = dnd.surface.as_ref().filter(|s| s.is_alive()) {
        let loc = (pos + dnd.offset.to_f64()).to_physical_precise_round::<f64, i32>(scale);
        let icons: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(renderer, surface, loc, scale, 1., Kind::Unspecified);
        if !icons.is_empty() {
            state.stats.icon_frames += 1;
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
pub fn below_cursor(ui: &[MemoryRenderBufferRenderElement<GlesRenderer>]) -> usize {
    usize::from(ui.first().is_some_and(|e| e.kind() == Kind::Cursor))
}
