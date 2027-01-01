use smithay::utils::{Logical, Rectangle};

#[derive(Default, Clone)]
pub struct Splits {
    master: Option<f64>,
    // Each extra leaf splits one existing slot, in creation order.
    cuts: Vec<Cut>,
    edges: Vec<f64>,
}
#[derive(Clone)]
struct Cut {
    count: usize,
    slot: usize,
    vertical: bool,
    ratio: f64,
}
impl Cut {
    fn vertical_for(&self, area: Rectangle<i32, Logical>) -> bool {
        // Preserve the intended orientation whenever it can produce two
        // positive children; a one-pixel axis may still have usable room
        // along the other axis.
        if self.vertical && area.size.h < 2 && area.size.w >= 2 { false }
        else if !self.vertical && area.size.w < 2 && area.size.h >= 2 { true }
        else { self.vertical }
    }
    fn halves(&self, area: Rectangle<i32, Logical>) -> [Rectangle<i32, Logical>; 2] {
        let (mut first, mut second) = (area, area);
        if self.vertical_for(area) {
            if area.size.h < 2 { return [area, area]; }
            first.size.h = ((area.size.h as f64 * self.ratio).floor() as i32).clamp(1,area.size.h-1);
            second.loc.y = second.loc.y.saturating_add(first.size.h);
            second.size.h -= first.size.h;
        } else {
            if area.size.w < 2 { return [area, area]; }
            first.size.w = ((area.size.w as f64 * self.ratio).floor() as i32).clamp(1,area.size.w-1);
            second.loc.x = second.loc.x.saturating_add(first.size.w);
            second.size.w -= first.size.w;
        }
        [first, second]
    }
}
/// A master/stack split cannot fit more positive rows than output pixels.
/// Only in that degenerate case use a compact grid of positive rectangles.
/// If even one pixel per window is impossible, reuse grid slots rather than
/// emitting a zero-size xdg configure (which means client-chosen size).
fn tiny_tiles(area: Rectangle<i32, Logical>, count: usize) -> Vec<Rectangle<i32, Logical>> {
    if count==0 || area.size.w<=0 || area.size.h<=0{return Vec::new();}
    let w=area.size.w as usize;let h=area.size.h as usize;
    let cells=count.min(w.saturating_mul(h));
    let cols=cells.div_ceil(h).max(1).min(w);
    let rows=cells.div_ceil(cols);
    let boundary=|extent:usize,i:usize,n:usize| ((extent as u64*i as u64)/n as u64) as i32;
    (0..count).map(|i|{
        let k=i%cells;let row=k/cols;let col=k%cols;
        let row_cols=cols.min(cells-row*cols);
        let x=boundary(w,col,row_cols);let end_x=boundary(w,col+1,row_cols);
        let y=boundary(h,row,rows);let end_y=boundary(h,row+1,rows);
        Rectangle::new((area.loc.x.saturating_add(x),area.loc.y.saturating_add(y)).into(),(end_x-x,end_y-y).into())
    }).collect()
}
impl Splits {
    fn tiles(
        &mut self,
        area: Rectangle<i32, Logical>,
        count: usize,
    ) -> Vec<Rectangle<i32, Logical>> {
        if area.size.w<=0 || area.size.h<=0{return Vec::new();}
        self.cuts.retain(|c| c.count <= count);
        let mut result = self.base_tiles(area, count - self.cuts.len());
        for cut in &self.cuts {
            let parent=result[cut.slot];
            if parent.size.w==1&&parent.size.h==1&&count<=(area.size.w as usize).saturating_mul(area.size.h as usize) {
                // Saved local splits exhausted a single pixel, but the
                // whole output still has room. Temporarily use the grid
                // rather than overlap; retain cuts for the next expansion.
                return tiny_tiles(area,count);
            }
            let halves = cut.halves(parent);
            result.splice(cut.slot..=cut.slot, halves);
        }
        result
    }
    fn base_tiles(
        &mut self,
        area: Rectangle<i32, Logical>,
        count: usize,
    ) -> Vec<Rectangle<i32, Logical>> {
        if count < 2 {
            return if count == 1 { vec![area] } else { vec![] };
        }
        let n = count - 1;
        if self.edges.len() != n + 1 {
            self.edges = (0..=n).map(|i| i as f64 / n as f64).collect();
        }
        if area.size.w<2 || (area.size.h as usize)<n {return tiny_tiles(area,count);}
        let left = ((area.size.w as f64 * self.master.unwrap_or(0.5)).floor() as i32).clamp(1,area.size.w-1);
        let mut result = vec![Rectangle::new(area.loc, (left, area.size.h).into())];
        let mut y=0;
        for (index,pair) in self.edges.windows(2).enumerate() {
            // Existing user ratios may collapse after a drastic output
            // shrink. Reserve one pixel for every remaining row, avoiding
            // overlap whenever the stack has enough physical rows.
            let remaining=(n-index-1) as i32;
            let end=((area.size.h as f64*pair[1]).round() as i32).clamp(y+1,area.size.h-remaining);
            result.push(Rectangle::new(
                (area.loc.x.saturating_add(left), area.loc.y.saturating_add(y)).into(),
                (area.size.w-left,end-y).into(),
            ));
            y=end;
        }
        result
    }
    fn insert_at_cursor(
        &mut self,
        area: Rectangle<i32, Logical>,
        count: usize,
        cursor: Point<i32, Logical>,
    ) -> Option<(usize, bool)> {
        let tiles = self.tiles(area, count);
        let slot = tiles.iter().position(|r| r.contains(cursor))?;
        let rect = tiles[slot];
        let vertical = count > 1 && rect.size.h > rect.size.w;
        let cut = Cut {
            count: count + 1,
            slot,
            vertical,
            ratio: 0.5,
        };
        let before = cut.halves(rect)[0].contains(cursor);
        self.cuts.push(cut);
        Some((slot, before))
    }
    pub(crate) fn adjust(
        &mut self,
        area: Rectangle<i32, Logical>,
        rect: Rectangle<i32, Logical>,
        start: Point<f64, Logical>,
        delta: Point<i32, Logical>,
    ) {
        // A mode transition can temporarily leave no drawable output. In
        // particular, do not index saved cuts into an empty base tile list.
        if area.size.w<=0 || area.size.h<=0 { return; }
        if let Some(last) = self.cuts.last() {
            let mut regions = self.base_tiles(area, last.count - self.cuts.len());
            let mut parents = Vec::new();
            for cut in &self.cuts {
                let parent = regions[cut.slot];
                if parent.size.w==1&&parent.size.h==1 {return;}
                parents.push(parent);
                regions.splice(cut.slot..=cut.slot, cut.halves(parent));
            }
            for (cut, parent) in self.cuts.iter_mut().zip(parents).rev() {
                if parent.contains(rect.loc) {
                    let (length, change, min) = if cut.vertical_for(parent) {
                        (parent.size.h, delta.y, 64.)
                    } else {
                        (parent.size.w, delta.x, 96.)
                    };
                    let limit = (min / length.max(1) as f64).min(0.5);
                    cut.ratio =
                        (cut.ratio + change as f64 / length.max(1) as f64).clamp(limit, 1. - limit);
                    return;
                }
            }
        }
        if area.size.w<2 || (area.size.h.max(0) as usize)<self.edges.len().saturating_sub(1) {return;}
        let x = rect.loc.x - area.loc.x;
        let split = if x == 0 { rect.size.w } else { x };
        let width = area.size.w.max(1) as f64;
        let min = (120. / width).min(0.4);
        self.master = Some(((split + delta.x) as f64 / width).clamp(min, 1. - min));
        if x == 0 || self.edges.len() < 3 {
            return;
        }
        let y = rect.loc.y - area.loc.y;
        let end = y + rect.size.h;
        let top = end >= area.size.h
            || (y > 0 && start.y < (rect.loc.y as f64 + rect.size.h as f64 / 2.));
        let edge = if top { y } else { end };
        let height = area.size.h.max(1) as f64;
        let Some(i) = (1..self.edges.len() - 1)
            .min_by_key(|&i| ((self.edges[i] * height).round() as i32 - edge).abs())
        else {
            return;
        };
        let lo = self.edges[i - 1] + 64. / height;
        let hi = self.edges[i + 1] - 64. / height;
        if lo <= hi {
            self.edges[i] = ((edge + delta.y) as f64 / height).clamp(lo, hi);
        }
    }
}
fn retain_group_members<T>(groups: &mut Vec<Vec<T>>, mut keep: impl FnMut(&T) -> bool) {
    for group in groups.iter_mut() {
        group.retain(&mut keep);
    }
    groups.retain(|g| !g.is_empty());
}

// Retiling runs during interactive resize. Do not allocate an intermediate
// window list or walk prior slots for windows that have no tab group.
fn group_slots<T: PartialEq>(
    windows: impl Iterator<Item = T>,
    groups: &[Vec<T>],
) -> Vec<Vec<T>> {
    if groups.is_empty() {
        return windows.map(|window| vec![window]).collect();
    }
    let mut slots: Vec<Vec<T>> = Vec::new();
    for window in windows {
        let mut memberships = groups.iter().filter(|group| group.contains(&window));
        if let Some(group) = memberships.next() {
            let slot = if memberships.next().is_none() {
                slots.iter_mut().find(|slot| group.contains(&slot[0]))
            } else {
                // Keep the original first-slot rule even for overlapping groups.
                slots.iter_mut().find(|slot| {
                    groups.iter().any(|group| group.contains(&window) && group.contains(&slot[0]))
                })
            };
            if let Some(slot) = slot {
                slot.push(window);
                continue;
            }
        }
        slots.push(vec![window]);
    }
    slots
}

impl crate::MyWm {
    pub fn retile(&mut self) {
        self.retile_with_hover_focus(true);
    }

    pub(crate) fn retile_with_hover_focus(&mut self, refresh_hover: bool) {
        self.visibility.changed();
        // A hidden client may have committed a new SHM buffer while another
        // workspace consumed the dirty flag. Import it before normal rendering.
        self.shm_dirty = true;
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        if area.size.w<=0 || area.size.h<=0 {return;}
        self.floating
            .retain(|w| w.toplevel().is_some_and(|t| t.alive()));
        self.window_order
            .retain(|w| w.toplevel().is_some_and(|t| t.alive()));
        use smithay::desktop::space::{RenderZindex, SpaceElement};
        // Keep focus raises within a layer, including hit testing. Only a
        // layer transition needs to re-sort an already mapped window.
        let mut moved = false;
        for w in &self.window_order {
            let Some(loc) = self.space.element_location(w) else {
                continue;
            };
            let z = RenderZindex::Shell as u8 + u8::from(self.floating.contains(w));
            if w.z_index() != z {
                w.override_z_index(z);
                self.space.raise_element(w, false);
                moved = true;
            }
            let Some(t) = w.toplevel() else { continue };
            if t.with_pending_state(|s| {
                let expanded =
                    s.states.contains(State::Fullscreen) || s.states.contains(State::Maximized);
                if expanded {
                    s.size = Some(area.size);
                }
                expanded
            }) {
                if loc != area.loc {
                    self.space.map_element(w.clone(), area.loc, false);
                }
                if t.is_initial_configure_sent() {
                    t.send_pending_configure();
                }
            }
        }
        retain_group_members(&mut self.groups, |w| self.window_order.contains(w));
        let slots = self.tiled_slots();
        for (slot, r) in slots
            .iter()
            .zip(self.splits[self.active_workspace].tiles(area, slots.len()))
        {
            for w in slot {
                if self.drag.as_ref().is_some_and(|d| {
                    d.moved
                        && !d.resize
                        && (&d.window == w || d.members.iter().any(|(member, _)| member == w))
                }) {
                    continue;
                }
                let t = w.toplevel().unwrap();
                if t.with_pending_state(|s| {
                    s.states.contains(State::Fullscreen) || s.states.contains(State::Maximized)
                }) {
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
                    moved = true;
                    self.space.map_element(w.clone(), r.loc, false);
                }
            }
        }
        if moved && refresh_hover {
            self.refresh_hover_focus();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiled_slot_grouping_keeps_first_visible_representative_and_catalog_order() {
        let groups = vec![vec![1, 4, 9], vec![2, 5], vec![4, 7]];
        let windows = [8, 4, 3, 2, 7, 9, 5, 6, 1];
        for absent in 0..10 {
            let visible = || windows.iter().copied().filter(|w| *w != absent);
            for groups in [&groups[..], &[]] {
                let mut expected: Vec<Vec<u32>> = Vec::new();
                for window in visible() {
                    if let Some(slot) = expected.iter_mut().find(|slot| {
                        groups.iter().any(|group| group.contains(&slot[0]) && group.contains(&window))
                    }) {
                        slot.push(window);
                    } else {
                        expected.push(vec![window]);
                    }
                }
                assert_eq!(group_slots(visible(), groups), expected);
            }
        }
        assert_eq!(group_slots([8, 4, 3, 2, 7, 9, 5, 6, 1].into_iter(), &groups),
                   [vec![8], vec![4, 7, 9, 1], vec![3], vec![2, 5], vec![6]]);
        assert!(group_slots(std::iter::empty::<u32>(), &groups).is_empty());
    }
    #[test]
    fn tiny_tiles_never_generate_zero_configures_and_grid_overlaps_only_if_exhausted() {
        for w in 1..=12 { for h in 1..=12 { for count in 1..=32 {
            let area=Rectangle::new((3,7).into(),(w,h).into());
            let mut splits=Splits::default();let tiles=splits.tiles(area,count);assert_eq!(tiles.len(),count);
            let mut seen=vec![0u8;(w*h) as usize];
            for tile in tiles {
                assert!(tile.size.w>0&&tile.size.h>0&&tile.loc.x>=3&&tile.loc.y>=7);
                assert!(tile.loc.x+tile.size.w<=3+w&&tile.loc.y+tile.size.h<=7+h);
                for y in tile.loc.y-7..tile.loc.y-7+tile.size.h {for x in tile.loc.x-3..tile.loc.x-3+tile.size.w {
                    seen[(y*w+x) as usize]+=1;
                }}
            }
            if count<=(w*h) as usize {assert!(seen.iter().all(|v|*v==1),"{w}x{h} count={count}");}
            else {assert!(seen.iter().all(|v|*v>=1));}
        }}}
    }
    #[test]
    fn invalid_output_adjustment_preserves_saved_local_splits() {
        let area = Rectangle::new((0,0).into(), (8,8).into());
        let mut splits = Splits::default();
        assert!(splits.insert_at_cursor(area, 2, (1,1).into()).is_some());
        let before=splits.tiles(area,3);
        for size in [(0,0),(0,10),(10,0),(-1,10),(10,-1)] {
            // Smithay's constructor debug-asserts nonnegative dimensions;
            // direct public field writes model a corrupted external size.
            let mut invalid=Rectangle::new((0,0).into(),(0,0).into());
            invalid.size.w=size.0;invalid.size.h=size.1;
            splits.adjust(invalid,before[0],(0.,0.).into(),(1,1).into());
            assert_eq!(splits.cuts.len(),1);
        }
        assert_eq!(splits.tiles(area,3),before);
    }
    #[test]
    fn shrunken_output_reserves_distinct_rows_with_skewed_saved_ratios() {
        let mut splits=Splits{master:Some(0.01),cuts:Vec::new(),edges:vec![0.,0.01,0.99,1.]};
        let area=Rectangle::new((0,0).into(),(2,3).into());let rects=splits.tiles(area,4);
        assert_eq!(rects[0].size,(1,3).into());
        for (i,r) in rects[1..].iter().enumerate(){assert_eq!(r.loc,(1,i as i32).into());assert_eq!(r.size,(1,1).into());}
    }
    #[test]
    fn exhausted_local_cut_uses_available_pixels_elsewhere() {
        let mut splits=Splits{master:None,cuts:vec![Cut{count:3,slot:0,vertical:true,ratio:0.5},Cut{count:4,slot:0,vertical:true,ratio:0.5}],edges:Vec::new()};
        let area=Rectangle::new((0,0).into(),(2,2).into());let tiles=splits.tiles(area,4);
        let mut positions=std::collections::HashSet::new();for r in tiles {assert_eq!(r.size,(1,1).into());assert!(positions.insert((r.loc.x,r.loc.y)));}
        assert_eq!(positions.len(),4);assert_eq!(splits.cuts.len(),2);
    }
    #[test]
    fn tiny_split_uses_other_axis_before_duplicating_exhausted_pixel() {
        for vertical in [false,true] {for (w,h) in [(1,1),(1,17),(17,1),(2,2),(7680,4320)] {
            let area=Rectangle::new((11,19).into(),(w,h).into());
            for ratio in [0.,0.01,0.5,0.99,1.] {
                let cut=Cut{count:2,slot:0,vertical,ratio};let [a,b]=cut.halves(area);
                assert!(a.size.w>0&&a.size.h>0&&b.size.w>0&&b.size.h>0);
                if w*h>1 {assert_eq!(a.size.w*a.size.h+b.size.w*b.size.h,w*h);}
                else {assert_eq!(a,area);assert_eq!(b,area);}
            }
        }}
    }
    #[test]
    fn group_mode_survives_until_last_member_leaves() {
        let mut groups = vec![vec![1], vec![2, 3]];
        retain_group_members(&mut groups, |w| *w != 2);
        assert_eq!(groups, vec![vec![1], vec![3]]);
        retain_group_members(&mut groups, |w| *w != 1);
        assert_eq!(groups, vec![vec![3]]);
        retain_group_members(&mut groups, |_| false);
        assert!(groups.is_empty());
    }
    #[test]
    fn divider_resize() {
        let mut splits = Splits::default();
        let area = Rectangle::from_size((1920, 1080).into());
        let rect = splits.tiles(area, 3)[1];
        splits.adjust(area, rect, (1040., 380.).into(), (-130, 50).into());
        let t = splits.tiles(area, 3);
        assert_eq!(
            (t[0].size.w, t[1].loc.x, t[1].size.h, t[2].loc.y),
            (830, 830, 590, 590)
        );
        assert_eq!(t[1].size.h + t[2].size.h, 1080);
    }
    #[test]
    fn local_cuts_preserve_neighbors_and_collapse() {
        let area = Rectangle::from_size((1919, 1079).into());
        let mut s = Splits::default();
        let original = s.tiles(area, 2);
        s.cuts.push(Cut {
            count: 3,
            slot: 0,
            vertical: true,
            ratio: 0.5,
        });
        let t = s.tiles(area, 3);
        assert_eq!(t[2], original[1]);
        assert_eq!(t[0].size.h + t[1].size.h, 1079);
        assert_eq!(t[1].loc.y, t[0].size.h);
        s.cuts.push(Cut {
            count: 4,
            slot: 1,
            vertical: false,
            ratio: 0.5,
        });
        let u = s.tiles(area, 4);
        assert_eq!(u[1].size.w + u[2].size.w, t[1].size.w);
        assert_eq!(u[3], original[1]);
        assert_eq!(s.tiles(area, 2), original);
        assert!(s.cuts.is_empty());
    }
    #[test]
    fn cursor_insertion_splits_pointed_tile() {
        let area = Rectangle::from_size((1920, 1080).into());
        for (x, before) in [(100, true), (1800, false)] {
            let mut s = Splits::default();
            assert_eq!(
                s.insert_at_cursor(area, 1, (x, 500).into()),
                Some((0, before))
            );
            assert!(s.tiles(area, 2)[usize::from(!before)].contains((x, 500)));
            let old = s.tiles(area, 2);
            assert_eq!(
                s.insert_at_cursor(area, 2, (100, 900).into()),
                Some((0, false))
            );
            let new = s.tiles(area, 3);
            assert_eq!(new[2], old[1]);
            assert!(new[1].contains((100, 900)));
        }
    }
    #[test]
    fn repeated_cursor_insertions_preserve_coverage() {
        let area = Rectangle::new((50, 30).into(), (1919, 1079).into());
        let mut s = Splits::default();
        for (count, cursor) in [
            (1, (100, 100)),
            (2, (1900, 100)),
            (3, (100, 1000)),
            (4, (1900, 1000)),
        ] {
            let old = s.tiles(area, count);
            let (slot, before) = s.insert_at_cursor(area, count, cursor.into()).unwrap();
            let new = s.tiles(area, count + 1);
            assert!(new[slot + usize::from(!before)].contains(cursor));
            assert_eq!(&new[..slot], &old[..slot]);
            assert_eq!(&new[slot + 2..], &old[slot + 1..]);
            assert_eq!(
                new.iter().map(|r| r.size.w * r.size.h).sum::<i32>(),
                1919 * 1079
            );
        }
    }
    #[test]
    fn exact_coverage() {
        let area = Rectangle::from_size((1919, 1079).into());
        let mut splits = Splits::default();
        assert_eq!(splits.tiles(area, 1), vec![area]);
        for n in 2..10 {
            let t = splits.tiles(area, n);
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
    pub members: Vec<(Window, Point<i32, Logical>)>,
    pub button: u32,
    pub client_drag: bool,
    pub resize: bool,
    pub start: Point<f64, Logical>,
    pub rect: Rectangle<i32, Logical>,
    pub moved: bool,
    pub workspace_transferred: bool,
    pub initial_splits: Splits,
}

impl crate::MyWm {
    // Apply layout changes bottom to top, keeping the initiating tab on top.
    pub fn group_members(&self, w: &Window) -> Vec<Window> {
        let mut members = self
            .groups
            .iter()
            .find(|g| g.contains(w))
            .cloned()
            .unwrap_or_default();
        members.retain(|v| v != w);
        members.push(w.clone());
        members
    }

    pub fn float_group(
        &mut self,
        w: &Window,
        size: Option<smithay::utils::Size<i32, Logical>>,
        resizing: bool,
    ) {
        let members = self.group_members(w);
        self.apply_float_members(members,size,resizing);
    }

    /// Only explicit resize requests consult committed min/max hints. A
    /// valid group receives one common size; incompatible member limits
    /// leave the group untouched rather than inventing mismatched sizes.
    pub(crate) fn constrained_group_size(&self,members:&[Window],requested:smithay::utils::Size<i32,Logical>)->Option<smithay::utils::Size<i32,Logical>>{
        use crate::resize_limits::SizeLimits;
        use smithay::wayland::{compositor::with_states,shell::xdg::SurfaceCachedState};
        let mut limits=SizeLimits::UNBOUNDED;
        let mut live=false;
        for member in members {
            let Some(t)=member.toplevel().filter(|t|t.alive()) else {continue;};
            let member_limits=with_states(t.wl_surface(),|states|{
                let mut guard=states.cached_state.get::<SurfaceCachedState>();
                let state=guard.current();
                SizeLimits::from_client([state.min_size.w,state.min_size.h],[state.max_size.w,state.max_size.h])
            })?;
            limits=limits.intersect(member_limits)?;
            live=true;
        }
        if !live{return None;}
        let [w,h]=limits.clamp([requested.w,requested.h]);
        Some((w,h).into())
    }
    pub(crate) fn resize_floating_group(&mut self,w:&Window,requested:smithay::utils::Size<i32,Logical>,resizing:bool)->Option<smithay::utils::Size<i32,Logical>>{
        let members=self.group_members(w);
        let size=self.constrained_group_size(&members,requested)?;
        self.apply_float_members(members,Some(size),resizing);
        Some(size)
    }
    fn apply_float_members(&mut self,members:Vec<Window>,size:Option<smithay::utils::Size<i32,Logical>>,resizing:bool){
        self.floating.retain(|v| !members.contains(v));
        for member in members {
            if let Some(t) = member.toplevel().filter(|t| t.alive()) {
                t.with_pending_state(|s| {
                    if size.is_some() {
                        s.size = size;
                    }
                    if resizing {
                        s.states.set(State::Resizing);
                    }
                    for flag in [
                        State::TiledLeft,
                        State::TiledRight,
                        State::TiledTop,
                        State::TiledBottom,
                    ] {
                        s.states.unset(flag);
                    }
                });
                t.send_pending_configure();
                self.floating.push(member);
            }
        }
    }

    pub fn toggle_group(&mut self, w: &Window) {
        if self.is_transient(w) {
            return;
        }
        if self.groups.iter().any(|g| g.contains(w)) {
            self.detach(w);
            self.retile();
        } else {
            self.groups.push(vec![w.clone()]);
        }
    }

    pub(crate) fn hovered_group(&self) -> Option<Window> {
        let pos = self.pointer_seat().get_pointer()?.current_location();
        let (window, _) = self.space.element_under(pos)?;
        self.groups
            .iter()
            .any(|g| g.contains(window))
            .then(|| window.clone())
    }

    pub(crate) fn spawn_in_group(&mut self, window: Window, target: &Window) -> bool {
        if self.is_transient(&window) || self.is_transient(target) {
            return false;
        }
        let Some(rect) = self.space.element_geometry(target) else {
            return false;
        };
        let Some(group) = self.groups.iter_mut().find(|g| g.contains(target)) else {
            return false;
        };
        group.push(window.clone());
        let index = self
            .window_order
            .iter()
            .position(|w| group.contains(w))
            .unwrap()
            + 1;
        self.window_order.insert(index, window.clone());
        if self.floating.contains(target) {
            self.floating.push(window.clone());
            window
                .toplevel()
                .unwrap()
                .with_pending_state(|s| s.size = Some(rect.size));
        }
        self.space.map_element(window, rect.loc, false);
        self.retile();
        true
    }

    pub fn detach(&mut self, w: &Window) {
        retain_group_members(&mut self.groups, |v| v != w);
    }
    pub fn join(&mut self, w: Window, target: Window) {
        if self.is_transient(&w) || self.is_transient(&target) {
            return;
        }
        let floating = self
            .floating
            .contains(&target)
            .then(|| self.space.element_geometry(&target))
            .flatten();
        let mut members = self.group_members(&target);
        if members.contains(&w) {
            return;
        }
        members.extend(self.group_members(&w));
        self.groups
            .retain(|g| !g.contains(&target) && !g.contains(&w));
        self.floating.retain(|v| !members.contains(v));
        self.groups.push(members);
        if let Some(rect) = floating {
            self.float_group(&w, Some(rect.size), false);
            for member in self.group_members(&w) {
                self.space.map_element(member, rect.loc, false);
            }
        }
        self.retile();
        self.space.raise_element(&w, true);
    }
    pub(crate) fn insert_tiled_window(&mut self, window: Window) {
        let slots = self.tiled_slots();
        let placement = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
            .zip(self.pointer_seat().get_pointer())
            .and_then(|(area, pointer)| {
                self.splits[self.active_workspace].insert_at_cursor(
                    area,
                    slots.len(),
                    pointer.current_location().to_i32_floor(),
                )
            });
        let index = placement
            .and_then(|(slot, before)| {
                self.window_order
                    .iter()
                    .position(|w| slots[slot].contains(w))
                    .map(|i| if before { i } else { i + 1 })
            })
            .unwrap_or(self.window_order.len());
        self.window_order.insert(index, window);
    }
    fn tiled_slots(&self) -> Vec<Vec<Window>> {
        let windows = self.window_order.iter().filter(|w| {
            w.toplevel().is_some_and(|t| t.alive())
                && !self.floating.contains(w)
                && self.space.element_location(w).is_some()
        }).cloned();
        group_slots(windows, &self.groups)
    }
    pub fn swap_slots(&mut self, current_group: &[Window], target: &Window) {
        if self.is_transient(target) || current_group.iter().any(|w| self.is_transient(w)) {
            return;
        }
        let other = self.group_members(target);
        let mut order = Vec::with_capacity(self.window_order.len());
        let (mut left, mut right) = (false, false);
        for w in &self.window_order {
            if current_group.contains(w) {
                if !left {
                    order.extend(other.iter().cloned());
                    left = true;
                }
            } else if other.contains(w) {
                if !right {
                    order.extend(current_group.iter().cloned());
                    right = true;
                }
            } else {
                order.push(w.clone());
            }
        }
        self.window_order = order;
        self.retile();
    }
    pub fn pop_tab(&mut self, w: &Window, key: u32, rect: Rectangle<i32, Logical>) {
        let before = matches!(key, 0xff51 | 0xff52);
        let vertical = matches!(key, 0xff52 | 0xff54);
        let slots = self.tiled_slots();
        let mut cut = Cut {
            count: slots.len() + 1,
            slot: 0,
            vertical,
            ratio: 0.5,
        };
        let group = self.group_members(w);
        if self.floating.contains(w) {
            self.detach(w);
            let halves = cut.halves(rect);
            for (member, r) in [
                (&group[0], halves[before as usize]),
                (w, halves[!before as usize]),
            ] {
                self.float_group(member, Some(r.size), false);
                for m in self.group_members(member) {
                    self.space.map_element(m, r.loc, false);
                }
            }
        } else {
            let Some(slot) = slots.iter().position(|s| s.contains(w)) else {
                return;
            };
            cut.slot = slot;
            self.splits[self.active_workspace].cuts.push(cut);
            self.detach(w);
            let index = self
                .window_order
                .iter()
                .position(|v| group.contains(v))
                .unwrap();
            self.window_order.retain(|v| !group.contains(v));
            let mut ordered = group;
            if before {
                ordered.rotate_right(1);
            }
            self.window_order.splice(index..index, ordered);
            self.retile();
        }
        self.space.raise_element(w, true);
    }
    pub fn drag_members(&self, window: &Window) -> Vec<(Window, Point<i32, Logical>)> {
        let group = self.groups.iter().find(|g| g.contains(window));
        self.space
            .elements()
            .filter(|w| *w != window && group.is_some_and(|g| g.contains(w)))
            .filter_map(|w| Some((w.clone(), self.space.element_location(w)?)))
            .collect()
    }
    /// A local move of an expanded window restores its existing normal
    /// size/placement only after an actual movement. A workspace shortcut
    /// before movement can instead carry the expanded mode intact.
    fn restore_expanded_move(&mut self, pos: Point<f64, Logical>) {
        let Some(d) = self.drag.as_ref().filter(|d| !d.client_drag && !d.resize
            && !d.moved && !d.workspace_transferred) else { return; };
        let delta = (pos - d.start).to_i32_round::<i32>();
        if delta.x.abs().max(delta.y.abs()) < 4 { return; }
        let (window, old, start) = (d.window.clone(), d.rect, d.start);
        let Some(top) = window.toplevel().cloned() else { return; };
        let (fullscreen, maximized) = top.with_pending_state(|s| (
            s.states.contains(State::Fullscreen), s.states.contains(State::Maximized)));
        if !fullscreen && !maximized { return; }
        if fullscreen { self.set_window_mode(&top, State::Fullscreen, false); }
        if maximized { self.set_window_mode(&top, State::Maximized, false); }
        let Some(restored_location) = self.space.element_location(&window) else { return; };
        let size = top.with_pending_state(|s| s.size).unwrap_or_else(||window.geometry().size);
        if old.size.w <= 0 || old.size.h <= 0 || size.w <= 0 || size.h <= 0 { return; }
        // Keep the original fractional point under the held cursor. The
        // client's smaller configure may not have committed yet, so use
        // the established restored pending size rather than its old buffer.
        let rx = ((start.x - old.loc.x as f64) / old.size.w as f64).clamp(0.0, 1.0);
        let ry = ((start.y - old.loc.y as f64) / old.size.h as f64).clamp(0.0, 1.0);
        let origin = Point::<f64, Logical>::from((start.x - rx * size.w as f64,
            start.y - ry * size.h as f64)).to_i32_round::<i32>();
        let shift = origin - restored_location;
        let members = self.drag_members(&window).into_iter().map(|(w, p)| (w, p + shift)).collect();
        if let Some(d) = self.drag.as_mut() {
            d.rect = Rectangle::new(origin, size);
            d.members = members;
        }
    }

    pub fn move_drag(&mut self, pos: Point<f64, Logical>) {
        self.restore_expanded_move(pos);
        let Some(d) = &mut self.drag else { return };
        let delta = (pos - d.start).to_i32_round::<i32>();
        if !d.moved && delta.x.abs().max(delta.y.abs()) < 4 {
            return;
        }
        d.moved = true;
        let w = d.window.clone();
        let Some(_) = w.toplevel().filter(|t| t.alive()) else {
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
            if first {
                let area = self
                    .space
                    .outputs()
                    .next()
                    .and_then(|o| self.space.output_geometry(o));
                if let Some(area) = area {
                    if (size.w < area.size.w || size.h < area.size.h)
                        && self.space.elements().any(|v| {
                            v != &w
                                && !self.floating.contains(v)
                                && self.space.element_location(v) != Some(d.rect.loc)
                        })
                    {
                        let split = &mut self.splits[self.active_workspace];
                        split.clone_from(&d.initial_splits);
                        split.adjust(area, d.rect, d.start, delta);
                        for member in self.group_members(&w) {
                            if let Some(t) = member.toplevel() {
                                t.with_pending_state(|s| {
                                    s.states.set(State::Resizing);
                                });
                            }
                        }
                        self.retile();
                        return;
                    }
                }
            }
            let size = (size.w.saturating_add(delta.x).max(96), size.h.saturating_add(delta.y).max(64)).into();
            if self.resize_floating_group(&w,size,true).is_some() && first {
                self.retile();
            }
        } else {
            for (member, origin) in &d.members {
                if self.space.element_location(member).is_some() {
                    self.space
                        .map_element(member.clone(), *origin + delta, true);
                }
            }
            self.space.map_element(w, d.rect.loc + delta, true);
        }
    }
    pub fn finish_drag(&mut self, pos: Point<f64, Logical>) {
        let Some(d) = self.drag.take() else { return };
        if d.resize && d.moved {
            let members=self.group_members(&d.window);
            // A rejected (incompatible) group resize never set Resizing.
            // Do not fabricate a final geometry hint for that gesture.
            if !members.iter().filter_map(Window::toplevel).any(|t|t.alive()&&t.with_pending_state(|s|s.states.contains(State::Resizing))){
                return;
            }
            // The client's committed hints may have changed while an
            // explicit floating resize was in flight. Ordinary tiled split
            // drags still finish without applying floating constraints.
            let final_size=self.floating.contains(&d.window).then(||{
                let requested=d.window.toplevel().and_then(|t|t.with_pending_state(|s|s.size)).unwrap_or(d.window.geometry().size);
                self.constrained_group_size(&members,requested)
            });
            for member in members {
                if let Some(t) = member.toplevel().filter(|t| t.alive()) {
                    t.with_pending_state(|s| {
                        s.states.unset(State::Resizing);
                        if let Some(size)=final_size {s.size=size;}
                    });
                    t.send_pending_configure();
                }
            }
            return;
        }
        if !d.moved || self.space.element_location(&d.window).is_none() {
            return;
        }
        // A workspace shortcut already transferred placement. Do not join
        // or swap unrelated tiles just because the destination maps there.
        if d.workspace_transferred {
            self.retile_with_hover_focus(false);
            self.space.raise_element(&d.window, true);
            self.raise_transient_family(&d.window);
            self.refresh_hover_focus();
            return;
        }
        // A floating Super-drag is a MOVE, never an implicit mode or group
        // operation. This includes floating windows that are not dialogs.
        if self.floating.contains(&d.window)
            || self.is_transient(&d.window)
            || d.members
                .iter()
                .any(|(w, _)| self.floating.contains(w) || self.is_transient(w))
        {
            self.space.raise_element(&d.window, true);
            self.raise_transient_family(&d.window);
            self.refresh_hover_focus();
            return;
        }
        let mut members: Vec<_> = d
            .members
            .into_iter()
            .map(|(w, _)| w)
            .filter(|w| self.space.element_location(w).is_some())
            .collect();
        members.push(d.window.clone());
        let p = pos.to_i32_floor();
        let target = self
            .space
            .elements()
            .rev()
            .find(|w| {
                !members.contains(w)
                    && self
                        .space
                        .element_geometry(w)
                        .is_some_and(|r| r.contains(p))
            })
            .cloned();
        if let Some(target) = target {
            if self.is_transient(&target) {
                self.retile();
                return;
            }
            if self.floating.contains(&target) || self.groups.iter().any(|g| g.contains(&target)) {
                self.join(d.window, target);
                return;
            }
            if !d.client_drag && !self.floating.contains(&d.window) {
                self.swap_slots(&members, &target);
                self.space.raise_element(&d.window, true);
                return;
            }
            let rect = self.space.element_geometry(&target).unwrap();
            let offset = p - rect.loc;
            let edge = (rect.size.w.min(rect.size.h) / 6).clamp(8, 80);
            let before = offset.x < edge || offset.y < edge;
            let after = offset.x >= rect.size.w - edge || offset.y >= rect.size.h - edge;
            if before || after {
                self.floating.retain(|v| !members.contains(v));
                self.window_order.retain(|v| !members.contains(v));
                let index = self
                    .window_order
                    .iter()
                    .position(|v| v == &target)
                    .map(|i| i + usize::from(!before))
                    .unwrap_or(self.window_order.len());
                self.window_order.splice(index..index, members);
                self.retile();
                self.space.raise_element(&d.window, true);
            } else {
                self.join(d.window, target);
            }
        } else {
            self.retile();
        }
    }
}
