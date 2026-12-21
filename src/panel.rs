pub fn battery() -> String {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return "Battery unavailable".into();
    };
    for e in entries.flatten() {
        let p = e.path();
        if std::fs::read_to_string(p.join("type"))
            .unwrap_or_default()
            .trim()
            == "Battery"
        {
            if let Ok(n) = std::fs::read_to_string(p.join("capacity")) {
                let status = std::fs::read_to_string(p.join("status")).unwrap_or_default();
                return format!("Battery {}% · {}", n.trim(), status.trim());
            }
        }
    }
    "No battery".into()
}
pub const ROWS: [&str; 12] = [
    "Brightness",
    "Contrast",
    "Volume",
    "Wi-Fi",
    "Bluetooth",
    "Settings",
    "Clipboard history",
    "Notification history",
    "Clock & timers",
    "Lock session",
    "Log off",
    "Media playback",
];
pub fn hit(x: f64, y: f64) -> Option<(usize, i8)> {
    if !(12.0..388.0).contains(&x) || !(44.0..401.0).contains(&y) {
        return None;
    }
    if (158.0..374.).contains(&y) {
        for i in 3..11 {
            let dx = x - my_wm::ui::tile_x(i) as f64;
            let dy = y - my_wm::ui::control_row(i) as f64;
            if (0.0..185.).contains(&dx) && (0.0..45.).contains(&dy) {
                return Some((i, 0));
            }
        }
        return None;
    }
    if y >= 374. {
        return Some((
            11,
            if x >= 362. {
                2
            } else if x >= 296. && x < 334. {
                -1
            } else {
                0
            },
        ));
    }
    Some((
        (0..3)
            .rev()
            .find(|&i| y >= my_wm::ui::control_row(i) as f64)?,
        if x >= 344. {
            1
        } else if x >= 296. {
            -1
        } else {
            0
        },
    ))
}
#[test]
fn hit_bounds() {
    assert_eq!(hit(350., 80.), Some((0, 1)));
    assert_eq!(hit(20., 270.), Some((7, 0)));
    assert_eq!(hit(20., 380.), Some((11, 0)));
    assert_eq!(hit(20., 401.), None);
}

pub fn clock() -> String {
    let now = unsafe { libc_time(c"%a %d %b  %H:%M") };
    now
}
unsafe fn libc_time(fmt: &std::ffi::CStr) -> String {
    use std::ffi::{c_char, c_long, c_void};
    extern "C" {
        fn time(t: *mut c_long) -> c_long;
        fn localtime_r(t: *const c_long, out: *mut c_void) -> *mut c_void;
        fn strftime(s: *mut c_char, n: usize, fmt: *const c_char, t: *const c_void) -> usize;
    }
    let t = time(std::ptr::null_mut());
    let mut tm = [0u64; 16];
    let mut out = [0u8; 80];
    if localtime_r(&t, tm.as_mut_ptr().cast()).is_null() {
        return String::new();
    }
    let n = strftime(
        out.as_mut_ptr().cast(),
        out.len(),
        fmt.as_ptr(),
        tm.as_ptr().cast(),
    );
    String::from_utf8_lossy(&out[..n]).into_owned()
}
pub fn parse_timer(s: &str) -> Option<std::time::Duration> {
    let seconds = if let Some((m, s)) = s.split_once(':') {
        let m = m.parse::<u64>().ok()?;
        let s = s.parse::<u64>().ok()?;
        if s >= 60 {
            return None;
        }
        m.checked_mul(60)?.checked_add(s)?
    } else {
        s.parse::<u64>().ok()?.checked_mul(60)?
    };
    if !(1..=86400).contains(&seconds) {
        return None;
    }
    Some(std::time::Duration::from_secs(seconds))
}
#[test]
fn timer_parse() {
    assert_eq!(parse_timer("1:30").unwrap().as_secs(), 90);
    assert_eq!(parse_timer("5").unwrap().as_secs(), 300);
    assert!(parse_timer("1:60").is_none());
    assert!(parse_timer("0").is_none());
}

pub fn alarm_delay(
    input: &str,
    hour: u64,
    minute: u64,
    second: u64,
) -> Option<std::time::Duration> {
    let (h, m) = input.strip_prefix('@')?.split_once(':')?;
    let h = h.parse::<u64>().ok()?;
    let m = m.parse::<u64>().ok()?;
    if h >= 24 || m >= 60 {
        return None;
    }
    let target = h * 3600 + m * 60;
    let now = hour * 3600 + minute * 60 + second;
    let delay = (target + 86400 - now) % 86400;
    Some(std::time::Duration::from_secs(if delay == 0 {
        86400
    } else {
        delay
    }))
}
pub fn schedule(input: &str) -> Option<std::time::Duration> {
    if !input.starts_with('@') {
        return parse_timer(input);
    }
    let s = unsafe { libc_time(c"%H:%M:%S") };
    let mut parts = s.trim().split(':').map(str::parse::<u64>);
    alarm_delay(
        input,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    )
}
#[test]
fn alarm_rollover() {
    assert_eq!(alarm_delay("@00:01", 23, 59, 30).unwrap().as_secs(), 90);
    assert_eq!(alarm_delay("@12:00", 11, 59, 0).unwrap().as_secs(), 60);
    assert!(alarm_delay("@24:00", 0, 0, 0).is_none());
}

pub fn epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn load_timers() -> Vec<u64> {
    let mut timers: Vec<u64> = my_wm::storage::state_path("timers.json")
        .ok()
        .and_then(|p| my_wm::storage::load(&p).ok())
        .unwrap_or_default();
    timers.sort_unstable();
    timers.truncate(100);
    timers
}
pub fn save_timers(t: &Vec<u64>) -> std::io::Result<()> {
    my_wm::storage::save(&my_wm::storage::state_path("timers.json")?, t)
}

pub fn due_timers(timers: &[u64], now: u64) -> (usize, Vec<u64>) {
    let remaining: Vec<_> = timers.iter().copied().filter(|t| *t > now).collect();
    (timers.len() - remaining.len(), remaining)
}
#[test]
fn timer_restart_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("timers.json");
    my_wm::storage::save(&path, &vec![100u64, 101, 200]).unwrap();
    let restored: Vec<u64> = my_wm::storage::load(&path).unwrap();
    let (due, remaining) = due_timers(&restored, 101);
    assert_eq!(due, 2);
    assert_eq!(remaining, vec![200]);
    my_wm::storage::save(&path, &remaining).unwrap();
    let restored: Vec<u64> = my_wm::storage::load(&path).unwrap();
    assert_eq!(due_timers(&restored, 101), (0, vec![200]));
    my_wm::storage::save(&path, &Vec::<u64>::new()).unwrap();
    assert!(my_wm::storage::load::<Vec<u64>>(&path).unwrap().is_empty());
}

#[derive(Clone, Copy, PartialEq)]
pub struct Drawer {
    pub bottom: f64,
    pub history_height: u32,
    pub settings_fit: f64,
    pub settings_x: f64,
    pub settings_y: f64,
    pub top: f64,
    pub right: f64,
    pub fit: f64,
    pub cols: usize,
    pub rows: usize,
    pub pitch: f64,
}
impl Drawer {
    pub fn new(w: i32, h: i32) -> Self {
        let fit = ((w as f64 / 1090.).min(h as f64 / 790.)).min(1.);
        let right = w as f64 - 400. * fit;
        let width = (right - 24.) / fit;
        let cols = ((width / 138.) as usize).max(1);
        let rows = (((h as f64 / fit - 166.) / 110.) as usize).max(1);
        let settings_fit = ((right - 24.) / 960.)
            .min((h as f64 - 32.) / 620.)
            .min(1.35);
        Self {
            bottom: h as f64 - 76. * fit,
            history_height: ((h as f64 / fit).ceil() as u32 - 456).min(1400),
            settings_fit,
            settings_x: (right - 960. * settings_fit) / 2.,
            settings_y: (h as f64 - 620. * settings_fit) / 2.,
            top: 0.,
            right,
            fit,
            cols,
            rows,
            pitch: width / cols as f64,
        }
    }
    pub fn offset(self, selected: usize) -> usize {
        selected / (self.cols * self.rows) * (self.cols * self.rows)
    }
    pub fn cell(self, i: usize) -> (f64, f64) {
        (
            12. + ((i % self.cols) as f64 * self.pitch + (self.pitch - 136.) / 2.) * self.fit,
            self.top + (76. + (i / self.cols) as f64 * 110.) * self.fit,
        )
    }
    pub fn app_hit(self, x: f64, y: f64) -> Option<usize> {
        let col = ((x - 12.) / (self.fit * self.pitch)) as usize;
        let row = ((y - self.top - 76. * self.fit) / (110. * self.fit)) as usize;
        if col >= self.cols || row >= self.rows {
            return None;
        }
        let i = row * self.cols + col;
        let (a, b) = self.cell(i);
        ((a..a + 136. * self.fit).contains(&x) && (b..b + 110. * self.fit).contains(&y))
            .then_some(i)
    }
}
#[test]
fn grid_clicks() {
    for (w, h) in [(800, 600), (1366, 768), (1920, 1080), (3840, 2160)] {
        let d = Drawer::new(w, h);
        let n = d.cols * d.rows;
        assert_eq!(d.offset(n - 1), 0);
        assert_eq!(d.offset(n), n);
        for i in 0..n {
            let (x, y) = d.cell(i);
            assert_eq!(d.app_hit(x + 8., y + 10.), Some(i));
            assert!(x + 136. * d.fit < d.right && y + 110. * d.fit <= h as f64);
        }
        assert_eq!(d.app_hit(d.right + 50., 100.), None);
    }
}
#[test]
fn drawer_geometry() {
    for (w, h) in [(800, 600), (1920, 1080), (3840, 2160)] {
        let d = Drawer::new(w, h);
        assert!(d.settings_x >= 11. && d.right + 400. * d.fit <= w as f64 + 0.1);
        for i in 0..12 {
            assert_eq!(
                hit(
                    if (3..11).contains(&i) {
                        my_wm::ui::tile_x(i) as f64 + 15.
                    } else {
                        25.
                    },
                    my_wm::ui::control_row(i) as f64 + 10.
                )
                .unwrap()
                .0,
                i
            );
        }
    }
}

#[test]
fn settings_page_fits() {
    for (w, h) in [(800, 600), (1366, 768), (1920, 1080), (3840, 2160)] {
        let d = Drawer::new(w, h);
        assert!(d.settings_y + 620. * d.settings_fit <= h as f64 - 11.);
        assert!(d.settings_x + 960. * d.settings_fit <= d.right);
    }
}
pub fn slider_target(i: usize, x: f64) -> u8 {
    (((x - 52.) / 174.).clamp(0., 1.) * if i == 2 { 200. } else { 100. }).round() as u8
}
#[test]
fn continuous_slider_range() {
    for i in 0..3 {
        let limit = if i == 2 { 200 } else { 100 };
        for n in 0..=limit {
            assert_eq!(slider_target(i, 52. + 174. * n as f64 / limit as f64), n);
        }
        assert_eq!(slider_target(i, -100.), 0);
        assert_eq!(slider_target(i, 800.), limit);
    }
}

pub fn submenu_geometry(w: i32, h: i32) -> (f64, f64, f64) {
    let d = Drawer::new(w, h);
    (
        (d.right - 640. * d.fit) / 2.,
        (h as f64 - 456. * d.fit) / 2.,
        d.fit,
    )
}
