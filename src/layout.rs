use smithay::utils::{Logical, Rectangle};
pub fn tiles(area: Rectangle<i32, Logical>, count: usize) -> Vec<Rectangle<i32, Logical>> {
    if count == 0 {
        return vec![];
    }
    if count == 1 {
        return vec![area];
    }
    let left = area.size.w / 2;
    let mut result = vec![Rectangle::new(area.loc, (left, area.size.h).into())];
    for i in 0..count - 1 {
        let y = (area.size.h as i64 * i as i64 / (count - 1) as i64) as i32;
        let end = (area.size.h as i64 * (i + 1) as i64 / (count - 1) as i64) as i32;
        result.push(Rectangle::new(
            (area.loc.x + left, area.loc.y + y).into(),
            (area.size.w - left, end - y).into(),
        ));
    }
    result
}
impl crate::MyWm {
    pub fn retile(&mut self) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        self.floating
            .retain(|w| w.toplevel().is_some_and(|t| t.alive()));
        self.window_order
            .retain(|w| w.toplevel().is_some_and(|t| t.alive()));
        let windows: Vec<_> = self
            .window_order
            .iter()
            .filter(|w| {
                w.toplevel().is_some_and(|t| t.alive())
                    && !self.floating.contains(w)
                    && self.space.element_location(w).is_some()
            })
            .cloned()
            .collect();
        for g in &mut self.groups {
            g.retain(|w| self.window_order.contains(w));
        }
        self.groups.retain(|g| g.len() > 1);
        let mut slots: Vec<Vec<Window>> = vec![];
        for w in windows {
            if let Some(slot) = slots.iter_mut().find(|slot| {
                self.groups
                    .iter()
                    .any(|g| g.contains(&slot[0]) && g.contains(&w))
            }) {
                slot.push(w);
            } else {
                slots.push(vec![w]);
            }
        }
        for (slot, r) in slots.iter().zip(tiles(area, slots.len())) {
            for w in slot {
                if self
                    .drag
                    .as_ref()
                    .is_some_and(|d| d.moved && &d.window == w)
                {
                    continue;
                }
                let t = w.toplevel().unwrap();
                if t.with_pending_state(|s| s.states.contains(State::Fullscreen)) {
                    continue;
                }
                t.with_pending_state(|s| {
                    s.size = Some(r.size);
                    for flag in [
                        State::TiledLeft,
                        State::TiledRight,
                        State::TiledTop,
                        State::TiledBottom,
                    ] {
                        s.states.set(flag);
                    }
                });
                if t.is_initial_configure_sent() {
                    t.send_pending_configure();
                }
                if self.space.element_location(w) != Some(r.loc) {
                    self.space.map_element(w.clone(), r.loc, false);
                    for f in &self.floating {
                        if self.space.element_location(f).is_some() {
                            self.space.raise_element(f, false);
                        }
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_coverage() {
        let area = Rectangle::from_size((1919, 1079).into());
        assert_eq!(tiles(area, 1), vec![area]);
        for n in 2..10 {
            let t = tiles(area, n);
            assert_eq!(
                t.iter().map(|r| r.size.w * r.size.h).sum::<i32>(),
                1919 * 1079
            );
        }
    }
}

use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
use smithay::{desktop::Window, utils::Point};
pub struct Drag {
    pub window: Window,
    pub button: u32,
    pub resize: bool,
    pub start: Point<f64, Logical>,
    pub rect: Rectangle<i32, Logical>,
    pub moved: bool,
}

impl crate::MyWm {
    pub fn detach(&mut self, w: &Window) {
        for g in &mut self.groups {
            g.retain(|v| v != w);
        }
        self.groups.retain(|g| g.len() > 1);
    }
    pub fn join(&mut self, w: Window, target: Window) {
        self.detach(&w);
        self.floating.retain(|v| v != &w);
        if let Some(g) = self.groups.iter_mut().find(|g| g.contains(&target)) {
            g.push(w.clone());
        } else {
            self.groups.push(vec![target, w.clone()]);
        }
        self.space.raise_element(&w, true);
        self.retile();
    }
    pub fn move_drag(&mut self, pos: Point<f64, Logical>) {
        let Some(d) = &mut self.drag else { return };
        let delta = (pos - d.start).to_i32_round::<i32>();
        if !d.moved && delta.x.abs().max(delta.y.abs()) < 4 {
            return;
        }
        d.moved = true;
        let w = d.window.clone();
        let Some(t) = w.toplevel().filter(|t| t.alive()) else {
            self.drag = None;
            return;
        };
        if self.space.element_location(&w).is_none() {
            self.drag = None;
            return;
        }
        if d.resize {
            let size = d.rect.size;
            let first = !self.floating.contains(&w);
            t.with_pending_state(|s| {
                s.size = Some(((size.w + delta.x).max(96), (size.h + delta.y).max(64)).into());
                s.states.set(State::Resizing);
                for f in [
                    State::TiledLeft,
                    State::TiledRight,
                    State::TiledTop,
                    State::TiledBottom,
                ] {
                    s.states.unset(f);
                }
            });
            t.send_pending_configure();
            if first {
                self.detach(&w);
                self.floating.push(w);
                self.retile();
            }
        } else {
            self.space.map_element(w, d.rect.loc + delta, true);
        }
    }
    pub fn finish_drag(&mut self, pos: Point<f64, Logical>) {
        let Some(d) = self.drag.take() else { return };
        if d.resize && d.moved {
            if let Some(t) = d.window.toplevel().filter(|t| t.alive()) {
                t.with_pending_state(|s| {
                    s.states.unset(State::Resizing);
                });
                t.send_pending_configure();
            }
            return;
        }
        if !d.moved || self.space.element_location(&d.window).is_none() {
            return;
        }
        let p = pos.to_i32_floor();
        let target = self
            .space
            .elements()
            .rev()
            .find(|w| {
                *w != &d.window
                    && !self.floating.contains(w)
                    && self
                        .space
                        .element_geometry(w)
                        .is_some_and(|r| r.contains(p))
            })
            .cloned();
        if let Some(target) = target {
            self.join(d.window, target);
        } else {
            self.detach(&d.window);
            if !self.floating.contains(&d.window) {
                if let Some(t) = d.window.toplevel() {
                    t.with_pending_state(|s| {
                        for f in [
                            State::TiledLeft,
                            State::TiledRight,
                            State::TiledTop,
                            State::TiledBottom,
                        ] {
                            s.states.unset(f);
                        }
                    });
                    t.send_pending_configure();
                }
                self.floating.push(d.window);
            }
            self.retile();
        }
    }
}
