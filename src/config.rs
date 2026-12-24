use std::{io, path::PathBuf};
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
        use std::io::Write;
        let p = Self::path()?;
        let dir = p.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(f, "{}", self.rows().join("\n"))?;
        f.as_file().sync_all()?;
        f.persist(p).map_err(|e| e.error)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
