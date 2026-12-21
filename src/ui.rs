use crate::policy::Theme;
use tiny_skia::{Paint, PathBuilder, Pixmap, Stroke, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Volume,
    Brightness,
    Contrast,
}
impl Control {
    pub fn label(self) -> &'static str {
        match self {
            Self::Volume => "Volume",
            Self::Brightness => "Brightness",
            Self::Contrast => "Contrast",
        }
    }
}
#[derive(Clone, Copy)]
pub struct Palette {
    pub panel: [u8; 4],
    pub text: [u8; 4],
    pub muted: [u8; 4],
    pub track: [u8; 4],
    pub accent: [u8; 4],
}
impl Palette {
    pub fn new(theme: Theme) -> Self {
        let _ = theme;
        Self {
            panel: [20, 22, 27, 255],
            text: [239, 241, 246, 255],
            muted: [167, 175, 190, 255],
            track: [36, 40, 49, 255],
            accent: [150, 184, 255, 255],
        }
    }
}
fn paint(c: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p.anti_alias = true;
    p
}
fn logical_width(p: &Pixmap) -> f32 {
    if p.width() * 110 == p.height() * 136 {
        return 136.;
    }
    if p.width() == 10 * p.height() {
        return 640.;
    }
    if p.width() * 456 == p.height() * 400 {
        return 400.;
    }
    if p.width() * 36 == p.height() * 240 {
        return 240.;
    }
    if p.width() as f32 / p.height() as f32 == 6.0 {
        return 240.;
    }
    if p.width() as f32 / p.height() as f32 > 2.0 {
        320.
    } else {
        640.
    }
}
fn raster_scale(p: &Pixmap) -> f32 {
    p.width() as f32 / logical_width(p)
}
fn round(p: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: [u8; 4]) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(x + w - r, y);
    b.quad_to(x + w, y, x + w, y + r);
    b.line_to(x + w, y + h - r);
    b.quad_to(x + w, y + h, x + w - r, y + h);
    b.line_to(x + r, y + h);
    b.quad_to(x, y + h, x, y + h - r);
    b.line_to(x, y + r);
    b.quad_to(x, y, x + r, y);
    b.close();
    let scale = raster_scale(p);
    p.fill_path(
        &b.finish().unwrap(),
        &paint(c),
        tiny_skia::FillRule::Winding,
        Transform::from_scale(scale, scale),
        None,
    );
}
fn icon(p: &mut Pixmap, kind: Control, c: [u8; 4], x: f32, y: f32) {
    let mut b = PathBuilder::new();
    match kind {
        Control::Volume => {
            b.move_to(24., 39.);
            b.line_to(29., 39.);
            b.line_to(36., 33.);
            b.line_to(36., 55.);
            b.line_to(29., 49.);
            b.line_to(24., 49.);
            b.close();
            b.move_to(40., 38.);
            b.quad_to(47., 44., 40., 50.);
            b.move_to(44., 34.);
            b.quad_to(55., 44., 44., 54.);
        }
        Control::Brightness => {
            b.push_circle(38., 44., 6.);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                b.move_to(38. + 9. * a.cos(), 44. + 9. * a.sin());
                b.line_to(38. + 13. * a.cos(), 44. + 13. * a.sin());
            }
        }
        Control::Contrast => {
            b.push_circle(38., 44., 11.);
            b.move_to(38., 33.);
            b.line_to(38., 55.);
            b.move_to(42., 36.);
            b.line_to(42., 52.);
            b.move_to(46., 40.);
            b.line_to(46., 48.);
        }
    }
    let scale = raster_scale(p);
    p.stroke_path(
        &b.finish().unwrap(),
        &paint(c),
        &Stroke {
            width: 2.,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        },
        Transform::from_scale(scale, scale)
            .pre_translate(x, y)
            .pre_scale(0.67, 0.67)
            .pre_translate(-38., -44.),
        None,
    );
}
pub fn font() -> Option<fontdue::Font> {
    [
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]
    .iter()
    .find_map(|path| {
        fontdue::Font::from_bytes(std::fs::read(path).ok()?, fontdue::FontSettings::default()).ok()
    })
}
// Reuse grayscale glyphs across redraws. Bound the cache for large character sets.
fn glyph(font: &fontdue::Font, ch: char, size: f32) -> (fontdue::Metrics, std::rc::Rc<[u8]>) {
    use std::{cell::RefCell, collections::HashMap, rc::Rc};
    type Glyphs = HashMap<(usize, char, u32), (fontdue::Metrics, Rc<[u8]>)>;
    thread_local! {static CACHE:RefCell<Glyphs>=RefCell::new(HashMap::new());}
    CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        let key = (font.file_hash(), ch, size.to_bits());
        if let Some(g) = map.get(&key) {
            return g.clone();
        }
        let (m, mask) = font.rasterize(ch, size);
        let g = (m, Rc::<[u8]>::from(mask));
        if map.len() >= 768 {
            map.clear();
        }
        if g.1.len() <= 4096 {
            map.insert(key, g.clone());
        }
        g
    })
}
fn text(
    p: &mut Pixmap,
    font: &fontdue::Font,
    s: &str,
    x: i32,
    baseline: i32,
    size: f32,
    c: [u8; 4],
) {
    let scale = raster_scale(p);
    let baseline = (baseline as f32 * scale).round() as i32;
    let size = size * scale;
    let mut pen = x as f32 * scale;
    let width = p.width() as i32;
    let height = p.height() as i32;
    for ch in s.chars() {
        if pen >= width as f32 {
            break;
        }
        let (m, mask) = glyph(font, ch, size);
        for y in 0..m.height {
            for x in 0..m.width {
                let px = pen.round() as i32 + m.xmin + x as i32;
                let py = baseline - m.ymin - m.height as i32 + y as i32;
                if px < 0 || py < 0 || px >= width || py >= height {
                    continue;
                }
                let a = mask[y * m.width + x] as u32;
                let i = ((py * width + px) * 4) as usize;
                let d = &mut p.data_mut()[i..i + 4];
                for k in 0..3 {
                    d[k] = ((c[k] as u32 * a + d[k] as u32 * (255 - a)) / 255) as u8;
                }
                d[3] = (a + d[3] as u32 * (255 - a) / 255) as u8;
            }
        }
        pen += m.advance_width;
    }
}
pub fn slider(
    theme: Theme,
    kind: Control,
    value: u8,
    font: Option<&fontdue::Font>,
    scale: u32,
) -> Pixmap {
    let mut p = Pixmap::new(240 * scale, 36 * scale).unwrap();
    let c = Palette::new(theme);
    let max = if kind == Control::Volume { 200 } else { 100 };
    round(&mut p, 0., 0., 240., 36., 8., [55, 59, 68, 255]);
    round(&mut p, 1., 1., 238., 34., 7., c.panel);
    icon(&mut p, kind, c.text, 23., 18.);
    round(&mut p, 50., 14., 142., 8., 4., c.track);
    if value != 255 {
        round(
            &mut p,
            50.,
            14.,
            142. * value.min(max) as f32 / max as f32,
            8.,
            4.,
            c.accent,
        );
    }
    if let Some(f) = font {
        let label = if value == 255 {
            "…".into()
        } else {
            format!("{value}%")
        };
        text(&mut p, f, &label, 199, 23, 12., c.text);
    }
    p
}
pub fn menu(
    theme: Theme,
    query: &str,
    items: &[&str],
    selected: usize,
    font: &fontdue::Font,
    scale: u32,
) -> Pixmap {
    let mut p = Pixmap::new(640 * scale, 456 * scale).unwrap();
    let c = Palette::new(theme);
    let tile = [43, 47, 57, 255];
    let active = [49, 71, 107, 255];
    let height = if query.starts_with("Log off?") {
        122.
    } else {
        456.
    };
    round(&mut p, 0., 0., 640., height, 18., [65, 70, 83, 255]);
    round(&mut p, 1., 1., 638., height - 2., 17., c.panel);
    let wifi = query.starts_with("Wi-Fi");
    let wireless = wifi || query.starts_with("Bluetooth");
    let clipboard = query.starts_with("Clipboard history");
    let notices = query.starts_with("Notifications");
    let logout = query.starts_with("Log off?");
    let timer = query.starts_with("Timer:");
    let label = if wifi {
        "Wi-Fi"
    } else if wireless {
        "Bluetooth"
    } else if clipboard {
        "Clipboard"
    } else if notices {
        "Notifications"
    } else if timer {
        "Timers"
    } else {
        "Log off"
    };
    symbol(&mut p, "back", 22., 31., c.accent);
    text(&mut p, font, label, 41, 36, 16., c.text);
    if logout {
        text(
            &mut p,
            font,
            "Close all windows and end this session?",
            185,
            36,
            16.,
            c.text,
        );
        for (x, label, bg) in [(12, "Cancel", tile), (326, "Log off", [143, 54, 62, 255])] {
            round(&mut p, x as f32, 68., 302., 41., 12., bg);
            text(&mut p, font, label, x + 123, 94, 16., c.text);
        }
        return p;
    }
    let prompt = if timer {
        "Minutes, MM:SS or @HH:MM"
    } else if wireless {
        query.split_once(" · ").map_or("", |v| v.1)
    } else {
        query
            .split_once(if clipboard { ": " } else { " • " })
            .map_or("", |v| v.1)
    };
    let pass = wireless && (prompt.starts_with("Password") || prompt.starts_with("PIN"));
    round(&mut p, 162., 12., 466., 38., 12., tile);
    text(
        &mut p,
        font,
        if prompt.is_empty() {
            "Search history"
        } else {
            prompt
        },
        177,
        36,
        15.,
        c.muted,
    );
    if pass {
        round(&mut p, 540., 12., 88., 38., 12., active);
        text(&mut p, font, "Connect", 552, 36, 14., c.text);
    }
    for (i, item) in items.iter().take(10).enumerate() {
        let y = 67 + i as i32 * 35;
        let on = i == selected;
        if on {
            round(&mut p, 12., y as f32, 616., 33., 9., active);
        }
        let x = if clipboard || wireless { 54 } else { 24 };
        if wireless {
            symbol(&mut p, label, 32., y as f32 + 16., c.accent);
        }
        let mut width = 0.;
        let max = if notices {
            550.
        } else if timer {
            470.
        } else {
            555.
        };
        let mut line = String::new();
        for ch in item.chars() {
            width += font.metrics(ch, 15.).advance_width;
            if width > max {
                line.push('…');
                break;
            }
            line.push(if ch.is_control() { ' ' } else { ch });
        }
        text(&mut p, font, &line, x, y + 22, 15., c.text);
        if notices {
            text(&mut p, font, "×", 597, y + 23, 20., c.muted);
        }
        if timer && i == 0 {
            round(&mut p, 512., y as f32 + 1., 110., 31., 9., tile);
            text(&mut p, font, "Start", 549, y + 22, 15., c.accent);
        }
    }
    if items.is_empty() {
        let empty = if wireless {
            "No devices found"
        } else if !prompt.is_empty() {
            "No matches"
        } else if clipboard {
            "Clipboard empty"
        } else {
            "No notifications"
        };
        text(&mut p, font, empty, 24, 94, 15., c.muted);
    }
    if wireless && !pass {
        for (x, w, label) in [
            (12, 132, "Scan"),
            (150, 134, "Turn on"),
            (290, 134, "Turn off"),
            (430, 198, "Disconnect"),
        ] {
            if !wifi && x == 430 {
                continue;
            }
            round(&mut p, x as f32, 420., w as f32, 30., 10., tile);
            text(&mut p, font, label, x + 16, 440, 14., c.text);
        }
    } else {
        let hint = if notices {
            "Click × to dismiss"
        } else if timer {
            "Enter to start    Delete to cancel the next timer"
        } else if pass {
            "Enter to connect"
        } else {
            "Click an item to copy"
        };
        text(&mut p, font, hint, 20, 441, 13., c.muted);
        text(&mut p, font, "Esc   Back", 541, 441, 13., c.accent);
    }
    p
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sliders_have_distinct_icons_and_themes() {
        let a = slider(Theme::Light, Control::Volume, 50, None, 1);
        let b = slider(Theme::Light, Control::Brightness, 50, None, 1);
        let c = slider(Theme::Dark, Control::Volume, 50, None, 1);
        assert_ne!(a.data(), b.data());
        assert_eq!(a.data(), c.data());
        assert_eq!(a.width(), 240);
        assert_eq!(a.height(), 36);
        assert_eq!(
            slider(Theme::Light, Control::Volume, 50, None, 2).width(),
            480
        );
    }
}

pub fn notice(theme: Theme, title: &str, body: &str, font: &fontdue::Font, scale: u32) -> Pixmap {
    let mut p = Pixmap::new(320 * scale, 64 * scale).unwrap();
    let c = Palette::new(theme);
    round(&mut p, 0., 0., 320., 64., 8., c.panel);
    round(&mut p, 8., 10., 3., 44., 1.5, c.accent);
    text(
        &mut p,
        font,
        &title.chars().take(35).collect::<String>(),
        19,
        25,
        16.,
        c.text,
    );
    text(
        &mut p,
        font,
        &body.chars().take(42).collect::<String>(),
        19,
        45,
        13.,
        c.muted,
    );
    p
}

pub fn capture_label(font: &fontdue::Font, w: u32, h: u32, scale: u32) -> Pixmap {
    let mut p = Pixmap::new(240 * scale, 40 * scale).unwrap();
    round(&mut p, 0., 0., 240., 40., 7., [25, 27, 33, 255]);
    text(
        &mut p,
        font,
        &format!("{w} × {h} px"),
        12,
        17,
        14.,
        [229, 233, 240, 255],
    );
    text(
        &mut p,
        font,
        "Enter: capture   Esc: cancel",
        12,
        32,
        12.,
        [145, 153, 170, 255],
    );
    p
}

pub fn lock_panel(
    font: &fontdue::Font,
    count: usize,
    pending: bool,
    failed: bool,
    scale: u32,
    clock: &str,
) -> Pixmap {
    let mut p = Pixmap::new(640 * scale, 456 * scale).unwrap();
    let white = [247, 249, 255, 255];
    let subtle = [201, 211, 230, 255];
    let (date, time) = clock.rsplit_once("  ").unwrap_or(("", clock));
    let centered = |p: &mut Pixmap, label: &str, y: i32, px: f32, color| {
        let width: f32 = label
            .chars()
            .map(|ch| font.metrics(ch, px).advance_width)
            .sum();
        text(
            p,
            font,
            label,
            (320. - width / 2.).round() as i32,
            y,
            px,
            color,
        );
    };
    symbol(&mut p, "Lock session", 320., 39., white);
    centered(&mut p, time, 171, 116., white);
    centered(&mut p, date, 216, 21., subtle);
    let border = if failed {
        [245, 135, 132, 255]
    } else {
        [183, 202, 236, 128]
    };
    round(&mut p, 165., 284., 310., 48., 24., border);
    round(&mut p, 166., 285., 308., 46., 23., [24, 30, 44, 247]);
    if pending {
        centered(&mut p, "Unlocking…", 314, 16., white);
    } else if count == 0 {
        centered(&mut p, "Enter password", 314, 16., subtle);
    } else {
        let n = count.min(18);
        for i in 0..n {
            let x = 320. + (i as f32 - (n - 1) as f32 / 2.) * 12.;
            round(&mut p, x - 3., 305., 6., 6., 3., white);
        }
    }
    if failed {
        centered(
            &mut p,
            "Incorrect password. Try again.",
            362,
            14.,
            [255, 176, 173, 255],
        );
    } else if count > 0 {
        centered(&mut p, "Press Enter to unlock", 362, 14., subtle);
    }
    p
}

/// Compact settings panel with separate labels, values and controls.
pub const SETTINGS_PAGES: [usize; 4] = [0, 7, 15, 21];
pub fn settings_page(i: usize) -> usize {
    match i {
        0..=6 => 0,
        7..=14 => 1,
        _ => 2,
    }
}
pub fn settings_hit(x: f64, y: f64, selected: usize) -> Option<(usize, i32)> {
    if (264.0..630.).contains(&x) && (9.0..41.).contains(&y) {
        return Some((SETTINGS_PAGES[((x - 264.) / 122.) as usize], 0));
    }
    if !(12.0..628.).contains(&x) || y < 58. {
        return None;
    }
    let page = settings_page(selected);
    let row = SETTINGS_PAGES[page] + ((y - 58.) / 45.) as usize;
    if row >= SETTINGS_PAGES[page + 1] {
        return None;
    }
    Some((
        row,
        if (4..=6).contains(&row) {
            1
        } else if x >= 580. {
            1
        } else if x >= 532. {
            -1
        } else {
            0
        },
    ))
}
#[test]
fn page_hits() {
    for i in 0..21 {
        let y = 78. + 45. * (i - SETTINGS_PAGES[settings_page(i)]) as f64;
        assert_eq!(settings_hit(600., y, i), Some((i, 1)));
    }
    assert_eq!(settings_hit(540., 23., 0), Some((15, 0)));
    assert_eq!(settings_hit(100., 407., 0), None);
}
pub fn settings(rows: &[String], selected: usize, font: &fontdue::Font, scale: u32) -> Pixmap {
    let mut p = Pixmap::new(640 * scale, 456 * scale).unwrap();
    let bg = [23, 25, 30, 255];
    let fg = [231, 234, 240, 255];
    let muted = [151, 160, 176, 255];
    let accent = [132, 169, 255, 255];
    let border = [53, 59, 70, 255];
    round(&mut p, 0., 0., 640., 456., 18., border);
    round(&mut p, 1., 1., 638., 454., 17., bg);
    symbol(&mut p, "back", 22., 25., accent);
    text(&mut p, font, "Apps", 38, 30, 15., accent);
    text(&mut p, font, "Settings", 104, 30, 20., fg);
    let page = settings_page(selected);
    for (i, label) in ["Input", "System", "Advanced"].iter().enumerate() {
        let x = 264 + i as i32 * 122;
        if i == page {
            round(&mut p, x as f32, 9., 116., 32., 16., [53, 76, 115, 255]);
        }
        let width: f32 = label
            .chars()
            .map(|c| font.metrics(c, 14.).advance_width)
            .sum();
        text(
            &mut p,
            font,
            label,
            x + 58 - (width / 2.) as i32,
            30,
            14.,
            if i == page { fg } else { muted },
        );
    }
    let offset = SETTINGS_PAGES[page];
    let end = SETTINGS_PAGES[page + 1].min(rows.len());
    for (i, row) in rows.iter().enumerate().take(end).skip(offset) {
        let i = i - offset;
        let (key, value) = row.split_once(" = ").unwrap_or((row, ""));
        let label = match key {
            "mouse_sensitivity" => "Mouse sensitivity",
            "touchpad_sensitivity" => "Touchpad sensitivity",
            "mouse_scroll_multiplier" => "Mouse scroll speed",
            "touchpad_scroll_multiplier" => "Touchpad scroll speed",
            "natural_scroll" => "Natural scrolling",
            "drag_lock" => "Touchpad drag lock",
            "disable_while_typing" => "Disable touchpad while typing",
            "repeat_rate" => "Keyboard repeat rate",
            "repeat_delay" => "Keyboard repeat delay",
            "idle_lock_seconds" => "Automatic lock",
            "cursor_hide_seconds" => "Hide idle cursor",
            "osd_seconds" => "Indicator duration",
            "brightness_step" => "Brightness step",
            "contrast_step" => "Contrast step",
            "volume_step" => "Volume step",
            "click_count" => "Auto-click count",
            "click_delay_ms" => "Auto-click interval",
            "swipe_threshold" => "Swipe threshold",
            "display_mode" => "Resolution / refresh rate",
            "display_scale" => "Display scale",
            "display_confirm" => "Keep display changes",
            _ => key,
        };
        let y = 58 + i as i32 * 45;
        let active = i + offset == selected;
        round(
            &mut p,
            12.,
            y as f32,
            616.,
            42.,
            9.,
            if active {
                [42, 59, 85, 255]
            } else {
                [36, 39, 47, 255]
            },
        );
        let y = y + 5;
        text(
            &mut p,
            font,
            label,
            26,
            y + 22,
            15.,
            if active { accent } else { fg },
        );
        if value == "true" || value == "false" {
            let on = value == "true";
            round(
                &mut p,
                550.,
                y as f32 + 7.,
                48.,
                20.,
                10.,
                if on { accent } else { border },
            );
            round(
                &mut p,
                if on { 580. } else { 553. },
                y as f32 + 10.,
                14.,
                14.,
                7.,
                if on { bg } else { muted },
            );
            text(
                &mut p,
                font,
                if on { "On" } else { "Off" },
                478,
                y + 22,
                14.,
                muted,
            );
        } else {
            let unit = match key {
                "repeat_rate" => " Hz",
                "repeat_delay" | "click_delay_ms" => " ms",
                "idle_lock_seconds" | "cursor_hide_seconds" | "osd_seconds" => " s",
                "brightness_step" | "contrast_step" | "volume_step" => "%",
                _ => "",
            };
            let value =
                if value == "0" && (key == "idle_lock_seconds" || key == "cursor_hide_seconds") {
                    "Off".to_string()
                } else {
                    format!("{value}{unit}")
                };
            text(
                &mut p,
                font,
                &value,
                512 - value
                    .chars()
                    .map(|c| font.metrics(c, 15.).advance_width)
                    .sum::<f32>()
                    .ceil() as i32,
                y + 22,
                15.,
                fg,
            );
            for (x, s) in [(532., "less"), (580., "add")] {
                round(&mut p, x, y as f32 + 3., 42., 27., 4., [48, 54, 66, 255]);
                symbol(&mut p, s, x + 21., y as f32 + 16., fg);
            }
        }
    }
    round(&mut p, 20., 423., 600., 1., 0., border);
    text(
        &mut p,
        font,
        "Up / Down  Select     Left / Right  Adjust     Esc  Apps",
        20,
        444,
        13.,
        muted,
    );
    text(
        &mut p,
        font,
        if rows.iter().any(|r| r.starts_with("display_confirm")) {
            "Confirm display"
        } else {
            "Auto-save"
        },
        500,
        444,
        13.,
        accent,
    );
    p
}

// Local 20px paths keep controls independent of font and icon theme coverage.
fn symbol(p: &mut Pixmap, id: &str, x: f32, y: f32, c: [u8; 4]) {
    let mut b = PathBuilder::new();
    let paths: &[&[(i8, i8)]] = match id {
        "Wi-Fi" => {
            b.move_to(1., 7.);
            b.quad_to(10., -1., 19., 7.);
            b.move_to(4., 10.);
            b.quad_to(10., 5., 16., 10.);
            b.move_to(7., 13.);
            b.quad_to(10., 10., 13., 13.);
            b.push_circle(10., 16., 0.7);
            &[]
        }
        "Bluetooth" => &[&[(5, 5), (15, 15), (10, 19), (10, 1), (15, 5), (5, 15)]],
        "Settings" => {
            for (a, d) in [(6., 4.), (14., 10.), (8., 16.)] {
                b.push_circle(a, d, 2.);
                b.move_to(2., d);
                b.line_to(a - 2., d);
                b.move_to(a + 2., d);
                b.line_to(18., d);
            }
            &[]
        }
        "Clipboard history" => &[
            &[(6, 4), (3, 4), (3, 18), (17, 18), (17, 4), (14, 4)],
            &[(7, 2), (13, 2), (13, 6), (7, 6), (7, 2)],
            &[(7, 10), (13, 10)],
            &[(7, 14), (11, 14)],
        ],
        "Notification history" => {
            b.move_to(2., 15.);
            b.cubic_to(7., 12., 0., 3., 10., 3.);
            b.cubic_to(20., 3., 13., 12., 18., 15.);
            b.close();
            &[&[(9, 18), (11, 18)], &[(10, 1), (10, 3)]]
        }
        "Clock & timers" => {
            b.push_circle(10., 10., 8.);
            &[&[(10, 5), (10, 10), (14, 12)]]
        }
        "Lock session" => {
            b.move_to(6., 8.);
            b.cubic_to(6., 0., 14., 0., 14., 8.);
            &[
                &[(3, 8), (17, 8), (17, 18), (3, 18), (3, 8)],
                &[(10, 12), (10, 14)],
            ]
        }
        "Log off" => &[
            &[(9, 2), (3, 2), (3, 18), (9, 18)],
            &[(8, 10), (18, 10)],
            &[(14, 6), (18, 10), (14, 14)],
        ],
        "search" => {
            b.push_circle(8., 8., 6.);
            &[&[(13, 13), (18, 18)]]
        }
        "back" => &[&[(13, 4), (7, 10), (13, 16)]],
        "next" => &[&[(7, 4), (13, 10), (7, 16)]],
        "play" => &[&[(5, 3), (16, 10), (5, 17), (5, 3)]],
        "pause" => &[&[(7, 4), (7, 16)], &[(13, 4), (13, 16)]],
        "add" => &[&[(5, 10), (15, 10)], &[(10, 5), (10, 15)]],
        "less" => &[&[(5, 10), (15, 10)]],
        _ => &[
            &[(3, 3), (17, 3), (17, 17), (3, 17), (3, 3)],
            &[(6, 7), (9, 10), (6, 13)],
            &[(11, 13), (14, 13)],
        ],
    };
    for path in paths {
        for (i, &(a, d)) in path.iter().enumerate() {
            if i == 0 {
                b.move_to(a as f32, d as f32)
            } else {
                b.line_to(a as f32, d as f32)
            }
        }
    }
    let r = raster_scale(p);
    p.stroke_path(
        &b.finish().unwrap(),
        &paint(c),
        &Stroke {
            width: 1.65,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        },
        Transform::from_scale(r, r).pre_translate(x - 10., y - 10.),
        None,
    );
}
pub fn control_row(i: usize) -> usize {
    match i {
        0..=2 => 44 + 38 * i,
        3..=10 => 166 + (i - 3) / 2 * 51,
        _ => 374,
    }
}
pub fn tile_x(i: usize) -> usize {
    12 + 191 * ((i - 3) % 2)
}
pub fn quick_panel(
    rows: &[&str],
    battery: &str,
    values: [Option<u8>; 3],
    selected: usize,
    font: &fontdue::Font,
    scale: u32,
    media: Option<(&str, &str, bool, i64, i64, Option<&Pixmap>)>,
) -> Pixmap {
    let mut p = Pixmap::new(400 * scale, 456 * scale).unwrap();
    let c = Palette::new(Theme::Dark);
    round(&mut p, 0., 0., 400., 456., 18., [55, 59, 68, 255]);
    round(&mut p, 1., 1., 398., 454., 17., c.panel);
    text(&mut p, font, "Controls", 16, 27, 18., c.text);
    text(&mut p, font, battery, 110, 26, 12., c.muted);
    for (i, label) in rows.iter().enumerate() {
        let y = control_row(i) as f32;
        if i < 3 {
            let kind = [Control::Brightness, Control::Contrast, Control::Volume][i];
            icon(&mut p, kind, c.text, 30., y + 19.);
            let v = values[i];
            let frac = v.unwrap_or(0) as f32 / if i == 2 { 200. } else { 100. };
            round(&mut p, 52., y + 15., 174., 8., 4., [66, 70, 81, 255]);
            if v.is_some() {
                round(&mut p, 52., y + 15., 174. * frac, 8., 4., c.accent);
                round(&mut p, 45. + 174. * frac, y + 12., 14., 14., 7., c.text);
            }
            text(
                &mut p,
                font,
                &v.map(|v| format!("{v}%")).unwrap_or_else(|| "...".into()),
                242,
                y as i32 + 5 + 19,
                14.,
                c.text,
            );
            for (x, name) in [(316., "less"), (364., "add")] {
                round(&mut p, x - 17., y + 4., 34., 30., 15., [48, 51, 60, 255]);
                symbol(&mut p, name, x, y + 19., c.text);
            }
        } else if i < 11 {
            let x = tile_x(i) as f32;
            let active = i == selected;
            round(
                &mut p,
                x,
                y,
                185.,
                45.,
                22.5,
                if active {
                    [56, 84, 130, 255]
                } else {
                    [44, 47, 56, 255]
                },
            );
            let color = if i == 10 {
                [255, 158, 154, 255]
            } else {
                c.text
            };
            symbol(&mut p, label, x + 23., y + 22., color);
            let name = match i {
                6 => "Clipboard",
                7 => "Notifications",
                8 => "Timers",
                9 => "Lock",
                _ => label,
            };
            text(&mut p, font, name, x as i32 + 43, y as i32 + 27, 14., color);
        } else {
            round(&mut p, 16., 371., 368., 1., 0., c.track);
            text(&mut p, font, "Media", 21, 393, 14., c.muted);
        }
    }
    if let Some((title, artist, playing, position, duration, art)) = media {
        let title: String = title.chars().take(30).collect();
        let artist: String = artist.chars().take(22).collect();
        let x = if let Some(art) = art {
            let f = 32. * scale as f32 / art.width().max(art.height()) as f32;
            p.draw_pixmap(
                (24 * scale) as i32,
                (401 * scale) as i32,
                art.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                Transform::from_scale(f, f),
                None,
            );
            84
        } else {
            24
        };
        text(&mut p, font, &title, x, 414, 15., c.text);
        text(&mut p, font, &artist, x, 431, 13., c.muted);
        if duration > 0 {
            let ratio = (position as f64 / duration as f64).clamp(0., 1.) as f32;
            round(&mut p, 24., 440., 352., 5., 2., c.track);
            round(&mut p, 24., 440., 352. * ratio, 5., 2., c.accent);
            let fmt = |v: i64| format!("{}:{:02}", v.max(0) / 60000000, v.max(0) / 1000000 % 60);
            text(&mut p, font, &fmt(position), 278, 430, 12., c.muted);
            text(&mut p, font, &fmt(duration), 330, 430, 12., c.muted);
        }
        for (x, id) in [
            (309., "back"),
            (346., if playing { "pause" } else { "play" }),
            (374., "next"),
        ] {
            symbol(&mut p, id, x, 387., c.text);
        }
    } else {
        text(&mut p, font, "No active media", 24, 414, 14., c.muted);
    }
    p
}

pub fn cached_thumbnail(bytes: &[u8], size: u32) -> Option<Pixmap> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    size.hash(&mut h);
    let key = h.finish();
    thread_local! {static CACHE:std::cell::RefCell<std::collections::VecDeque<(u64,Option<Pixmap>)>>=const{std::cell::RefCell::new(std::collections::VecDeque::new())};}
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(i) = c.iter().position(|(k, _)| *k == key) {
            let entry = c.remove(i).unwrap();
            let result = entry.1.clone();
            c.push_front(entry);
            return result;
        }
        let result = thumbnail(bytes, size);
        c.push_front((key, result.clone()));
        c.truncate(32);
        result
    })
}
pub fn thumbnail(bytes: &[u8], size: u32) -> Option<Pixmap> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = decoder.read_info().ok()?;
    let len = r.output_buffer_size()?;
    if len > 64 * 1024 * 1024 {
        return None;
    }
    let mut data = vec![0; len];
    let info = r.next_frame(&mut data).ok()?;
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        _ => return None,
    };
    let mut p = Pixmap::new(info.width, info.height)?;
    for (src, dst) in data[..info.buffer_size()]
        .chunks_exact(channels)
        .zip(p.data_mut().chunks_exact_mut(4))
    {
        let (r, g, b, a) = match channels {
            4 => (src[0], src[1], src[2], src[3]),
            3 => (src[0], src[1], src[2], 255),
            2 => (src[0], src[0], src[0], src[1]),
            _ => (src[0], src[0], src[0], 255),
        };
        for (i, v) in [r, g, b].into_iter().enumerate() {
            dst[i] = (v as u16 * a as u16 / 255) as u8;
        }
        dst[3] = a;
    }
    let mut out = Pixmap::new(size, size)?;
    let scale = (size as f32 / p.width() as f32).min(size as f32 / p.height() as f32);
    out.draw_pixmap(
        0,
        0,
        p.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        Transform::from_scale(scale, scale),
        None,
    );
    Some(out)
}
pub fn menu_icons(p: &mut Pixmap, icons: &[Option<Pixmap>], scale: u32) {
    for (i, icon) in icons.iter().take(10).enumerate() {
        if let Some(icon) = icon {
            p.draw_pixmap(
                (18 * scale) as i32,
                ((70 + i as u32 * 35) * scale) as i32,
                icon.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
    }
}

pub fn app_search(query: &str, count: usize, font: &fontdue::Font, scale: u32) -> Pixmap {
    let mut p = Pixmap::new(640 * scale, 64 * scale).unwrap();
    let c = Palette::new(Theme::Dark);
    round(&mut p, 2., 7., 636., 50., 25., [44, 47, 56, 245]);
    symbol(&mut p, "search", 29., 32., c.muted);
    let q = if query.is_empty() {
        "Search apps and commands".to_string()
    } else {
        query
            .chars()
            .rev()
            .take(42)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    };
    text(
        &mut p,
        font,
        &q,
        52,
        38,
        17.,
        if query.is_empty() { c.muted } else { c.text },
    );
    text(&mut p, font, &count.to_string(), 577, 37, 14., c.muted);
    p
}
pub fn app_cell(
    name: &str,
    icon: Option<&Pixmap>,
    selected: bool,
    font: &fontdue::Font,
    scale: u32,
) -> Pixmap {
    let mut p = Pixmap::new(136 * scale, 110 * scale).unwrap();
    let c = Palette::new(Theme::Dark);
    if selected {
        round(&mut p, 3., 1., 130., 107., 18., [99, 145, 226, 100]);
    }
    if let Some(icon) = icon {
        let f = 56. * scale as f32 / icon.width() as f32;
        p.draw_pixmap(
            (40 * scale) as i32,
            (11 * scale) as i32,
            icon.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            Transform::from_scale(f, f),
            None,
        );
    } else {
        round(&mut p, 42., 13., 52., 52., 14., [64, 77, 103, 255]);
        symbol(&mut p, "app", 68., 39., c.text);
    }
    let mut lines = [String::new(), String::new()];
    let mut row = 0;
    let measure = |s: &str| {
        s.chars()
            .map(|ch| font.metrics(ch, 13.).advance_width)
            .sum::<f32>()
    };
    for word in name.split_whitespace() {
        if row == 0 && !lines[0].is_empty() && measure(&lines[0]) + measure(word) > 115. {
            row = 1;
        }
        if !lines[row].is_empty() {
            lines[row].push(' ');
        }
        lines[row].push_str(word);
    }
    for (i, label) in lines.iter_mut().enumerate() {
        if measure(label) > 123. {
            while measure(label) > 108. {
                label.pop();
            }
            label.push('…');
        }
        let x = (68. - measure(label) * 0.5).round() as i32;
        text(&mut p, font, label, x, 85 + i as i32 * 16, 13., c.text);
    }
    p
}
