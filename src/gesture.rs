#[derive(Default)]
pub struct Swipe {
    pub fingers: u32,
    x: f64,
    y: f64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Workspace(i32),
    Move(i32),
    Resize(i32),
    Fullscreen,
    Float,
}
impl Swipe {
    pub(crate) fn reserved_fingers(fingers:u32)->bool {matches!(fingers,3|4)}
    pub fn begin(fingers: u32) -> Self {
        Self {
            fingers,
            ..Self::default()
        }
    }
    pub fn update(&mut self, x: f64, y: f64) {
        self.x += x;
        self.y += y;
    }
    pub fn finish(self, cancelled: bool, threshold: f64) -> Option<Action> {
        if cancelled || self.x.abs().max(self.y.abs()) < threshold {
            return None;
        }
        let horizontal = self.x.abs() > self.y.abs();
        let step = if self.x < 0. { 1 } else { -1 };
        match (self.fingers, horizontal) {
            (3, true) => Some(Action::Workspace(step)),
            (3, false) => Some(Action::Resize(self.y.round() as i32)),
            (4, true) => Some(Action::Move(step)),
            (4, false) if self.y < 0. => Some(Action::Fullscreen),
            (4, false) => Some(Action::Float),
            _ => None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_three_and_four_finger_swipes_are_reserved() {
        for n in 0..=10 { assert_eq!(Swipe::reserved_fingers(n),n==3||n==4); }
    }
    #[test]
    fn swipes() {
        for (f, x, y, a) in [
            (3, 0., 95., Some(Action::Resize(95))),
            (3, -80., 0., Some(Action::Workspace(1))),
            (4, 80., 0., Some(Action::Move(-1))),
            (4, 0., -80., Some(Action::Fullscreen)),
            (4, 0., 80., Some(Action::Float)),
            (3, 20., 0., None),
        ] {
            let mut s = Swipe::begin(f);
            s.update(x, y);
            assert_eq!(s.finish(false, 60.), a);
        }
        let mut s = Swipe::begin(3);
        s.update(100., 0.);
        assert_eq!(s.finish(true, 60.), None);
    }
}
