use crate::resource_identity::{same_object,same_optional};
use crate::MyWm;
use smithay::{
    input::pointer::{
        ClickGrab, GestureHoldEndEvent, GesturePinchEndEvent, GestureSwipeEndEvent, PointerHandle,
    },
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point, Rectangle, Size, SERIAL_COUNTER},
    wayland::{
        compositor::{self, RectangleKind, RegionAttributes, SurfaceAttributes},
        pointer_constraints::{
            with_pointer_constraint, PointerConstraint, PointerConstraintsHandler,
        },
    },
};

type Pos = Point<f64, Logical>;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientGesture {
    Swipe,
    Pinch,
    Hold,
}

type RegionSnapshot = smallvec::SmallVec<[(RectangleKind, Rectangle<i32, Logical>); 8]>;
fn snapshot(region: Option<&RegionAttributes>) -> Result<Option<RegionSnapshot>, ()> {
    region
        .map(|r| {
            if r.rects.len() > 128 {
                Err(())
            } else {
                Ok(RegionSnapshot::from_slice(&r.rects))
            }
        })
        .transpose()
}
fn inside_region(region: &RegionSnapshot, p: Pos) -> bool {
    let point: Point<i32, Logical> = (p.x.floor() as i32, p.y.floor() as i32).into();
    let mut inside = false;
    for (kind, rect) in region {
        if rect.contains(point) {
            inside = matches!(kind, RectangleKind::Add);
        }
    }
    inside
}
struct Limits {
    size: Size<i32, Logical>,
    input: Option<RegionSnapshot>,
    region: Option<RegionSnapshot>,
}
impl Limits {
    fn contains(&self, p: Pos) -> bool {
        p.x.is_finite()
            && p.y.is_finite()
            && p.x >= 0.
            && p.y >= 0.
            && p.x < f64::from(self.size.w)
            && p.y < f64::from(self.size.h)
            && self.input.as_ref().is_none_or(|r| inside_region(r, p))
            && self.region.as_ref().is_none_or(|r| inside_region(r, p))
    }
    // Split segments at region rectangle edges, so a fast movement cannot
    // jump across a disconnected island or a subtracted hole.
    fn clip(&self, start: Pos, end: Pos) -> Pos {
        if !self.contains(start) || !end.x.is_finite() || !end.y.is_finite() {
            return start;
        }
        let d = end - start;
        let count = self.input.as_ref().map_or(0, |r| r.len())
            + self.region.as_ref().map_or(0, |r| r.len());
        // Untrusted pathological regions cannot induce unbounded work.
        if count > 128 {
            return start;
        }
        let mut ts = smallvec::SmallVec::<[f64; 32]>::new();
        ts.extend([0., 1.]);
        let mut edge = |x: f64, y: f64, w: f64, h: f64| {
            for (v, a, b) in [
                (d.x, x - start.x, x + w - start.x),
                (d.y, y - start.y, y + h - start.y),
            ] {
                if v != 0. {
                    for t in [a / v, b / v] {
                        if t > 0. && t < 1. {
                            ts.push(t);
                        }
                    }
                }
            }
        };
        edge(0., 0., f64::from(self.size.w), f64::from(self.size.h));
        for r in self.input.iter().chain(self.region.iter()) {
            for (_, r) in r {
                edge(
                    f64::from(r.loc.x),
                    f64::from(r.loc.y),
                    f64::from(r.size.w),
                    f64::from(r.size.h),
                );
            }
        }
        ts.sort_unstable_by(f64::total_cmp);
        ts.dedup();
        let point = |t: f64| -> Pos { (start.x + d.x * t, start.y + d.y * t).into() };
        let mut last = 0.;
        for p in ts.windows(2) {
            let mid = (p[0] + p[1]) * 0.5;
            if !self.contains(point(mid)) {
                break;
            }
            last = mid;
            if self.contains(point(p[1])) {
                last = p[1];
            } else {
                break;
            }
        }
        if last == 1. {
            return end;
        }
        let mut lo = last;
        let mut hi = ts.iter().copied().find(|t| *t > lo).unwrap_or(1.);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if self.contains(point(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let p = point(lo);
        if self.contains(p) {
            p
        } else {
            start
        }
    }
}

impl MyWm {
    pub(crate) fn pointer_protocol_allowed(&self, pointer: &PointerHandle<Self>) -> bool {
        !self.locked
            && !self.selecting
            && !crate::render::drawer_open(self)
            && !self.submenu_open()
            && self.share.prompt().is_none()
            && self.drag.is_none()
            && self.dnd.is_none()
            && self.panel_drag.is_none()
            // Ordinary implicit client button grabs are not compositor
            // grabs: aiming and dragging must keep an active pointer lock.
            && (!pointer.is_grabbed() || pointer.with_grab(|_,g|g.downcast_ref::<ClickGrab<Self>>().is_some()).unwrap_or(false))
    }
    pub(crate) fn protocol_focus(&self, pointer: &PointerHandle<Self>) -> Option<(WlSurface, Pos)> {
        if !self.pointer_protocol_allowed(pointer) {
            return None;
        }
        let old = pointer.current_focus()?;
        self.surface_under(pointer.current_location())
            .filter(|(s, _)| s == &old && s.is_alive())
    }
    fn pointer_limits(
        &self,
        pointer: &PointerHandle<Self>,
    ) -> Option<(WlSurface, Pos, Limits, bool)> {
        let surface = pointer.current_focus()?;
        if !surface.is_alive() {
            return None;
        }
        let (locked, region, active) = with_pointer_constraint(&surface, pointer, |c| {
            c.map(|c| {
                (
                    matches!(&*c, PointerConstraint::Locked(_)),
                    snapshot(c.region()),
                    c.is_active(),
                )
            })
        })?;
        let Some((_, origin)) = self.protocol_focus(pointer) else {
            if active {
                with_pointer_constraint(&surface, pointer, |c| {
                    if let Some(c) = c {
                        if c.is_active() {
                            c.deactivate();
                        }
                    }
                });
            }
            return None;
        };
        // A keyboard focus change must be an escape from a lock even when
        // the physical pointer is stationary over the previous toplevel.
        let keyboard_root = self
            .popup_keyboard_root()
            .or_else(|| self.seat.get_keyboard()?.current_focus());
        let same_root = self
            .space
            .element_under(pointer.current_location())
            .is_some_and(|(w, _)| {
                w.toplevel()
                    .is_some_and(|t| same_optional(Some(t.wl_surface()),keyboard_root.as_ref()))
            });
        let limits = if same_root {
            smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |s| {
                s.surface_size()
            })
            .flatten()
            .and_then(|size| {
                let input = compositor::with_states(&surface, |s| {
                    snapshot(
                        s.cached_state
                            .get::<SurfaceAttributes>()
                            .current()
                            .input_region
                            .as_ref(),
                    )
                })
                .ok()?;
                Some(Limits {
                    size,
                    input,
                    region: region.ok()?,
                })
            })
        } else {
            None
        };
        if let Some(limits) = limits.filter(|l| l.contains(pointer.current_location() - origin)) {
            if !active {
                with_pointer_constraint(&surface, pointer, |c| {
                    if let Some(c) = c {
                        if !c.is_active() {
                            c.activate();
                        }
                    }
                });
            }
            Some((surface, origin, limits, locked))
        } else {
            if active {
                with_pointer_constraint(&surface, pointer, |c| {
                    if let Some(c) = c {
                        if c.is_active() {
                            c.deactivate();
                        }
                    }
                });
            }
            None
        }
    }
    pub(crate) fn constrain_pointer(&self, pointer: &PointerHandle<Self>, end: Pos) -> (Pos, bool) {
        let Some((surface, origin, limits, locked)) = self.pointer_limits(pointer) else {
            return (end, false);
        };
        let start = pointer.current_location();
        if locked {
            return (start, true);
        }
        let p = origin + limits.clip(start - origin, end - origin);
        if self.surface_under(p).is_some_and(|(s, _)| same_object(&s,&surface)) {
            (p, false)
        } else {
            (start, false)
        }
    }
    /// A client geometry commit may move the surface beneath a stationary
    /// pointer. Update real pointer enter/leave/local coordinates when needed,
    /// but never convert a client's commit into a keyboard focus action.
    /// Route physical absolute motion to the exact domain of the actual
    /// hit. Ordinary hover leaves the prior *visible* pointer owner, while
    /// a parked hidden bank receives no fabricated leave or new motion.
    /// An actual implicit/explicit grab owns its held stream until released;
    /// cross-domain DnD gets an explicit transfer path, never a foreign hit.
    pub(crate) fn route_domain_pointer_motion(&mut self,mut focus:Option<(WlSurface,Pos)>,event:&smithay::input::pointer::MotionEvent)->Option<PointerHandle<Self>>{
        let mut pointer=self.pointer_seat().get_pointer()?;
        if self.isolation_enabled(){
            let old=self.domain_seats.pointer_domain();
            let parked=self.domain_seats.take_pointer_parked();
            let requested=focus.as_ref().and_then(|(surface,_)|crate::session_domain::object_id(surface)).map(|id|id.domain);
            let target=requested.unwrap_or(if parked{self.domain_seats.active_domain()}else{old});
            if target!=old&&crate::drag::pointer_grab_active(&pointer)&&self.transfer_domain_drag(target,event){
                pointer=self.pointer_seat().get_pointer()?;
            }else if target!=old&&(parked||(!pointer.is_grabbed()&&!pointer.has_pressed_buttons())){
                // Cancel real gesture ownership before changing the routing
                // seat. A parked hidden popup keeps its actual pointer grab.
                if !parked{self.cancel_client_gesture();pointer.motion(self,None,event);pointer.frame(self);}
                if let Some(seat)=self.activate_domain_pointer(target){
                    pointer=seat.get_pointer()?;
                }
            }
            let owner=self.domain_seats.pointer_domain();
            focus=focus.filter(|(surface,_)|crate::session_domain::object_id(surface).is_some_and(|id|id.domain==owner));
        }
        pointer.motion(self,focus,event);pointer.frame(self);Some(pointer)
    }

    pub(crate) fn refresh_committed_geometry_pointer(&mut self, changed: &smithay::desktop::Window) {
        let Some(pointer) = self.pointer_seat().get_pointer() else { return; };
        // Leave existing grabs (including client drag and explicit popups),
        // compositor overlays and locked pointers on their previous protocol
        // paths. The ordinary refresh still retires invalid constraints.
        if pointer.is_grabbed() || !self.pointer_protocol_allowed(&pointer)
            || self.pointer_limits(&pointer).is_some_and(|(_, _, _, locked)| locked)
        {
            self.refresh_pointer_protocol();
            return;
        }
        let pos = pointer.current_location();
        let affected = self.space.element_under(pos).is_some_and(|(w, _)| w == changed);
        let target = self.surface_under(pos).map(|(surface, _)| surface);
        if affected || !same_optional(pointer.current_focus().as_ref(),target.as_ref()) {
            // This path sends pointer motion/frame only; it deliberately
            // does not call focus_hovered_window().
            self.refresh_workspace_pointer();
        } else {
            // An unrelated commit must not manufacture pointer motion either.
            self.refresh_pointer_protocol();
        }
    }
    pub(crate) fn refresh_pointer_protocol(&mut self) {
        let Some(pointer) = self.pointer_seat().get_pointer() else {
            return;
        };
        let _ = self.pointer_limits(&pointer);
        if self.client_gesture.is_some() && self.protocol_focus(&pointer).is_none() {
            self.cancel_client_gesture();
        }
    }
    pub(crate) fn cancel_client_gesture(&mut self) {
        let Some(kind) = self.client_gesture.take() else {
            return;
        };
        let Some(pointer) = self.pointer_seat().get_pointer() else {
            return;
        };
        let time = self.start_time.elapsed().as_millis() as u32;
        let serial = SERIAL_COUNTER.next_serial();
        match kind {
            ClientGesture::Swipe => pointer.gesture_swipe_end(
                self,
                &GestureSwipeEndEvent {
                    serial,
                    time,
                    cancelled: true,
                },
            ),
            ClientGesture::Pinch => pointer.gesture_pinch_end(
                self,
                &GesturePinchEndEvent {
                    serial,
                    time,
                    cancelled: true,
                },
            ),
            ClientGesture::Hold => pointer.gesture_hold_end(
                self,
                &GestureHoldEndEvent {
                    serial,
                    time,
                    cancelled: true,
                },
            ),
        }
    }
}
impl PointerConstraintsHandler for MyWm {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if same_optional(pointer.current_focus().as_ref(),Some(surface)) {
            let _ = self.pointer_limits(pointer);
        }
    }
    // The position hint is optional; do not warp the seat on client exit.
    fn cursor_position_hint(
        &mut self,
        _surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        _location: Pos,
    ) {
    }
}
smithay::delegate_pointer_constraints!(MyWm);
smithay::delegate_relative_pointer!(MyWm);
smithay::delegate_pointer_gestures!(MyWm);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confinement_respects_subtracted_holes_and_surface_edges() {
        let limits = Limits {
            size: (100, 100).into(),
            input: None,
            region: Some(smallvec::smallvec![
                (
                    RectangleKind::Add,
                    Rectangle::new((0, 0).into(), (100, 100).into()),
                ),
                (
                    RectangleKind::Subtract,
                    Rectangle::new((40, 0).into(), (20, 100).into()),
                ),
            ]),
        };
        let q = limits.clip((10., 20.).into(), (90., 20.).into());
        assert!(q.x < 40. && q.x > 39.99);
        let q = limits.clip((90., 20.).into(), (10., 20.).into());
        assert!(q.x >= 60. && q.x < 60.01);
        let q = limits.clip((10., 20.).into(), (-30., 20.).into());
        assert!(q.x >= 0. && q.x < 0.01);
        assert_eq!(
            limits.clip((10., 20.).into(), (15.5, 22.).into()),
            (15.5, 22.).into()
        );
    }
    #[test]
    fn surface_input_region_is_intersected_with_constraint() {
        let limits = Limits {
            size: (50, 50).into(),
            region: Some(smallvec::smallvec![(
                RectangleKind::Add,
                Rectangle::new((0, 0).into(), (30, 50).into())
            )]),
            input: Some(smallvec::smallvec![(
                RectangleKind::Add,
                Rectangle::new((0, 0).into(), (50, 10).into())
            )]),
        };
        let q = limits.clip((10., 4.).into(), (40., 21.).into());
        assert!(q.y < 10. && q.y > 9.99 && q.x < 30.);
        assert!(!limits.contains((10., 10.).into()));
        assert!(!limits.contains((30., 4.).into()));
    }
    #[test]
    fn excessive_regions_are_never_copied_into_motion_state() {
        let huge = RegionAttributes {
            rects: vec![
                (
                    RectangleKind::Add,
                    Rectangle::new((0, 0).into(), (5, 5).into())
                );
                129
            ],
        };
        assert!(snapshot(Some(&huge)).is_err());
        assert!(snapshot(None).unwrap().is_none());
    }
}
