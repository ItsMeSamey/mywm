//! One shared timeline contract for untrusted MPRIS microsecond metadata,
//! drawer rendering and hit-testing. Unknown/live durations never seek.
const SECOND: i64 = 1_000_000;
const DAY: i64 = 86_400 * SECOND;
// A media track longer than a leap year is not a meaningful finite timeline
// for this drawer (some browsers publish i64::MAX for live streams).
const MAX_DURATION: i64 = 366 * DAY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeline {
    pub position: i64,
    pub duration: Option<i64>,
}

impl Timeline {
    pub fn new(position: i64, duration: i64) -> Self {
        let duration = (1..=MAX_DURATION).contains(&duration).then_some(duration);
        let position = match duration {
            Some(end) => position.clamp(0, end),
            None if (0..=MAX_DURATION).contains(&position) => position,
            None => 0,
        };
        Self { position, duration }
    }

    pub fn progress(self) -> Option<f32> {
        self.duration.map(|end| (self.position as f64 / end as f64) as f32)
    }

    /// Reserve more label space only when longer time formats require it.
    /// Values are in the same 400px logical drawer coordinate system as input.
    pub fn track(self) -> (f64, f64) {
        match self.duration {
            Some(end) if end >= DAY => (112., 288.),
            Some(end) if end >= 3_600 * SECOND => (96., 304.),
            _ => (76., 324.),
        }
    }

    pub fn position_at(self, x: f64) -> Option<i64> {
        let end = self.duration?;
        let (left, right) = self.track();
        if !(left..=right).contains(&x) { return None; }
        let target = ((x-left)/(right-left)*end as f64).round() as i64;
        Some(target.clamp(0, end))
    }

    pub fn seek_by(self, delta: i64) -> Option<i64> {
        let end = self.duration?;
        Some(self.position.saturating_add(delta).clamp(0, end)-self.position)
    }
}

pub fn label(value: i64) -> String {
    let seconds = value.clamp(0, MAX_DURATION) / SECOND;
    let (hours, minutes, remainder) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours >= 24 {
        format!("{}d {:02}:{:02}", hours / 24, hours % 24, minutes)
    } else if hours > 0 {
        format!("{hours}:{minutes:02}:{remainder:02}")
    } else {
        format!("{minutes}:{remainder:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duration_and_position_bounds() {
        for invalid in [i64::MIN, -1, 0, MAX_DURATION+1, i64::MAX] {
            let live = Timeline::new(i64::MAX, invalid);
            assert_eq!(live, Timeline {position:0,duration:None});
            assert_eq!(live.progress(), None);
            assert_eq!(live.position_at(200.), None);
            assert_eq!(live.seek_by(SECOND), None);
        }
        assert_eq!(Timeline::new(-1,SECOND).position,0);
        assert_eq!(Timeline::new(i64::MAX,SECOND).position,SECOND);
        assert_eq!(Timeline::new(5*SECOND,0).position,5*SECOND);
        assert_eq!(Timeline::new(10*SECOND,20*SECOND).progress(),Some(0.5));
        assert_eq!(label(61*SECOND),"1:01");
        assert_eq!(label(3601*SECOND),"1:00:01");
        assert_eq!(label(2*DAY+60*SECOND),"2d 00:01");
        assert_eq!(label(MAX_DURATION),"366d 00:00");
    }
    #[test]
    fn seek_hit_matches_length_dependent_track_bounds() {
        for end in [60*SECOND,4_000*SECOND,DAY,MAX_DURATION] {
            let t=Timeline::new(end/2,end);
            let (l,r)=t.track();
            assert_eq!(t.position_at(l),Some(0));
            assert_eq!(t.position_at(r),Some(end));
            assert_eq!(t.position_at((l+r)/2.),Some(end/2));
            assert_eq!(Timeline::new(end/9,end).position_at((l+r)/2.),Some(end/2));
            assert_eq!(t.position_at(l-0.01),None);
            assert_eq!(t.position_at(f64::NAN),None);
            assert_eq!(t.seek_by(i64::MAX),Some(end-end/2));
            assert_eq!(t.seek_by(i64::MIN),Some(-end/2));
        }
    }
}
