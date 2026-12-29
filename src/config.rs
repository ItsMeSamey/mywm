use std::{io, path::PathBuf, sync::{Arc, Condvar, Mutex}, thread::JoinHandle, time::{Duration, Instant}};
#[derive(Debug, Clone, PartialEq)]
pub struct InputConfig {
    pub clipboard_history_limit: usize,
    pub notification_history_limit: usize,
    pub mouse_sensitivity: f64,
    pub touchpad_sensitivity: f64,
    pub mouse_scroll_multiplier: f64,
    pub touchpad_scroll_multiplier: f64,
    pub natural_scroll: bool,
    pub drag_lock: bool,
    pub disable_while_typing: bool,
    pub repeat_rate: i32,
    pub repeat_delay: i32,
    pub idle_lock_seconds: u64,
    pub idle_screen_off_seconds: u64,
    pub cursor_hide_seconds: u64,
    pub osd_seconds: u64,
    pub swipe_threshold: u32,
    pub volume_step: i8,
    pub contrast_step: i8,
    pub brightness_step: i8,
}
impl Default for InputConfig {
    fn default() -> Self {
        Self {
            clipboard_history_limit: 10000,
            notification_history_limit: 10000,
            mouse_sensitivity: -0.5,
            touchpad_sensitivity: -0.5,
            mouse_scroll_multiplier: 1.,
            touchpad_scroll_multiplier: 1.5,
            natural_scroll: true,
            drag_lock: true,
            disable_while_typing: false,
            repeat_rate: 40,
            repeat_delay: 190,
            idle_lock_seconds: 300,
            idle_screen_off_seconds: 0,
            cursor_hide_seconds: 5,
            osd_seconds: 2,
            swipe_threshold: 60,
            volume_step: 2,
            contrast_step: 5,
            brightness_step: 1,
        }
    }
}
/// Optional startup-only workspace count. No automatic write, no runtime
/// remapping of bank identities and no interaction with input settings rows.
fn parse_workspace_count(text:&str)->io::Result<usize>{
    use mywm::policy::{DEFAULT_WORKSPACES_PER_BANK,MAX_WORKSPACES_PER_BANK};
    let mut value=None;
    for line in text.lines(){
        let line=line.split('#').next().unwrap_or("").trim();
        if line.is_empty(){continue;}
        let (key,raw)=line.split_once('=').ok_or_else(||io::Error::other("expected workspaces_per_bank=count"))?;
        if key.trim()!="workspaces_per_bank"||value.is_some(){return Err(io::Error::other("invalid or duplicate workspace setting"));}
        let count=raw.trim().parse::<usize>().map_err(io::Error::other)?;
        if !(DEFAULT_WORKSPACES_PER_BANK..=MAX_WORKSPACES_PER_BANK).contains(&count){
            return Err(io::Error::other("workspaces_per_bank outside 10..256"));
        }
        value=Some(count);
    }
    Ok(value.unwrap_or(DEFAULT_WORKSPACES_PER_BANK))
}

pub fn load_workspace_count()->io::Result<usize>{
    let path=InputConfig::path()?.with_file_name("workspaces.conf");
    match std::fs::read_to_string(path){
        Ok(text)=>parse_workspace_count(&text),
        Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(mywm::policy::DEFAULT_WORKSPACES_PER_BANK),
        Err(e)=>Err(e),
    }
}

#[test]
fn workspace_count_configuration_is_bounded_and_ignores_comments(){
    assert_eq!(parse_workspace_count("").unwrap(),10);
    assert_eq!(parse_workspace_count("# comment\nworkspaces_per_bank = 37 # example").unwrap(),37);
    assert_eq!(parse_workspace_count("workspaces_per_bank=256").unwrap(),256);
    for invalid in ["workspaces_per_bank=9","workspaces_per_bank=257","workspaces_per_bank=-1","foo=12","workspaces_per_bank=10\nworkspaces_per_bank=12"]{
        assert!(parse_workspace_count(invalid).is_err());
    }
}
/// One startup-only policy, independent of live input settings. Splitting
/// live Wayland connections cannot be performed retroactively; never rewrite
/// the file automatically or silently move an existing client to a new seat.
const DEFAULT_RETAIN_WORKSPACE_FOCUS:bool=false;
fn parse_focus_isolation(text:&str)->io::Result<Option<bool>>{
    let mut configured=None;
    for line in text.lines(){
        let line=line.split('#').next().unwrap_or("").trim();
        if line.is_empty(){continue;}
        let (key,value)=line.split_once('=').ok_or_else(||io::Error::other("expected retain_workspace_focus=true|false"))?;
        if key.trim()!="retain_workspace_focus"||configured.is_some(){return Err(io::Error::other("invalid or duplicate focus setting"));}
        configured=Some(value.trim().parse::<bool>().map_err(|_|io::Error::other("retain_workspace_focus must be true or false"))?);
    }
    Ok(configured)
}
fn read_focus_isolation(path:&std::path::Path)->io::Result<Option<bool>>{
    match std::fs::read_to_string(path){
        Ok(text)=>parse_focus_isolation(&text),
        Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(None),
        Err(e)=>Err(e),
    }
}
fn focus_isolation_from(user:&std::path::Path,system:&std::path::Path)->io::Result<bool>{
    if let Some(value)=read_focus_isolation(user)?{return Ok(value);}
    Ok(read_focus_isolation(system)?.unwrap_or(DEFAULT_RETAIN_WORKSPACE_FOCUS))
}
pub(crate) fn load_focus_isolation()->io::Result<bool>{
    let user=InputConfig::path()?.with_file_name("focus.conf");
    focus_isolation_from(&user,std::path::Path::new("/usr/share/mywm/focus.conf"))
}
#[test]
fn focus_isolation_is_explicit_strict_and_startup_only(){
    assert_eq!(parse_focus_isolation("").unwrap(),None);
    assert_eq!(parse_focus_isolation("# note\nretain_workspace_focus = true # next start").unwrap(),Some(true));
    assert_eq!(parse_focus_isolation("retain_workspace_focus=false").unwrap(),Some(false));
    for invalid in ["retain_workspace_focus=1","retain_workspace_focus=TRUE","other=true","retain_workspace_focus=true\nretain_workspace_focus=false","retain_workspace_focus"]{assert!(parse_focus_isolation(invalid).is_err(),"{invalid}");}
}
#[test]
fn focus_isolation_user_override_precedes_packaged_default_without_writes(){
    let dir=tempfile::tempdir().unwrap();
    let user=dir.path().join("user.conf");let system=dir.path().join("system.conf");
    assert!(!focus_isolation_from(&user,&system).unwrap());
    std::fs::write(&system,"retain_workspace_focus=true\n").unwrap();
    assert!(focus_isolation_from(&user,&system).unwrap());
    assert!(!user.exists());
    std::fs::write(&user,"retain_workspace_focus=false\n").unwrap();
    assert!(!focus_isolation_from(&user,&system).unwrap());
    assert_eq!(std::fs::read_to_string(&user).unwrap(),"retain_workspace_focus=false\n");
    std::fs::write(&user,"# no override\n").unwrap();
    assert!(focus_isolation_from(&user,&system).unwrap());
    std::fs::write(&user,"retain_workspace_focus=invalid\n").unwrap();
    assert!(focus_isolation_from(&user,&system).is_err());
}
impl InputConfig {
    fn path() -> io::Result<PathBuf> {
        Ok(std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .ok_or_else(|| io::Error::other("no config directory"))?
            .join("mywm/input.conf"))
    }
    pub fn load() -> io::Result<Self> {
        match std::fs::read_to_string(Self::path()?) {
            Ok(s) => Self::parse(&s),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    fn parse(s: &str) -> io::Result<Self> {
        let mut c = Self::default();
        let mut seen = std::collections::HashSet::new();
        for line in s.lines() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let (k, v) = line
                .split_once('=')
                .ok_or_else(|| io::Error::other("expected key=value"))?;
            let (k, v) = (k.trim(), v.trim());
            if !seen.insert(k) {
                return Err(io::Error::other(format!("duplicate {k}")));
            }
            macro_rules! set {
                ($f:ident) => {
                    c.$f = v
                        .parse()
                        .map_err(|_| io::Error::other(format!("invalid {k}")))?
                };
            }
            match k {
                "click_count" | "click_delay_ms" => continue,
                "clipboard_history_limit" => set!(clipboard_history_limit),
                "notification_history_limit" => set!(notification_history_limit),
                "mouse_sensitivity" => set!(mouse_sensitivity),
                "touchpad_sensitivity" => set!(touchpad_sensitivity),
                "mouse_scroll_multiplier" => set!(mouse_scroll_multiplier),
                "touchpad_scroll_multiplier" => set!(touchpad_scroll_multiplier),
                "natural_scroll" => set!(natural_scroll),
                "drag_lock" => set!(drag_lock),
                "disable_while_typing" => set!(disable_while_typing),
                "repeat_rate" => set!(repeat_rate),
                "repeat_delay" => set!(repeat_delay),
                "idle_lock_seconds" => set!(idle_lock_seconds),
                "idle_screen_off_seconds" => set!(idle_screen_off_seconds),
                "cursor_hide_seconds" => set!(cursor_hide_seconds),
                "osd_seconds" => set!(osd_seconds),
                "swipe_threshold" => set!(swipe_threshold),
                "volume_step" => set!(volume_step),
                "contrast_step" => set!(contrast_step),
                "brightness_step" => set!(brightness_step),
                _ => return Err(io::Error::other(format!("unknown {k}"))),
            }
        }
        c.validate()?;
        // Repair noise from old repeated float steps without rounding custom speeds.
        for v in [
            &mut c.mouse_sensitivity,
            &mut c.touchpad_sensitivity,
            &mut c.mouse_scroll_multiplier,
            &mut c.touchpad_scroll_multiplier,
        ] {
            let rounded = (*v * 100.).round() / 100.;
            if (*v - rounded).abs() < 1e-10 {
                *v = rounded;
            }
        }
        Ok(c)
    }
    fn validate(&self) -> io::Result<()> {
        if !(1..=100000).contains(&self.clipboard_history_limit)
            || !(1..=100000).contains(&self.notification_history_limit)
            || [self.mouse_sensitivity, self.touchpad_sensitivity]
                .iter()
                .any(|v| !(-1.0..=1.0).contains(v))
            || [
                self.mouse_scroll_multiplier,
                self.touchpad_scroll_multiplier,
            ]
            .iter()
            .any(|v| !(0.01..=20.).contains(v))
            || !(0..=100).contains(&self.repeat_rate)
            || !(50..=2000).contains(&self.repeat_delay)
            || self.idle_screen_off_seconds > 86400
            || self.idle_lock_seconds > 86400
            || self.cursor_hide_seconds > 3600
            || !(1..=60).contains(&self.osd_seconds)
            || !(10..=500).contains(&self.swipe_threshold)
            || !(1..=100).contains(&self.volume_step)
            || !(1..=100).contains(&self.contrast_step)
            || !(1..=100).contains(&self.brightness_step)
        {
            return Err(io::Error::other("input setting outside allowed range"));
        }
        Ok(())
    }
    pub fn rows(&self) -> Vec<String> {
        vec![
            format!("mouse_sensitivity = {}", self.mouse_sensitivity),
            format!("touchpad_sensitivity = {}", self.touchpad_sensitivity),
            format!("mouse_scroll_multiplier = {}", self.mouse_scroll_multiplier),
            format!(
                "touchpad_scroll_multiplier = {}",
                self.touchpad_scroll_multiplier
            ),
            format!("natural_scroll = {}", self.natural_scroll),
            format!("drag_lock = {}", self.drag_lock),
            format!("disable_while_typing = {}", self.disable_while_typing),
            format!("repeat_rate = {}", self.repeat_rate),
            format!("repeat_delay = {}", self.repeat_delay),
            format!("idle_lock_seconds = {}", self.idle_lock_seconds),
            format!("cursor_hide_seconds = {}", self.cursor_hide_seconds),
            format!("osd_seconds = {}", self.osd_seconds),
            format!("brightness_step = {}", self.brightness_step),
            format!("contrast_step = {}", self.contrast_step),
            format!("volume_step = {}", self.volume_step),
            format!("swipe_threshold = {}", self.swipe_threshold),
            format!("clipboard_history_limit = {}", self.clipboard_history_limit),
            format!(
                "notification_history_limit = {}",
                self.notification_history_limit
            ),
            format!("idle_screen_off_seconds = {}", self.idle_screen_off_seconds),
        ]
    }
    pub fn adjust(&mut self, i: usize, d: i32) {
        let d = d.clamp(-100000, 100000);
        match i {
            0 => {
                self.mouse_sensitivity = (((self.mouse_sensitivity * 100.).round() + d as f64 * 5.)
                    / 100.)
                    .clamp(-1., 1.)
            }
            1 => {
                self.touchpad_sensitivity =
                    (((self.touchpad_sensitivity * 100.).round() + d as f64 * 5.) / 100.)
                        .clamp(-1., 1.)
            }
            2 => {
                self.mouse_scroll_multiplier =
                    (((self.mouse_scroll_multiplier * 100.).round() + d as f64 * 10.) / 100.)
                        .clamp(0.01, 20.)
            }
            3 => {
                self.touchpad_scroll_multiplier =
                    (((self.touchpad_scroll_multiplier * 100.).round() + d as f64 * 10.) / 100.)
                        .clamp(0.01, 20.)
            }
            4 => self.natural_scroll = !self.natural_scroll,
            5 => self.drag_lock = !self.drag_lock,
            6 => self.disable_while_typing = !self.disable_while_typing,
            7 => self.repeat_rate = (self.repeat_rate + d).clamp(0, 100),
            8 => self.repeat_delay = (self.repeat_delay + d * 10).clamp(50, 2000),
            9 => {
                self.idle_lock_seconds =
                    (self.idle_lock_seconds as i64 + d as i64 * 30).clamp(0, 86400) as u64
            }
            10 => {
                self.cursor_hide_seconds =
                    (self.cursor_hide_seconds as i64 + d as i64).clamp(0, 3600) as u64
            }
            11 => self.osd_seconds = (self.osd_seconds as i64 + d as i64).clamp(1, 60) as u64,
            12 => {
                self.brightness_step =
                    (self.brightness_step as i64 + d as i64 * 1).clamp(1, 100) as i8
            }
            13 => {
                self.contrast_step = (self.contrast_step as i64 + d as i64 * 1).clamp(1, 100) as i8
            }
            14 => self.volume_step = (self.volume_step as i64 + d as i64 * 1).clamp(1, 100) as i8,
            15 => {
                self.swipe_threshold =
                    (self.swipe_threshold as i64 + d as i64 * 5).clamp(10, 500) as u32
            }
            16 => {
                self.clipboard_history_limit = self
                    .clipboard_history_limit
                    .saturating_add_signed(d as isize * 100)
                    .clamp(1, 100000)
            }
            17 => {
                self.notification_history_limit = self
                    .notification_history_limit
                    .saturating_add_signed(d as isize * 100)
                    .clamp(1, 100000)
            }
            18 => {
                self.idle_screen_off_seconds =
                    (self.idle_screen_off_seconds as i64 + d as i64 * 30).clamp(0, 86400) as u64
            }
            _ => {}
        }
    }
    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::path()?)
    }
    fn save_to(&self, p: &std::path::Path) -> io::Result<()> {
        use std::io::Write;
        let dir = p.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(f, "{}", self.rows().join("\n"))?;
        f.as_file().sync_all()?;
        f.persist(p).map_err(|e| e.error)?;
        // A successful receipt must cover the directory rename as well as
        // the file, so deduplication never trusts an uncertain disk state.
        std::fs::File::open(dir)?.sync_all()
    }
}

struct PendingConfig {
    value: InputConfig,
    first: Instant,
    ready: Instant,
    urgent: bool,
}
impl PendingConfig {
    fn latest(old: Option<&Self>, value: InputConfig, now: Instant, defer: bool,
              quiet: Duration, maximum: Duration) -> Self {
        let first = old.map_or(now, |p| p.first);
        let urgent = !defer || old.is_some_and(|p| p.urgent);
        let ready = if urgent { now } else { (now + quiet).min(first + maximum) };
        Self { value, first, ready, urgent }
    }
}
#[derive(Default)]
struct ConfigSlot {
    pending: Option<PendingConfig>,
    closing: bool,
}
/// At most one pending config plus the worker-owned write. Never delay
/// immediate input behavior; only coalesce persistence during a slider drag.
pub struct InputConfigWriter {
    shared: Arc<(Mutex<ConfigSlot>, Condvar)>,
    worker: Option<JoinHandle<()>>,
    quiet: Duration,
    maximum: Duration,
}
impl InputConfigWriter {
    pub fn start(initial: &InputConfig) -> Self {
        Self::start_with(initial, Duration::from_millis(150), Duration::from_millis(400), InputConfig::save)
    }
    fn start_with(initial: &InputConfig, quiet: Duration, maximum: Duration,
                  mut write: impl FnMut(&InputConfig) -> io::Result<()> + Send + 'static) -> Self {
        let shared = Arc::new((Mutex::new(ConfigSlot::default()), Condvar::new()));
        let work = shared.clone();
        let initial = initial.clone();
        let worker = mywm::worker::spawn(move || {
            // No config is rewritten at startup or when a clamped adjustment
            // leaves it identical. Only a successful save updates this key.
            let mut durable = Some(initial);
            let mut failed = None;
            loop {
                let (lock, cv) = &*work;
                let mut slot = lock.lock().unwrap();
                let value = loop {
                    if let Some(pending) = slot.pending.as_ref() {
                        let wait = pending.ready.saturating_duration_since(Instant::now());
                        if slot.closing || wait.is_zero() {
                            break slot.pending.take().map(|p| p.value);
                        }
                        slot = cv.wait_timeout(slot, wait).unwrap().0;
                    } else if slot.closing {
                        // A failed latest write gets one final attempt on
                        // orderly exit; do not wake repeatedly on disk errors.
                        break None;
                    } else {
                        slot = cv.wait(slot).unwrap();
                    }
                };
                drop(slot);
                let Some(value) = value else {
                    if let Some(value) = failed.take() {
                        if let Err(e) = write(&value) { eprintln!("save input settings on exit: {e}"); }
                    }
                    break;
                };
                failed = None;
                if durable.as_ref() == Some(&value) { continue; }
                match write(&value) {
                    Ok(()) => durable = Some(value),
                    Err(e) => {
                        eprintln!("save input settings: {e}");
                        // The rename may have succeeded before a directory
                        // sync error, so even the old key is now uncertain.
                        durable = None;
                        failed = Some(value);
                    }
                }
            }
        });
        Self { shared, worker: Some(worker), quiet, maximum }
    }
    pub fn submit(&self, value: InputConfig, defer: bool) {
        let now = Instant::now();
        let (lock, cv) = &*self.shared;
        let mut slot = lock.lock().unwrap();
        slot.pending = Some(PendingConfig::latest(slot.pending.as_ref(), value, now, defer, self.quiet, self.maximum));
        cv.notify_one();
    }
    pub fn flush(&self, current: &InputConfig) {
        // Include the latest value even if the worker has already taken it.
        // A successful in-flight save deduplicates this receipt; a failed
        // save can be retried instead of losing the last drag position.
        self.submit(current.clone(), false);
    }
}
impl Drop for InputConfigWriter {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared;
        lock.lock().unwrap().closing = true;
        cv.notify_one();
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_writer_continuous_drag_has_fixed_deadline_and_urgent_flush() {
        let cfg = InputConfig::default();
        let t = Instant::now();
        let quiet = Duration::from_millis(150);
        let cap = Duration::from_millis(400);
        let mut slot = PendingConfig::latest(None, cfg.clone(), t, true, quiet, cap);
        assert_eq!(slot.ready, t + quiet);
        for ms in [100, 200, 300, 390] {
            slot = PendingConfig::latest(Some(&slot), cfg.clone(), t + Duration::from_millis(ms), true, quiet, cap);
            assert_eq!(slot.first, t);
            assert!(slot.ready <= t + cap);
        }
        assert_eq!(slot.ready, t + cap);
        slot = PendingConfig::latest(Some(&slot), cfg.clone(), t + cap, false, quiet, cap);
        assert!(slot.urgent);
        assert_eq!(slot.ready, t + cap);
        let next = PendingConfig::latest(Some(&slot), cfg, t + cap, true, quiet, cap);
        assert!(next.urgent);
        assert_eq!(next.ready, t + cap);
    }
    #[test]
    fn config_writer_coalesces_slider_and_flushes_latest_on_close() {
        use std::sync::mpsc;
        let initial = InputConfig::default();
        let (tx, rx) = mpsc::channel();
        let (allow, gate) = mpsc::channel();
        let writer = InputConfigWriter::start_with(&initial, Duration::from_secs(30), Duration::from_secs(30), move |cfg| {
            tx.send(cfg.volume_step).unwrap();
            gate.recv_timeout(Duration::from_secs(2)).unwrap();
            Ok(())
        });
        writer.submit(initial.clone(), true);
        for i in 1..=50 {
            let mut next = initial.clone(); next.volume_step = i;
            writer.submit(next, true);
        }
        // All deferred changes wait for a final flush; the following fresh
        // drag also supersedes its pending slot while the worker is writing.
        let mut at_release = initial.clone(); at_release.volume_step = 50;
        writer.flush(&at_release);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 50);
        for i in 51..=99 {
            let mut next = initial.clone(); next.volume_step = i;
            writer.submit(next, true);
        }
        allow.send(()).unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());
        at_release.volume_step = 99;
        writer.flush(&at_release);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 99);
        allow.send(()).unwrap();
        let mut final_value = initial.clone(); final_value.volume_step = 100;
        writer.submit(final_value, true);
        allow.send(()).unwrap();
        drop(writer);
        assert_eq!(rx.try_recv().unwrap(), 100);
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn config_writer_unchanged_does_not_replace_file_but_final_edit_is_durable() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.conf");
        let initial = InputConfig::default();
        initial.save_to(&path).unwrap();
        let held = std::fs::File::open(&path).unwrap();
        let old = held.metadata().unwrap().ino();
        let bytes = std::fs::read(&path).unwrap();
        let target = path.clone();
        let writer = InputConfigWriter::start_with(&initial, Duration::from_secs(30), Duration::from_secs(30), move |cfg| cfg.save_to(&target));
        writer.flush(&initial);
        drop(writer);
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), old);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let target = path.clone();
        let writer = InputConfigWriter::start_with(&initial, Duration::from_secs(30), Duration::from_secs(30), move |cfg| cfg.save_to(&target));
        let mut changed = initial.clone(); changed.volume_step = 8;
        writer.submit(changed.clone(), true);
        drop(writer);
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), old);
        assert_eq!(InputConfig::parse(&std::fs::read_to_string(&path).unwrap()).unwrap(), changed);
    }
    #[test]
    fn config_writer_only_deduplicates_successful_saves() {
        use std::sync::mpsc;
        let initial = InputConfig::default();
        let mut changed = initial.clone(); changed.volume_step = 3;
        let (tx, rx) = mpsc::channel();
        let mut attempts = 0;
        let writer = InputConfigWriter::start_with(&initial, Duration::from_secs(30), Duration::from_secs(30), move |cfg| {
            attempts += 1; tx.send((attempts, cfg.volume_step)).unwrap();
            if attempts == 1 { Err(io::Error::other("fixture save failure")) } else { Ok(()) }
        });
        writer.submit(changed.clone(), false);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), (1, 3));
        writer.submit(changed.clone(), false);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), (2, 3));
        writer.submit(changed, false);
        drop(writer);
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn legacy_steps() {
        let c=InputConfig::parse("mouse_scroll_multiplier = 2.5000000000000013\ntouchpad_scroll_multiplier = 0.9999999999999997\nmouse_sensitivity = 0.1234").unwrap();
        assert_eq!(
            (
                c.mouse_scroll_multiplier,
                c.touchpad_scroll_multiplier,
                c.mouse_sensitivity
            ),
            (2.5, 1., 0.1234)
        );
    }
    #[test]
    fn partial_config() {
        let c = InputConfig::parse("# comment\nmouse_scroll_multiplier = 2.5").unwrap();
        assert_eq!(c.mouse_scroll_multiplier, 2.5);
        assert_eq!(c.touchpad_scroll_multiplier, 1.5);
        assert_eq!(InputConfig::parse(&c.rows().join("\n")).unwrap(), c);
    }
    #[test]
    fn decimal_steps_round_trip() {
        let mut c = InputConfig::default();
        for i in 0..4 {
            let before = c.clone();
            for _ in 0..5 {
                c.adjust(i, 1);
            }
            for _ in 0..5 {
                c.adjust(i, -1);
            }
            assert_eq!(c, before);
        }
    }
    #[test]
    fn invalid_config() {
        for s in [
            "mouse_sensitivity=2",
            "typo=1",
            "repeat_rate=-1",
            "repeat_delay=0",
            "natural_scroll=1",
            "repeat_rate=1\nrepeat_rate=2",
        ] {
            assert!(InputConfig::parse(s).is_err());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayConfig {
    pub width: i32,
    pub height: i32,
    pub refresh: i32,
    pub scale: f64,
}
impl DisplayConfig {
    fn path(name: &str) -> io::Result<PathBuf> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(io::Error::other("invalid output name"));
        }
        Ok(InputConfig::path()?.with_file_name(format!("display-{name}.conf")))
    }
    fn parse(s: &str) -> io::Result<Self> {
        let mut c = Self {
            width: 0,
            height: 0,
            refresh: 0,
            scale: 0.,
        };
        for l in s.lines() {
            let Some((k, v)) = l.split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k.trim() {
                "width" => c.width = v.parse().map_err(io::Error::other)?,
                "height" => c.height = v.parse().map_err(io::Error::other)?,
                "refresh_millihz" => c.refresh = v.parse().map_err(io::Error::other)?,
                "scale" => c.scale = v.parse().map_err(io::Error::other)?,
                _ => return Err(io::Error::other("unknown display setting")),
            }
        }
        if c.width <= 0 || c.height <= 0 || c.refresh <= 0 || !(1.0..=3.0).contains(&c.scale) {
            return Err(io::Error::other("invalid display config"));
        }
        Ok(c)
    }
    pub fn load(name: &str) -> io::Result<Self> {
        Self::parse(&std::fs::read_to_string(Self::path(name)?)?)
    }
    pub fn save(self, name: &str) -> io::Result<()> {
        use std::io::Write;
        let p = Self::path(name)?;
        let dir = p.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(
            f,
            "width = {}\nheight = {}\nrefresh_millihz = {}\nscale = {}",
            self.width, self.height, self.refresh, self.scale
        )?;
        f.as_file().sync_all()?;
        f.persist(p).map_err(|e| e.error)?;
        Ok(())
    }
}
#[cfg(test)]
#[test]
fn display_config_validation() {
    assert_eq!(
        DisplayConfig::parse("width=3840\nheight=2160\nrefresh_millihz=60000\nscale=2")
            .unwrap()
            .scale,
        2.
    );
    assert!(DisplayConfig::parse("width=0\nheight=2160\nrefresh_millihz=60000\nscale=2").is_err());
    assert!(DisplayConfig::path("../bad").is_err());
}
