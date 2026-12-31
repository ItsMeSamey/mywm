fn battery_mode(status: &str, online: bool) -> &'static str {
    match status {
        "Charging" => "Charging",
        "Discharging" => "Discharging",
        _ if online => "Plugged",
        _ => "Discharging",
    }
}
#[test]
fn battery_needs_external_power_for_plug() {
    assert_eq!(battery_mode("Not charging", false), "Discharging");
    assert_eq!(battery_mode("Not charging", true), "Plugged");
    assert_eq!(battery_mode("Full", true), "Plugged");
    assert_eq!(battery_mode("Charging", true), "Charging");
    assert_eq!(battery_mode("Discharging", true), "Discharging");
}
pub fn battery() -> String {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return "Battery unavailable".into();
    };
    let entries: Vec<_> = entries.flatten().collect();
    let online = entries
        .iter()
        .any(|e| std::fs::read_to_string(e.path().join("online")).is_ok_and(|v| v.trim() == "1"));
    for e in entries {
        let p = e.path();
        if std::fs::read_to_string(p.join("type"))
            .unwrap_or_default()
            .trim()
            == "Battery"
        {
            if let Ok(n) = std::fs::read_to_string(p.join("capacity")) {
                let status = std::fs::read_to_string(p.join("status")).unwrap_or_default();
                let mode = battery_mode(status.trim(), online);
                return format!("{}% {mode}", n.trim());
            }
        }
    }
    "No battery".into()
}

#[test]
fn display_rows_follow_input_settings() {
    use mywm::ui::DISPLAY_MODE_ROW;
    assert_eq!(crate::config::InputConfig::default().rows().len(), DISPLAY_MODE_ROW);
    let top = 122. + 54. * (DISPLAY_MODE_ROW - mywm::ui::SETTINGS_PAGES[2]) as f64;
    assert_eq!(mywm::ui::settings_hit(845., top + 25., 15).map(|hit| hit.0), Some(DISPLAY_MODE_ROW));
    for (x, direction) in [(825., -1), (873., 1)] {
        assert_eq!(mywm::ui::settings_hit(x, top + 133., 20), Some((21, direction)));
    }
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
pub fn hit(x: f64, y: f64, sharing: bool) -> Option<(usize, i8)> {
    if (5.0..40.).contains(&y) {
        return match x {
            160.0..196.0 => Some((15, 0)),
            196.0..232.0 => Some((12, 0)),
            232.0..268.0 => Some((14, 0)),
            268.0..304.0 => Some((13, 0)),
            304.0..348.0 => Some((9, 0)),
            348.0..392.0 => Some((10, 0)),
            _ => None,
        };
    }
    if !(12.0..388.0).contains(&x) || !(44.0..354.0).contains(&y) {
        return None;
    }
    if (158.0..272.).contains(&y) {
        for i in 3..6 {
            if mywm::ui::quick_tile_hit(i, x, y, sharing) {
                return Some((i, 0));
            }
        }
        return None;
    }
    if y >= 272. {
        return Some((
            11,
            if x >= 344. {
                2
            } else if (250.0..298.).contains(&x) {
                -1
            } else {
                0
            },
        ));
    }
    Some((
        (0..3)
            .rev()
            .find(|&i| y >= mywm::ui::control_row(i) as f64)?,
        if x >= 344. {
            1
        } else if x >= 296. {
            -1
        } else {
            0
        },
    ))
}
#[cfg(feature = "qt-menu")]
#[test]
fn shared_tile_seams() {
    assert_eq!(hit(199., 213., false), Some((3, 0)));
    assert_eq!(hit(200., 213., false), Some((4, 0)));
    assert_eq!(hit(199., 214., false), Some((5, 0)));
    assert_eq!(hit(200., 214., false), Some((5, 0)));
    assert_eq!(hit(200., 214., true), None);
    assert!(mywm::ui::quick_tile_hit(6, 200., 214., true));
}
#[test]
fn hit_bounds() {
    assert_eq!(hit(350., 80., false), Some((0, 1)));
    assert_eq!(hit(20., 270., false), None);
    assert_eq!(hit(326., 23., false), Some((9, 0)));
    assert_eq!(hit(370., 23., false), Some((10, 0)));
    assert_eq!(hit(20., 278., false), Some((11, 0)));
    assert_eq!(hit(20., 354., false), None);
    assert_eq!(hit(250., 320., false), Some((11, -1)));
    assert_eq!(hit(298., 320., false), Some((11, 0)));
    assert_eq!(hit(344., 320., false), Some((11, 2)));
}

#[derive(Clone,Copy,PartialEq,Eq)]
pub(crate) struct TimeText { bytes:[u8;80], len:usize }
impl TimeText {pub(crate) fn display(&self)->std::borrow::Cow<'_,str>{String::from_utf8_lossy(&self.bytes[..self.len])}}
pub(crate) fn clock_text()->TimeText{format_time_text(epoch(),c"%a %d %b  %H:%M")}
pub fn clock() -> String { clock_text().display().into_owned() }
pub fn format_time(when:u64,fmt:&std::ffi::CStr)->String{format_time_text(when,fmt).display().into_owned()}
fn format_time_text(when: u64, fmt: &std::ffi::CStr) -> TimeText {
    use std::ffi::{c_char, c_long, c_void};
    extern "C" {

        fn localtime_r(t: *const c_long, out: *mut c_void) -> *mut c_void;
        fn strftime(s: *mut c_char, n: usize, fmt: *const c_char, t: *const c_void) -> usize;
    }
    let t = when as c_long;
    unsafe {
        let mut tm = [0u64; 16];
        let mut out = [0u8; 80];
        if localtime_r(&t, tm.as_mut_ptr().cast()).is_null() {
            return TimeText{bytes:out,len:0};
        }
        let n = strftime(
            out.as_mut_ptr().cast(),
            out.len(),
            fmt.as_ptr(),
            tm.as_ptr().cast(),
        );
        TimeText{bytes:out,len:n}
    }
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
    let s = format_time(epoch(), c"%H:%M:%S");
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
    let mut timers: Vec<u64> = mywm::storage::state_path("timers.json")
        .ok()
        .and_then(|p| mywm::storage::load(&p).ok())
        .unwrap_or_default();
    timers.sort_unstable();
    timers.truncate(100);
    timers
}
pub fn save_timers(t: &[u64]) -> std::io::Result<()> {
    mywm::storage::save(&mywm::storage::state_path("timers.json")?, t)
}

// Timers are sorted by load, insertion and deletion. Borrow the
// remaining suffix instead of cloning every scheduled timer on every frame.
pub fn due_timers(timers: &[u64], now: u64) -> (usize, &[u64]) {
    let due = timers.partition_point(|t| *t <= now);
    (due, &timers[due..])
}
#[test]
fn timer_restart_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("timers.json");
    mywm::storage::save(&path, &vec![100u64, 101, 200]).unwrap();
    let restored: Vec<u64> = mywm::storage::load(&path).unwrap();
    let (due, remaining) = due_timers(&restored, 101);
    assert_eq!(due, 2);
    assert_eq!(remaining, &[200]);
    mywm::storage::save(&path, remaining).unwrap();
    let restored: Vec<u64> = mywm::storage::load(&path).unwrap();
    assert_eq!(due_timers(&restored, 101), (0, &[200][..]));
    mywm::storage::save(&path, &Vec::<u64>::new()).unwrap();
    assert!(mywm::storage::load::<Vec<u64>>(&path).unwrap().is_empty());
}

#[test]
fn timer_poll_borrows_sorted_suffix_and_preserves_duplicate_deadlines() {
    let timers = [100,100,101,200];
    assert_eq!(due_timers(&timers,99),(0,&timers[..]));
    let (due,rest)=due_timers(&timers,100);
    assert_eq!(due,2);
    assert_eq!(rest.as_ptr(),timers[2..].as_ptr());
    assert_eq!(due_timers(&timers,200),(4,&timers[4..]));
    assert_eq!(due_timers(&[],0),(0,&[][..]));
    let budget=crate::render::cache_tests::count_allocations(|| {
        for _ in 0..1000 {
            std::hint::black_box(due_timers(std::hint::black_box(&timers),99));
        }
    });
    assert_eq!(budget,[0,0,0]);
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
        let (w,h)=(w.max(1),h.max(1));
        let fit = ((w as f64 / 1090.).min(h as f64 / 790.)).min(1.);
        let right = w as f64 - 400. * fit;
        let margin=24f64.min(right*0.5);
        let width = (right - margin) / fit;
        let cols = ((width / 138.) as usize).max(1);
        let rows = (((h as f64 / fit - 166.) / 110.) as usize).max(1);
        let settings_fit = ((right - margin) / 960.).min((h as f64 - 32f64.min(h as f64*0.5)) / 620.).min(1.);
        Self {
            bottom: h as f64 - 76. * fit,
            history_height: ((h as f64 / fit).ceil() as u32).saturating_sub(mywm::ui::PANEL_HEIGHT),
            settings_fit,
            settings_x: (right - 960. * settings_fit) / 2.,
            settings_y: 0.,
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
        for i in (0..6).chain([11]) {
            assert_eq!(
                hit(
                    if (3..11).contains(&i) {
                        mywm::ui::tile_x(i) as f64 + 15.
                    } else {
                        25.
                    },
                    mywm::ui::control_row(i) as f64 + 10., false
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
pub fn audio_mute_hit(x:f64,y:f64)->Option<mywm::ui::Control>{
    use mywm::ui::{Control,audio_button_contains};
    [(false,Control::Volume),(true,Control::Microphone)].into_iter()
        .find_map(|(mic,kind)|audio_button_contains(mic,x,y).then_some(kind))
}
pub fn slider_hit(i:usize,x:f64)->bool{mywm::ui::quick_slider_hit(i,x)}
pub fn slider_target(i: usize, x: f64) -> u8 {
    let [start,width]=mywm::ui::quick_slider_geometry(i);
    (((x - start as f64) / width as f64).clamp(0., 1.) * if i == 2 { 200. } else { 100. }).round() as u8
}
#[test]
fn independent_audio_mute_buttons_do_not_overlap_slider(){
    use mywm::ui::Control;
    let y=mywm::ui::control_row(2) as f64+19.;
    assert_eq!(audio_mute_hit(29.,y),Some(Control::Volume));
    assert_eq!(audio_mute_hit(65.,y),Some(Control::Microphone));
    assert_eq!(audio_mute_hit(90.,y),None);
    assert_eq!(audio_mute_hit(65.,y-40.),None);
    assert!(!slider_hit(2,65.));assert!(slider_hit(2,90.));assert!(slider_hit(1,65.));
}
#[test]
fn shared_quick_panel_raster_and_hits_match(){
    use mywm::ui::{Control,audio_button_rect,quick_panel,quick_slider_geometry,quick_slider_y};
    let font=mywm::ui::font().expect("installed fixture font");
    let radios=[(false,String::new()),(false,String::new())];
    // The real production raster is drawn directly, with no alternate painter.
    // Its opaque button centers and transparent spacing must match production hits.
    for scale in [1,2,3] {
        let pix=quick_panel(&ROWS,"No battery",&radios,false,(0,0),[Some(10),Some(20),Some(50)],
            Some(false),Some(false),None,0,&font,scale,None);
        assert_eq!((pix.width(),pix.height()),(400*scale,mywm::ui::PANEL_HEIGHT*scale));
        let alpha=|x:f32,y:f32|pix.data()[(((y as u32*scale)*pix.width()+x as u32*scale)*4+3) as usize];
        for (mic,kind) in [(false,Control::Volume),(true,Control::Microphone)]{
            let [x,y,w,h]=audio_button_rect(mic);let center=(x+w/2.,y+h/2.);
            assert_eq!(audio_mute_hit(center.0 as f64,center.1 as f64),Some(kind));
            assert_eq!(audio_mute_hit(x as f64,center.1 as f64),Some(kind));
            assert_ne!(audio_mute_hit((x+w) as f64,center.1 as f64),Some(kind));
            assert!(alpha(center.0,center.1)>alpha(x+w+1.,center.1));
            assert_ne!(audio_mute_hit(center.0 as f64,(y+h) as f64),Some(kind));
        }
        let [x,w]=quick_slider_geometry(2);let y=quick_slider_y(2);
        assert_eq!(audio_mute_hit(x as f64,y as f64),None);
        assert!(slider_hit(2,x as f64)&&slider_hit(2,(x+w) as f64));
        assert_eq!(slider_target(2,x as f64),0);
        assert_eq!(slider_target(2,(x+w) as f64),200);
    }
}
#[test]
fn continuous_slider_range() {
    for i in 0..3 {
        let limit = if i == 2 { 200 } else { 100 };
        for n in 0..=limit {
            let [start,width]=mywm::ui::quick_slider_geometry(i);
            assert_eq!(slider_target(i, start as f64 + width as f64 * n as f64 / limit as f64), n);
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

/// Only the active clipboard submenu retains a filtered index. Empty queries
/// are identity ranges, so opening history never allocates an all-index vector.
#[derive(Default)]
pub(crate) struct ClipboardMenuCache {
    key: Option<(u64, usize, String)>,
    indices: Option<Vec<usize>>,
    revision: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct ClipboardMenuMatches<'a> {
    indices: Option<&'a [usize]>,
    history_len: usize,
    revision: u64,
}
impl<'a> ClipboardMenuMatches<'a> {
    pub fn len(self) -> usize {
        self.indices.map_or(self.history_len, <[usize]>::len)
    }
    pub fn get(self, index: usize) -> Option<usize> {
        match self.indices {
            Some(indices) => indices.get(index).copied(),
            None => (index < self.history_len).then_some(index),
        }
    }
    pub fn revision(self) -> u64 { self.revision }
    pub fn window(self, start: usize, count: usize) -> impl Iterator<Item = usize> + 'a {
        (start..start.saturating_add(count).min(self.len())).filter_map(move |i| self.get(i))
    }
}
impl ClipboardMenuCache {
    pub fn clear(&mut self) {
        self.key = None;
        self.indices = None;
        // Do not recycle the raster revision when the submenu is reopened.
    }
    pub fn matches<'a>(&'a mut self, clipboard: &mywm::policy::Clipboard,
        generation: u64, query: &str) -> ClipboardMenuMatches<'a> {
        let history_len = clipboard.history.len();
        // Generation binds all admitted/reordered history mutations. The length
        // also handles history-limit pruning, which intentionally does not
        // invalidate the pending clipboard owner generation.
        if self.key.as_ref().is_none_or(|(g, n, q)|
            (*g, *n, q.as_str()) != (generation, history_len, query)) {
            self.indices = (!query.is_empty()).then(|| clipboard.matching(query));
            self.key = Some((generation, history_len, query.to_owned()));
            self.revision = self.revision.wrapping_add(1);
        }
        ClipboardMenuMatches { indices: self.indices.as_deref(), history_len, revision: self.revision }
    }
}

#[cfg(test)]
mod clipboard_menu_cache_tests {
    use super::*;
    use mywm::{clipboard_blob::ClipboardBlob, policy::Clipboard};
    use std::sync::Arc;

    #[test]
    fn stable_large_history_uses_identity_or_cached_matches_without_allocations() {
        let mut clipboard = Clipboard::default();
        for i in 0..mywm::policy::HISTORY_COUNT {
            clipboard.history.push_back(ClipboardBlob::owned(Arc::new(format!("MiXeD {i}").into_bytes())));
            clipboard.images.push_back(false);
        }
        let mut cache = ClipboardMenuCache::default();
        let empty = crate::render::cache_tests::count_allocations(|| {
            for i in 0..100 {
                let view = cache.matches(&clipboard, 1, "");
                assert_eq!(view.len(), 10_000);
                assert_eq!(view.get(i), Some(i));
                assert_eq!(view.window(i, 10).count(), 10);
                std::hint::black_box(view);
            }
        });
        assert_eq!(empty, [0; 3]);
        let warm = cache.matches(&clipboard, 1, "MIXED").revision();
        let cached = crate::render::cache_tests::count_allocations(|| {
            for i in 0..100 {
                let view = cache.matches(&clipboard, 1, "MIXED");
                assert_eq!(view.revision(), warm);
                assert_eq!(view.get(i), Some(i));
                assert_eq!(view.window(i, 10).count(), 10);
                std::hint::black_box(view);
            }
        });
        assert_eq!(cached, [0; 3]);
        // Exact former cold scan, retained as a test-only baseline.
        let previous = || {
            let q = "MIXED".to_lowercase();
            clipboard.history.iter().enumerate().filter(|(i,b)| {
                q.is_empty() || if clipboard.is_image(*i) {
                    "image png".contains(&q)
                } else {
                    b.with_hot(|bytes| String::from_utf8_lossy(bytes).to_lowercase().contains(&q)).unwrap_or(false)
                }
            }).map(|(i,_)| i).collect::<Vec<_>>()
        };
        let baseline = crate::render::cache_tests::count_allocations(|| {
            drop(std::hint::black_box(previous()));
        });
        let cold = crate::render::cache_tests::count_allocations(|| {
            drop(std::hint::black_box(clipboard.matching("MIXED")));
        });
        assert!(baseline[0] >= 10_000, "{baseline:?}");
        assert!(cold[0] <= 3, "{cold:?}");
        assert_eq!(clipboard.matching("MIXED"),previous());
        let start=std::time::Instant::now();
        for _ in 0..20 { drop(std::hint::black_box(previous())); }
        let previous_time=start.elapsed();
        let start=std::time::Instant::now();
        for _ in 0..20 { drop(std::hint::black_box(clipboard.matching("MIXED"))); }
        let cold_time=start.elapsed();
        eprintln!("20 synthetic cold scans: previous={previous_time:?}, optimized={cold_time:?}");
        assert_eq!(cache.matches(&clipboard, 1, "MIXED").window(9997, 10).collect::<Vec<_>>(),
            vec![9997, 9998, 9999]);
        eprintln!("clipboard menu identity={empty:?}, filtered hit={cached:?}, one old scan={baseline:?}, optimized cold={cold:?}");
    }

    #[test]
    fn filtered_matches_preserve_unicode_order_prune_and_reopen() {
        let mut clipboard = Clipboard::default();
        clipboard.copy("Café".as_bytes().to_vec());
        clipboard.copy("Other".as_bytes().to_vec());
        clipboard.copy("CAFÉ second".as_bytes().to_vec());
        let mut cache = ClipboardMenuCache::default();
        let first = cache.matches(&clipboard, 7, "CAFÉ");
        assert_eq!(first.window(0, 10).collect::<Vec<_>>(), clipboard.matching("CAFÉ"));
        assert_eq!(first.get(1), Some(2));
        let revision = first.revision();
        // Actual selection reorders the same length; the caller advances its
        // existing clipboard generation exactly as before.
        clipboard.select_history(2).unwrap();
        let reordered = cache.matches(&clipboard, 8, "CAFÉ");
        assert_ne!(reordered.revision(), revision);
        assert_eq!(reordered.window(0, 10).collect::<Vec<_>>(), clipboard.matching("CAFÉ"));
        assert_eq!(reordered.get(1), Some(1));
        let revision = reordered.revision();
        // History-limit pruning must not cancel an admitted clipboard copy.
        clipboard.limit = Some(1);
        clipboard.prune();
        let pruned = cache.matches(&clipboard, 8, "CAFÉ");
        assert_eq!(pruned.len(), 1);
        assert_eq!(pruned.get(1), None);
        assert_ne!(pruned.revision(), revision);
        let revision = pruned.revision();
        assert_eq!(cache.matches(&clipboard, 8, "other").len(), 0);
        cache.clear();
        assert_ne!(cache.matches(&clipboard, 8, "CAFÉ").revision(), revision);
    }

    #[test]
    fn cold_image_metadata_matches_without_loading_its_missing_file() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("index.json"), "[[1,false],[2,true]]").unwrap();
        std::fs::write(root.path().join("1.blob"), b"text").unwrap();
        let (clipboard, _writer) = mywm::storage::ClipboardWriter::open(root.path().to_owned()).unwrap();
        assert!(clipboard.history[1].hot().is_none());
        let mut cache = ClipboardMenuCache::default();
        let image = cache.matches(&clipboard, 0, "PNG");
        assert_eq!(image.window(0, 10).collect::<Vec<_>>(), vec![1]);
        assert!(clipboard.history[1].hot().is_none());
        assert_eq!(cache.matches(&clipboard, 0, "text").get(0), Some(0));
    }
}

pub struct HistoryLayout {
    key: (bool, bool, u64, String),
    pub rows: Vec<(u64, String, String, bool)>,
    pub ends: Vec<usize>,
    pub total: usize,
}
impl HistoryLayout {
    pub(crate) fn query(&self) -> &str { self.key.3.as_str() }
}
fn history_key_matches(
    key: &(bool, bool, u64, String),
    notifications: bool,
    expanded: bool,
    revision: u64,
    query: &str,
) -> bool {
    (key.0, key.1, key.2, key.3.as_str()) == (notifications, expanded, revision, query)
}
#[test]
fn history_layout_cache_hit_does_not_allocate_query() {
    let key = (true, true, 42, "something nonempty".to_owned());
    let hit = crate::render::cache_tests::count_allocations(|| {
        for _ in 0..100 {
            assert!(history_key_matches(
                std::hint::black_box(&key), true, true, 42, "something nonempty"
            ));
            assert!(!history_key_matches(&key, false, true, 42, "something nonempty"));
            assert!(!history_key_matches(&key, true, false, 42, "something nonempty"));
            assert!(!history_key_matches(&key, true, true, 43, "something nonempty"));
            assert!(!history_key_matches(&key, true, true, 42, "something"));
        }
    });
    assert_eq!(hit, [0; 3]);
    let previous = crate::render::cache_tests::count_allocations(|| {
        drop(std::hint::black_box(key.3.clone()));
    });
    assert!(previous[0] >= 1 && previous[2] >= 1, "{previous:?}");
    eprintln!("history key hit alloc/realloc/free={hit:?}, previous query clone={previous:?}");
}

impl crate::MyWm {
    pub fn history_layout(&mut self, expanded: bool) -> &HistoryLayout {
        let revision = if !expanded || self.history_notifications {
            self.notices.as_ref().map_or(0, |n| n.revision())
        } else {
            self.clipboard_generation
        };
        let notifications = !expanded || self.history_notifications;
        let query = if expanded { self.dialog_query.as_str() } else { "" };
        if self.history_cache[expanded as usize]
            .as_ref()
            .is_none_or(|cache| !history_key_matches(&cache.key, notifications, expanded, revision, query))
        {
            let key = (notifications, expanded, revision, query.to_owned());
            let rows = self.history_rows(expanded);
            let mut total = 0;
            let ends = rows
                .iter()
                .map(|(_, a, b, _)| {
                    total += if expanded {
                        mywm::ui::history_row_height(a, b, true)
                    } else {
                        mywm::ui::NOTICE_HEIGHT as usize
                    };
                    total
                })
                .collect();
            self.history_cache[expanded as usize] = Some(HistoryLayout {
                key,
                rows,
                ends,
                total,
            });
        }
        self.history_cache[expanded as usize].as_ref().unwrap()
    }
    fn history_rows(&self, expanded: bool) -> Vec<(u64, String, String, bool)> {
        if !expanded || self.history_notifications {
            self.notices
                .as_ref()
                .map(|n| {
                    n.search_visible(
                        0,
                        usize::MAX,
                        expanded,
                        if expanded { &self.dialog_query } else { "" },
                    )
                    .1
                })
                .unwrap_or_default()
        } else {
            self.clipboard
                .matching(&self.dialog_query)
                .into_iter()
                .map(|i| {
                    let b = &self.clipboard.history[i];
                    (
                        i as u64,
                        if self.clipboard.is_image(i) {
                            format!("Image · {} KB", b.len() / 1024)
                        } else {
                            b.with_hot(|bytes|String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).into_owned()).unwrap_or_default()
                        },
                        String::new(),
                        true,
                    )
                })
                .collect()
        }
    }
}

pub fn timer_geometry(w: i32, h: i32) -> (f64, f64, f64) {
    let drawer = Drawer::new(w, h);
    let fit = drawer.settings_fit.min(1.);
    ((drawer.right - 640. * fit) / 2., 0., fit)
}

pub fn boot_entries(raw: &str) -> Vec<(String, String)> {
    raw.lines()
        .filter_map(|line| {
            let (id, label) = line.strip_prefix("Boot")?.split_once("* ")?;
            if id.len() != 4 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            Some((id.to_owned(), label.split('\t').next()?.trim().to_owned()))
        })
        .collect()
}
#[test]
fn firmware_choices() {
    assert_eq!(
        boot_entries(
            "BootCurrent: 0000\nBoot0001* Linux\tHD(1)\nBoot0002  disabled\nBootxyz!* invalid"
        ),
        vec![("0001".into(), "Linux".into())]
    );
}
impl crate::state::MyWm {
    pub fn power_title(&self) -> String {
        match self.power_action {
            12 => "Hibernate this computer?".into(),
            13 => "Shut down this computer?".into(),
            14 => "Restart this computer?".into(),
            15 => self
                .boots
                .get(self.boot_index)
                .map(|(id, label)| format!("Next boot   {id}   {label}"))
                .unwrap_or_else(|| "No UEFI entries available".into()),
            _ => "Close all windows and log off?".into(),
        }
    }
    pub fn confirm_power(&mut self) {
        use std::process::Command;
        self.logout_confirm = false;
        let mut cmd = match self.power_action {
            10 => {
                self.loop_signal.stop();
                return;
            }
            i @ 12..=14 => {
                let mut c = Command::new("/usr/bin/systemctl");
                c.arg(["hibernate", "poweroff", "reboot"][i - 12]);
                c
            }
            15 => {
                let Some((id, _)) = self.boots.get(self.boot_index) else {
                    return;
                };
                let mut c = Command::new("/usr/bin/sudo");
                c.args(["-n", "/usr/bin/efibootmgr", "-n", id]);
                c
            }
            _ => return,
        };
        let notices = self.notices.clone();
        let boot = self.power_action == 15;
        mywm::worker::spawn(move || {
            let success = cmd.status().is_ok_and(|s| s.success());
            if let Some(n) = notices {
                if !success {
                    let _ = n.post(
                        "System action failed",
                        "Check permissions and system support.",
                    );
                } else if boot {
                    let _ = n.post(
                        "Next boot updated",
                        "The permanent boot order is unchanged.",
                    );
                }
            }
        });
    }
}

pub struct ClockApp {
    pub alarm: [u8; 2],
    pub timer: [u8; 3],
    pub field: usize,
    pub typing: bool,
    pub started: Option<std::time::Instant>,
    pub elapsed: std::time::Duration,
    pub laps: Vec<std::time::Duration>,
    pub offset: usize,
    pub message: String,
}
impl Default for ClockApp {
    fn default() -> Self {
        Self {
            alarm: [7, 0],
            timer: [0, 5, 0],
            field: 0,
            typing: false,
            started: None,
            elapsed: Default::default(),
            laps: vec![],
            offset: 0,
            message: String::new(),
        }
    }
}
pub fn duration_label(t: u64) -> String {
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}
impl ClockApp {
    pub fn elapsed(&self) -> std::time::Duration {
        self.elapsed + self.started.map(|s| s.elapsed()).unwrap_or_default()
    }
    pub fn adjust(&mut self, page: usize, step: i8, digit: Option<u8>) {
        let i = self.field;
        let value = if page == 1 {
            self.alarm.get_mut(i)
        } else if page == 2 {
            self.timer.get_mut(i)
        } else {
            None
        };
        let Some(v) = value else { return };
        let limit = if i == 0 { 24 } else { 60 };
        if let Some(n) = digit {
            let next = if self.typing { *v * 10 + n } else { n };
            *v = if next < limit { next } else { n };
            self.typing = !self.typing && n <= (limit - 1) / 10;
            if !self.typing {
                self.field = (i + 1) % (page + 1);
            }
        } else {
            *v = (*v as i8 + step).rem_euclid(limit as i8) as u8;
            self.typing = false;
        }
        self.message.clear();
    }
    pub fn seconds(&self) -> u64 {
        let [h, m, s] = self.timer;
        h as u64 * 3600 + m as u64 * 60 + s as u64
    }
}
#[test]
fn clock_editing() {
    let mut c = ClockApp::default();
    for n in [2, 3, 5, 9] {
        c.adjust(1, 0, Some(n));
    }
    assert_eq!(c.alarm, [23, 59]);
    c.adjust(1, 1, None);
    assert_eq!(c.alarm, [0, 59]);
    for n in [0, 1, 0, 2, 0, 3] {
        c.adjust(2, 0, Some(n));
    }
    assert_eq!(c.seconds(), 3723);
}

pub struct HistoryView {
    pub x: f64,
    pub y: f64,
    pub width: u32,
    pub height: u32,
    pub fit: f64,
    pub raster: u32,
}
// Keep a single history source raster bounded even for an extremely narrow
// portrait output. Regular 4K/8K aspect ratios retain their full viewport.
const MAX_HISTORY_PIXELS: u64 = 16 * 1024 * 1024;
fn bounded_history_height(width:u32,height:u32,fit:f64,output_raster:u32,raster:u32)->u32 {
    // Fitted panels can be much smaller than their logical layout. Avoid
    // a 64MiB allocation for a one-pixel-wide pathological output: allow
    // up to 4x destination area for rounding/raster quality, with a modest
    // 1Mi-pixel floor and a hard upper bound.
    let physical=|n:u32| ((n as f64*fit*output_raster.max(1) as f64).ceil() as u64).max(1);
    let budget=physical(width).saturating_mul(physical(height)).saturating_mul(4)
        .clamp(1024*1024,MAX_HISTORY_PIXELS);
    let pixels_per_row=u64::from(width.max(1)).saturating_mul(u64::from(raster.max(1)).saturating_pow(2)).max(1);
    let rows=budget/pixels_per_row;
    height.min(rows.min(u32::MAX as u64) as u32).max(1)
}
pub(crate) fn space_raster(space:&smithay::desktop::Space<smithay::desktop::Window>)->u32 {
    space.outputs().next().map(|o|o.current_scale().fractional_scale().ceil() as u32).unwrap_or(1).max(1)
}
impl HistoryView {
    pub fn new(w: i32, h: i32, expanded: bool) -> Self { Self::new_scaled(w,h,expanded,1) }
    pub fn new_scaled(w:i32,h:i32,expanded:bool,raster:u32)->Self {
        let d=Drawer::new(w,h);
        // The history/connection panels use fitted logical geometry. There
        // is no benefit in rasterizing at full output scale when the panel
        // is downscaled; retain enough samples for each actual pixel.
        // Even a malformed external compositor scale must fit at least
        // one history row within the hard ceiling. Width never exceeds 960;
        // 128 samples/axis is already far beyond the supported UI scales.
        let effective=((raster.max(1) as f64*d.fit).ceil() as u32).clamp(1,128);
        if expanded {
            let fit=d.fit;
            let width=(d.right/fit).floor().min(960.).max(1.) as u32;
            Self{x:((d.right-width as f64*fit)/2.).round(),y:0.,width,
                height:bounded_history_height(width,(h.max(1) as f64/fit).floor() as u32,fit,raster,effective),fit,raster:effective}
        } else {
            Self{x:d.right,y:(mywm::ui::PANEL_HEIGHT+mywm::ui::CLIP_HEIGHT) as f64*d.fit,width:400,
                height:bounded_history_height(400,d.history_height.saturating_sub(mywm::ui::CLIP_HEIGHT),d.fit,raster,effective),fit:d.fit,raster:effective}
        }
    }
}

#[test]
fn extreme_drawer_and_history_geometry_are_positive_bounded_and_finite() {
    for (w,h) in [(0,0),(1,1),(1,16384),(16384,1),(16,16),(16,8192),(8192,16),(7680,4320),(4320,7680),(16384,16384)] {
        let d=Drawer::new(w,h);
        assert!(d.fit.is_finite()&&d.fit>0.&&d.settings_fit.is_finite()&&d.settings_fit>0.,"{w}x{h}");
        assert!(d.settings_x>=0.&&d.cols>0&&d.rows>0&&d.pitch.is_finite(),"{w}x{h}");
        for raster in [1,2,3,4,u32::MAX] {for expanded in [false,true] {
            let v=HistoryView::new_scaled(w,h,expanded,raster);
            let pixels=u64::from(v.width)*u64::from(v.height)*u64::from(v.raster).pow(2);
            assert!(v.width>0&&v.height>0&&v.raster>0&&v.raster<=raster&&pixels<=MAX_HISTORY_PIXELS,"{w}x{h} {raster} {expanded}: {pixels}");
            assert!(v.fit.is_finite()&&v.fit>0.&&v.x.is_finite()&&v.y.is_finite());
            // The same scaled geometry serves painting and hit testing.
            assert!(v.height as f64*v.fit<=h.max(1) as f64+1.);
        }}
    }
    // A normal 8K landscape at scale 1 keeps the full original history.
    let v=HistoryView::new_scaled(7680,4320,true,1);assert_eq!(v.height,4320);
    let thin=HistoryView::new_scaled(1,16384,true,3);assert_eq!(thin.raster,1);
    assert!(u64::from(thin.width)*u64::from(thin.height)<=1024*1024);
}
#[test]
fn history_dialog_stays_left_of_controls() {
    for (w, h) in [(800, 600), (1366, 768), (1920, 1080), (3840, 2160)] {
        let v = HistoryView::new(w, h, true);
        assert_eq!(v.y, 0.);
        assert!(v.width <= 960 && v.x >= 0.);
        assert!((2. * v.x + v.width as f64 * v.fit - Drawer::new(w, h).right).abs() <= 1.);
        assert!((v.height as f64 * v.fit - h as f64).abs() < 1.);
    }
}

pub fn wireless_rows(h: u32) -> usize {
    (h.saturating_sub(100) / 62).max(1) as usize
}

pub fn clock_rows(height: f64) -> usize {
    ((height - 136.) / 62.).floor().max(5.) as usize
}
