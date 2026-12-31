#[cfg(all(test, feature = "qt-menu"))]
mod qt_tests;
mod widgets;
mod shared;
pub use shared::{PANEL_HEIGHT,SPEAKER_BUTTON_X,MIC_BUTTON_X,control_row,tile_x,audio_button_rect,audio_button_contains,quick_slider_geometry,quick_slider_y,quick_slider_hit};
use shared::CROSS_PATHS;
use crate::policy::Theme;
use std::borrow::Cow;
use tiny_skia::{Paint, PathBuilder, Pixmap, Stroke, Transform};
use widgets::card as surface;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Volume,
    Brightness,
    Contrast,
    Microphone,
}
impl Control {
    pub fn label(self) -> &'static str {
        match self {
            Self::Volume => "Volume",
            Self::Brightness => "Brightness",
            Self::Contrast => "Contrast",
            Self::Microphone => "Default microphone",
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
    pub roles: crate::theme::SystemTheme,
}
impl Palette {
    pub fn new(theme: Theme) -> Self {
        let roles=crate::theme::for_mode(theme);
        Self {
            panel: roles.tinted(roles.window,199),
            text: roles.text,
            muted: roles.muted,
            track: roles.button,
            accent: roles.accent,
            roles,
        }
    }
}
#[inline]
fn role(f:impl FnOnce(crate::theme::SystemTheme)->[u8;4])->[u8;4]{f(crate::theme::snapshot())}
fn paint(c: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p.anti_alias = true;
    p
}
fn logical_width(p: &Pixmap) -> f32 {
    if p.width() == 8 * p.height() {
        return 320.;
    }
    if p.width() % 400 == 0 {
        return 400.;
    }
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
// Resizable panels have no fixed aspect ratio from which to infer scale.
thread_local! {
 static PANEL_SCALE: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}
fn raster_scale(p: &Pixmap) -> f32 {
    PANEL_SCALE
        .get()
        .unwrap_or_else(|| p.width() as f32 / logical_width(p))
}
// Only drawer rasterization uses Qt. Shared helpers also paint the lock screen and OSD.
#[cfg(feature = "qt-menu")]
thread_local! { static IN_MENU: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[cfg(feature = "qt-menu")]
struct MenuPaint(bool);
#[cfg(feature = "qt-menu")]
impl MenuPaint {
    fn enter() -> Self { Self(IN_MENU.replace(true)) }
}
#[cfg(feature = "qt-menu")]
impl Drop for MenuPaint {
    fn drop(&mut self) { IN_MENU.set(self.0); }
}

fn draw_stroke(p: &mut Pixmap, path: tiny_skia::Path, color: [u8; 4], style: &Stroke, m: Transform) {
    #[cfg(feature = "qt-menu")]
    if IN_MENU.get() {
        return qt_menu::stroke(p, &path, m, style.width, color);
    }
    p.stroke_path(&path, &paint(color), style, m, None);
}

fn draw_image(p: &mut Pixmap, src: &Pixmap, m: Transform, quality: tiny_skia::FilterQuality) {
    #[cfg(feature = "qt-menu")]
    if IN_MENU.get() {
        return qt_menu::image(p, src, m);
    }
    p.draw_pixmap(0, 0, src.as_ref(), &tiny_skia::PixmapPaint { quality, ..Default::default() }, m, None);
}

fn round(p: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: [u8; 4]) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = r.min(w / 2.0).min(h / 2.0);
    #[cfg(feature = "qt-menu")]
    if IN_MENU.get() {
        return qt_menu::rect(p, [x, y, w, h], raster_scale(p), c);
    }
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
        Control::Microphone => {
            b.move_to(32.,35.);b.quad_to(32.,29.,38.,29.);b.quad_to(44.,29.,44.,35.);
            b.line_to(44.,43.);b.quad_to(44.,49.,38.,49.);b.quad_to(32.,49.,32.,43.);b.close();
            b.move_to(28.,42.);b.quad_to(28.,53.,38.,53.);b.quad_to(48.,53.,48.,42.);
            b.move_to(38.,53.);b.line_to(38.,59.);b.move_to(33.,59.);b.line_to(43.,59.);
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
    draw_stroke(p,
        b.finish().unwrap(),
        c,
        &Stroke {
            width: 2.,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        },
        Transform::from_scale(scale, scale)
            .pre_translate(x, y)
            .pre_scale(0.67, 0.67)
            .pre_translate(-38., -44.));
}
pub fn font() -> Option<fontdue::Font> {
    [
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]
    .iter()
    .find_map(|path| {
        fontdue::Font::from_bytes(
            std::fs::read(path).ok()?,
            fontdue::FontSettings {
                load_substitutions: false,
                ..Default::default()
            },
        )
        .ok()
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
    text_clipped(p,font,s,x,baseline,size,c,None);
}
fn text_clipped(
    p: &mut Pixmap, font: &fontdue::Font, s: &str, x: i32, baseline: i32,
    size: f32, c: [u8;4], clip: Option<(i32,i32,i32,i32)>,
) {
    let scale = raster_scale(p);
    let width = p.width() as i32;
    let height = p.height() as i32;
    let (clip_left,clip_top,clip_right,clip_bottom) = clip.map_or((0,0,width,height),|(left,top,right,bottom)|(
        ((left as f32*scale).ceil() as i32).clamp(0,width),
        ((top as f32*scale).ceil() as i32).clamp(0,height),
        ((right as f32*scale).floor() as i32).clamp(0,width),
        ((bottom as f32*scale).floor() as i32).clamp(0,height),
    ));
    let baseline = (baseline as f32 * scale).round() as i32;
    let size = size * scale;
    let mut pen = x as f32 * scale;
    for ch in s.chars() {
        if pen >= clip_right as f32 {
            break;
        }
        let (m, mask) = glyph(font, ch, size);
        for y in 0..m.height {
            for x in 0..m.width {
                let px = pen.round() as i32 + m.xmin + x as i32;
                let py = baseline - m.ymin - m.height as i32 + y as i32;
                if px < clip_left || py < clip_top || px >= clip_right || py >= clip_bottom {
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
fn volume_color(muted: bool, accent: [u8; 4]) -> [u8; 4] {
    if muted {
        role(|theme|theme.negative)
    } else {
        accent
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
    round(&mut p, 0., 0., 240., 36., 8., role(|theme|theme.tinted(theme.button,65)));
    round(&mut p, 1., 1., 238., 34., 7., c.panel);
    if kind==Control::Microphone{
        let color=if value==1{role(|theme|theme.negative)}else{c.text};
        icon(&mut p,kind,color,23.,18.);
        if let Some(f)=font{text(&mut p,f,match value{0=>"Default microphone on",1=>"Default microphone muted",_=>"Default microphone unknown"},50,23,11.,color);}
        return p;
    }
    icon(&mut p, kind, c.text, 23., 18.);
    widgets::slider(
        &mut p,
        [50., 18., 142.],
        (value != 255).then_some(value as f32 / max as f32),
        volume_color(kind==Control::Volume && value!=255 && crate::controls::muted(), c.accent),
    );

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
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let _scale = panel_scale(scale);
    let h = if query.starts_with("Clock:") {
        clock_height(items.len())
    } else {
        456
    };
    let mut p = Pixmap::new(640 * scale, h * scale).unwrap();
    if let Some(page) = query
        .strip_prefix("Clock:")
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n < 4)
    {
        if items.len() >= 4 {
            clock_face(&mut p, font, page, selected, items);
        }
        return p;
    }
    let c = Palette::new(theme);
    let tile = c.roles.button;
    let active = c.roles.selected();
    let height = if query.starts_with("Power:") {
        122.
    } else {
        456.
    };
    round(&mut p, 0., 0., 640., height, 18., c.roles.edge());
    round(&mut p, 1., 1., 638., height - 2., 17., c.roles.tinted(c.roles.chrome(),c.panel[3]));
    let wifi = query.starts_with("Wi-Fi");
    let wireless = wifi || query.starts_with("Bluetooth");
    let clipboard = query.starts_with("Clipboard history");
    let notices = query.starts_with("Notifications");
    let logout = query.starts_with("Power:");
    let label = if wifi {
        "Wi-Fi"
    } else if wireless {
        "Bluetooth"
    } else if clipboard {
        "Clipboard"
    } else if notices {
        "Notifications"
    } else {
        "Log off"
    };
    symbol(&mut p, "back", 22., 31., c.accent);
    text(&mut p, font, label, 41, 36, 16., c.text);
    if logout {
        let boot = query == "Power:boot";
        round(&mut p, 2., 2., 636., 58., 12., tile);
        text(
            &mut p,
            font,
            &short(font, items.first().copied().unwrap_or(""), 17., 470.),
            24,
            37,
            17.,
            c.text,
        );
        if boot {
            symbol(&mut p, "back", 548., 32., c.accent);
            symbol(&mut p, "chevron", 602., 32., c.accent);
        }
        for (x, label, bg) in [
            (12, "Cancel", tile),
            (
                326,
                if boot { "Set once" } else { "Confirm" },
                c.roles.mix(c.roles.window, c.roles.negative, 180),
            ),
        ] {
            round(&mut p, x as f32, 68., 302., 41., 12., bg);
            text(&mut p, font, label, x + 123, 94, 16., c.text);
        }
        return p;
    }
    let prompt = if wireless {
        query.split_once(" · ").map_or("", |v| v.1)
    } else {
        query
            .split_once(if clipboard { ": " } else { " • " })
            .map_or("", |v| v.1)
    };
    let pass = wireless && (prompt.starts_with("Password") || prompt.starts_with("PIN"));
    round(&mut p, 162., 12., 466., 38., 12., tile);
    let right = if pass { 530 } else { 614 };
    let prompt = if prompt.is_empty() { "Search history" } else {
        query_tail(font, prompt, 15., (right - 180) as f32)
    };
    text_clipped(&mut p, font, prompt, 177, 36, 15., c.muted, Some((174, 13, right, 49)));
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
        let max = if wireless && !wifi { 445. } else if notices { 550. } else { 555. };
        text(&mut p, font, &short(font, item, 15., max), x, y + 22, 15., c.text);
        if wireless && !wifi && !pass {
            let trust = if item.ends_with("  ·  Trusted") {
                "Untrust"
            } else {
                "Trust"
            };
            round(&mut p, 525., y as f32 + 2., 96., 29., 5., tile);
            text(&mut p, font, trust, 545, y + 21, 14., c.accent);
        }
        if notices {
            cross_icon(&mut p, 604., y as f32 + 16., 6., c.muted);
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
            (12, 132, if wifi { "Scan" } else { "Pair new" }),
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
            "Click the cross to dismiss"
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
        assert_ne!(a.data(), c.data());
        assert_eq!(a.width(), 240);
        assert_eq!(a.height(), 36);
        assert_eq!(
            slider(Theme::Light, Control::Volume, 50, None, 2).width(),
            480
        );
    }
}

pub const NOTICE_HEIGHT: i32 = 52;
pub const NOTICE_STEP: i32 = NOTICE_HEIGHT + 5;
fn notice_icon(p: &mut Pixmap, img: Option<&Pixmap>, x: f32, y: f32, scale: u32, c: &Palette) {
    if let Some(img) = img {
        let factor = 30. * scale as f32 / img.width().max(img.height()) as f32;
        let dx = (x + 15.) * scale as f32 - img.width() as f32 * factor / 2.;
        let dy = (y + 15.) * scale as f32 - img.height() as f32 * factor / 2.;
        draw_image(p, img, Transform::from_scale(factor, factor).post_translate(dx, dy), tiny_skia::FilterQuality::Bilinear);
    } else {
        symbol(p, "Notification history", x + 15., y + 15., c.accent);
    }
}
pub fn notice(
    theme: Theme,
    title: &str,
    body: &str,
    font: &fontdue::Font,
    scale: u32,
    img: Option<&Pixmap>,
) -> Pixmap {
    let _restore = panel_scale(scale);
    let mut p = Pixmap::new(320 * scale, NOTICE_HEIGHT as u32 * scale).unwrap();
    let c = Palette::new(theme);
    round(&mut p, 0., 0., 320., NOTICE_HEIGHT as f32, 10., c.panel);
    notice_icon(&mut p, img, 11., 11., scale, &c);
    notice_text(&mut p, font, title, body, 51, 0, 257., &c);
    p
}
fn notice_text(
    p: &mut Pixmap,
    font: &fontdue::Font,
    title: &str,
    body: &str,
    x: i32,
    y: i32,
    width: f32,
    c: &Palette,
) {
    let single = body.is_empty() || title.is_empty();
    let title = if title.is_empty() { body } else { title };
    text(
        p,
        font,
        &short(font, title, 14., width),
        x,
        y + if single { 31 } else { 21 },
        14.,
        c.text,
    );
    if !single {
        text(
            p,
            font,
            &short(font, body, 13., width),
            x,
            y + 39,
            13.,
            c.muted,
        );
    }
}

pub const CAPTURE_LABEL_WIDTH: i32 = 320;
pub fn capture_label_origin(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> (i32, i32) {
    (
        ((l + r) / 2 - CAPTURE_LABEL_WIDTH / 2).clamp(0, (w - CAPTURE_LABEL_WIDTH).max(0)),
        if b + 48 <= h { b + 8 } else { (t - 48).max(0) },
    )
}
pub fn capture_label_hit(x: f64, y: f64, origin: (i32, i32)) -> Option<bool> {
    let x = x - origin.0 as f64;
    let y = y - origin.1 as f64;
    if !(4. ..36.).contains(&y) {
        return None;
    }
    if (4. ..40.).contains(&x) {
        Some(true)
    } else if (280. ..316.).contains(&x) {
        Some(false)
    } else {
        None
    }
}
fn stroke_icon(p: &mut Pixmap, path: PathBuilder, color: [u8; 4]) {
    let scale = raster_scale(p);
    let stroke = Stroke {
        width: 2.5,
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..Default::default()
    };
    draw_stroke(p,
        path.finish().unwrap(),
        color,
        &stroke,
        Transform::from_scale(scale, scale));
}
fn cross_icon(p: &mut Pixmap, x: f32, y: f32, r: f32, color: [u8; 4]) {
    let mut path = PathBuilder::new();
    path.move_to(x - r, y - r);
    path.line_to(x + r, y + r);
    path.move_to(x + r, y - r);
    path.line_to(x - r, y + r);
    stroke_icon(p, path, color);
}
pub fn capture_label(font: &fontdue::Font, w: u32, h: u32, scale: u32) -> Pixmap {
    let mut p = Pixmap::new(CAPTURE_LABEL_WIDTH as u32 * scale, 40 * scale).unwrap();
    round(
        &mut p,
        0.,
        0.,
        CAPTURE_LABEL_WIDTH as f32,
        40.,
        7.,
        role(|theme|theme.window),
    );
    text(
        &mut p,
        font,
        &format!("{w} × {h} px"),
        52,
        17,
        14.,
        role(|theme|theme.text),
    );
    text(
        &mut p,
        font,
        "Enter: capture   Esc: cancel",
        52,
        32,
        12.,
        role(|theme|theme.muted),
    );
    round(&mut p, 4., 4., 36., 32., 5., role(|theme|theme.button));
    round(&mut p, 280., 4., 36., 32., 5., role(|theme|theme.button));
    let mut check = PathBuilder::new();
    check.move_to(14., 20.);
    check.line_to(20., 26.);
    check.line_to(30., 14.);
    stroke_icon(&mut p, check, role(|theme|theme.text));
    cross_icon(&mut p, 298., 20., 6., role(|theme|theme.negative));
    p
}

pub fn lock_panel(
    font: &fontdue::Font,
    count: usize,
    pending: bool,
    failed: bool,
    scale: u32,
    clock: &str,
    labels: &[String; 2],
) -> Pixmap {
    let mut p = Pixmap::new(640 * scale, 456 * scale).unwrap();
    let roles=crate::theme::snapshot();
    let white=if roles.mode==Theme::Dark{roles.text}else{roles.view};
    let subtle=roles.mix(white,roles.accent,35);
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
        roles.negative
    } else {
        roles.tinted(subtle,128)
    };
    round(&mut p, 165., 284., 310., 48., 24., border);
    round(&mut p, 166., 285., 308., 46., 23., roles.tinted(if roles.mode==Theme::Dark{roles.window}else{roles.text},247));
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
            roles.negative,
        );
    } else if count > 0 {
        centered(&mut p, "Press Enter to unlock", 362, 14., subtle);
    }
    for (i, label) in labels.iter().enumerate() {
        let mut line = String::new();
        let mut width = 0.;
        for ch in label.chars() {
            width += font.metrics(ch, 16.).advance_width;
            if width > 580. {
                line.push('…');
                break;
            }
            line.push(ch);
        }
        centered(&mut p, &line, 404 + 28 * i as i32, 16., subtle);
    }
    p
}

/// Compact settings panel with separate labels, values and controls.
pub fn slider_range(i: usize) -> (f64, f64, f64) {
    match i {
        0 | 1 => (-1., 1., 0.05),
        2 | 3 => (0.01, 20., 0.1),
        7 => (0., 100., 1.),
        8 => (50., 2000., 10.),
        9 => (0., 86400., 30.),
        10 => (0., 3600., 1.),
        11 => (1., 60., 1.),
        12..=14 => (1., 100., 1.),
        15 => (10., 500., 5.),
        16 | 17 => (1., 100000., 100.),
        18 => (0., 86400., 30.),
        20 => (1., 3., 0.25),
        _ => (0., 1., 1.),
    }
}
pub fn slider_fraction(i: usize, v: f64) -> f64 {
    let (lo, hi, _) = slider_range(i);
    let t = ((v - lo) / (hi - lo)).clamp(0., 1.);
    if matches!(i, 9 | 10 | 16 | 17) {
        t.sqrt()
    } else {
        t
    }
}
pub fn slider_value(i: usize, x: f64) -> f64 {
    let (lo, hi, step) = slider_range(i);
    let t = ((x - 628.) / 252.).clamp(0., 1.);
    let f = if matches!(i, 9 | 10 | 16 | 17) {
        t * t
    } else {
        t
    };
    (((lo + f * (hi - lo)) / step).round() * step).clamp(lo, hi)
}
pub const DISPLAY_MODE_ROW: usize = 19;
pub const DISPLAY_CONFIRM_ROW: usize = DISPLAY_MODE_ROW + 2;
pub const SETTINGS_PAGES: [usize; 4] = [0, 7, 15, DISPLAY_CONFIRM_ROW + 1];
pub fn settings_page(i: usize) -> usize {
    match i {
        0..=6 => 0,
        7..=14 => 1,
        _ => 2,
    }
}
pub fn settings_hit(x: f64, y: f64, selected: usize) -> Option<(usize, i32)> {
    if (12.0..246.).contains(&x) && (122.0..278.).contains(&y) {
        return Some((SETTINGS_PAGES[((y - 122.) / 52.) as usize], 0));
    }
    if !(272.0..912.).contains(&x) || y < 122. {
        return None;
    }
    let page = settings_page(selected);
    let row = SETTINGS_PAGES[page] + ((y - 122.) / 54.) as usize;
    if row >= SETTINGS_PAGES[page + 1] {
        return None;
    }
    Some((
        row,
        if (4..=6).contains(&row) || x >= 852. {
            1
        } else if x >= 804. {
            -1
        } else {
            0
        },
    ))
}
#[test]
fn page_hits() {
    for i in 0..22 {
        let y = 144. + 54. * (i - SETTINGS_PAGES[settings_page(i)]) as f64;
        assert_eq!(settings_hit(870., y, i), Some((i, 1)));
    }
    assert_eq!(settings_hit(825., 468., 21), Some((21, -1)));
    assert_eq!(settings_hit(870., 522., 21), None);
    assert_eq!(settings_hit(80., 240., 0), Some((15, 0)));
}
pub fn settings(
    rows: &[String],
    selected: usize,
    font: &fontdue::Font,
    width: u32,
    height: u32,
) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let _scale = RestoreScale(PANEL_SCALE.replace(Some(width as f32 / 960.)));
    let mut p = Pixmap::new(width, height).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    let (fg, muted, accent, border) = (c.text, c.muted, c.accent, role(|theme|theme.edge()));

    symbol(&mut p, "back", 27., 33., accent);
    text(&mut p, font, "Apps", 46, 38, 15., accent);
    text(&mut p, font, "Settings", 24, 94, 29., fg);
    let page = settings_page(selected);
    for (j, (label, detail)) in [
        ("Input", "Mouse and touchpad"),
        ("System", "Keyboard, session and media"),
        ("Advanced", "History and display"),
    ]
    .iter()
    .enumerate()
    {
        let y = 122 + j as i32 * 52;
        if j == page {
            surface(&mut p, [12., y as f32, 226., 48.], true);
            text(&mut p, font, label, 286, 60, 27., fg);
            text(&mut p, font, detail, 286, 90, 16., muted);
        }
        text(
            &mut p,
            font,
            label,
            28,
            y + 30,
            17.,
            if j == page { accent } else { fg },
        );
    }
    let offset = SETTINGS_PAGES[page];
    let end = SETTINGS_PAGES[page + 1].min(rows.len());
    for (i, row) in rows.iter().enumerate().take(end).skip(offset) {
        if row.is_empty() {
            continue;
        }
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
            "idle_screen_off_seconds" => "Automatic screen off",
            "cursor_hide_seconds" => "Hide idle cursor",
            "osd_seconds" => "Indicator duration",
            "brightness_step" => "Brightness step",
            "contrast_step" => "Contrast step",
            "volume_step" => "Volume step",
            "clipboard_history_limit" => "Clipboard entries",
            "notification_history_limit" => "Notification entries",
            "swipe_threshold" => "Swipe threshold",
            "display_mode" => "Resolution / refresh rate",
            "display_scale" => "Display scale",
            "display_confirm" => "Keep display changes",
            _ => key,
        };
        let y = 122 + i as i32 * 54;
        let active = i + offset == selected;
        surface(&mut p, [284., y as f32, 616., 50.], active);

        let y = y + 9;
        text(
            &mut p,
            font,
            label,
            298,
            y + 22,
            15.,
            if active { accent } else { fg },
        );
        if value == "true" || value == "false" {
            let on = value == "true";
            widgets::switch(&mut p, 824., y as f32 + 5., on, c);

            text(
                &mut p,
                font,
                if on { "On" } else { "Off" },
                750,
                y + 22,
                14.,
                muted,
            );
        } else {
            let unit = match key {
                "repeat_rate" => " Hz",
                "repeat_delay" => " ms",
                "idle_lock_seconds"
                | "idle_screen_off_seconds"
                | "cursor_hide_seconds"
                | "osd_seconds" => " s",
                "brightness_step" | "contrast_step" | "volume_step" => "%",
                _ => "",
            };
            let value = if value == "0"
                && (key == "idle_lock_seconds"
                    || key == "idle_screen_off_seconds"
                    || key == "cursor_hide_seconds")
            {
                "Off".to_string()
            } else {
                format!("{value}{unit}")
            };
            text(
                &mut p,
                font,
                &value,
                (if matches!(key, "display_mode" | "display_confirm") {
                    784
                } else {
                    600
                }) - value
                    .chars()
                    .map(|c| font.metrics(c, 15.).advance_width)
                    .sum::<f32>()
                    .ceil() as i32,
                y + 22,
                15.,
                fg,
            );
            if key == "display_confirm" {
                for (x, id, col) in [
                    (825., "cross", role(|theme|theme.negative)),
                    (873., "tick", role(|theme|theme.positive)),
                ] {
                    round(&mut p, x - 21., y as f32 + 2., 42., 29., 7., border);
                    symbol(&mut p, id, x, y as f32 + 16., col);
                }
            } else if key == "display_mode" {
                round(&mut p, 806., y as f32 + 2., 78., 29., 7., border);
                symbol(&mut p, "down", 845., y as f32 + 16., fg);
            } else {
                let v = row
                    .split_once(" = ")
                    .and_then(|(_, v)| v.parse().ok())
                    .unwrap_or_default();
                widgets::slider(
                    &mut p,
                    [628., y as f32 + 16., 252.],
                    Some(slider_fraction(i + offset, v) as f32),
                    accent,
                );
            }
        }
    }
    text(
        &mut p,
        font,
        "Changes save automatically",
        286,
        594,
        14.,
        muted,
    );
    if selected == DISPLAY_MODE_ROW {
        for (j, item) in rows
            .iter()
            .filter_map(|r| r.strip_prefix("mode:"))
            .enumerate()
        {
            let y = 338 + j as i32 * 42;
            round(&mut p, 525., y as f32, 375., 42., 3., role(|theme|theme.selected()));
            text(&mut p, font, item, 545, y + 27, 16., fg);
        }
    }
    p
}
// Local 20px paths keep controls independent of font and icon theme coverage.
fn symbol(p: &mut Pixmap, id: &str, x: f32, y: f32, c: [u8; 4]) {
    let mut b = PathBuilder::new();
    let paths: &[&[(i8, i8)]] = match id {
        "tick" => &[&[(2, 10), (8, 16), (18, 4)]],
        "cross" => CROSS_PATHS,
        "up" => &[&[(4, 13), (10, 7), (16, 13)]],
        "alarm" => {
            b.push_circle(10., 11., 7.);
            &[
                &[(2, 5), (5, 2)],
                &[(15, 2), (18, 5)],
                &[(10, 7), (10, 11), (13, 13)],
                &[(5, 16), (3, 18)],
                &[(15, 16), (17, 18)],
            ]
        }
        "hourglass" => &[
            &[
                (4, 2),
                (16, 2),
                (16, 5),
                (6, 15),
                (6, 18),
                (14, 18),
                (14, 15),
                (4, 5),
                (4, 2),
            ],
            &[(4, 18), (16, 18)],
        ],
        "stopwatch" => {
            b.push_circle(10., 12., 7.);
            &[
                &[(8, 1), (12, 1)],
                &[(10, 1), (10, 5)],
                &[(15, 6), (17, 4)],
                &[(10, 12), (13, 9)],
            ]
        }
        "down" => &[&[(4, 7), (10, 13), (16, 7)]],
        "hibernate" => &[
            &[(2, 6), (10, 6), (2, 17), (10, 17)],
            &[(12, 2), (18, 2), (12, 10), (18, 10)],
        ],
        "boot" => &[
            &[(2, 5), (18, 5), (18, 16), (2, 16), (2, 5)],
            &[(5, 12), (7, 12)],
            &[(11, 12), (15, 12)],
        ],
        "restart" => {
            b.move_to(4., 6.);
            b.cubic_to(16., -6., 25., 18., 10., 18.);
            b.cubic_to(6., 18., 3., 15., 3., 12.);
            &[&[(4, 1), (4, 7), (10, 7)]]
        }
        "shutdown" => {
            b.move_to(5., 5.);
            b.cubic_to(-6., 21., 26., 21., 15., 5.);
            &[&[(10, 1), (10, 10)]]
        }
        "music" => {
            b.push_circle(4., 15., 3.);
            b.push_circle(15., 13., 3.);
            &[&[(7, 15), (7, 4), (18, 2), (18, 13)], &[(7, 7), (18, 5)]]
        }
        "previous" => &[&[(4, 4), (4, 16)], &[(16, 4), (7, 10), (16, 16), (16, 4)]],
        "skip" => &[&[(16, 4), (16, 16)], &[(4, 4), (13, 10), (4, 16), (4, 4)]],
        "bolt" => &[&[(12, 4), (6, 11), (13, 9), (8, 16)]],
        "plug" => &[
            &[(7, 4), (7, 8)],
            &[(13, 4), (13, 8)],
            &[(5, 8), (15, 8), (13, 13), (7, 13), (5, 8)],
            &[(10, 13), (10, 16)],
        ],
        "chevron" => &[&[(7, 4), (13, 10), (7, 16)]],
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
        "history" => {
            b.move_to(3., 8.);
            b.cubic_to(6., -2., 21., 2., 17., 13.);
            b.cubic_to(15., 19., 6., 20., 3., 13.);
            &[&[(2, 3), (2, 9), (7, 9)], &[(10, 6), (10, 11), (13, 13)]]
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
    draw_stroke(p,
        b.finish().unwrap(),
        c,
        &Stroke {
            width: 1.65,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        },
        Transform::from_scale(r, r).pre_translate(x - 10., y - 10.));
}
// The Qt grid meets the slider rows above and the media area below.
pub fn quick_tile(i: usize, sharing: bool) -> [f32; 4] {
    let x = tile_x(i) as f32;
    let y = control_row(i) as f32;
    if cfg!(feature = "qt-menu") {
        let left = if i % 2 == 0 { 200. } else { 12. };
        let width = if i == 5 && !sharing { 376. } else { 188. };
        if i < 5 { [left, 158., width, 56.] } else { [left, 214., width, 54.] }
    } else {
        [x, y, 185., 45.]
    }
}

pub fn quick_tile_hit(i: usize, x: f64, y: f64, sharing: bool) -> bool {
    let [left, top, w, h] = quick_tile(i, sharing).map(f64::from);
    (left..left+w).contains(&x) && (top..top+h).contains(&y)
}

fn slider_contents(p: &mut Pixmap, i: usize, value: Option<u8>, muted: Option<bool>,
    font: &fontdue::Font, c: Palette, [left, top]: [u32; 2]) {
    let [x, width] = quick_slider_geometry(i);
    let limit = if i == 2 { 200. } else { 100. };
    widgets::slider(p, [x - left as f32, quick_slider_y(i) - top as f32, width],
        value.map(|v| v as f32 / limit), volume_color(i == 2 && muted == Some(true), c.accent));
    let label = value.map(|v| format!("{v}%")).unwrap_or_else(|| "...".into());
    text(p, font, &label, 242 - left as i32, control_row(i) as i32 + 24 - top as i32, 14., c.text);
}

/// Return physical coordinates and pixels covering the thumb, track and percentage.
pub fn slider_patch(i: usize, value: Option<u8>, muted: Option<bool>, font: &fontdue::Font,
    scale: u32) -> (u32, u32, Pixmap) {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let _scale = panel_scale(scale);
    let left = quick_slider_geometry(i)[0] as u32 - 8;
    let top = control_row(i) as u32 + 2;
    let width = 296 - left;
    let mut p = Pixmap::new(width * scale, 34 * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    round(&mut p, 0., 0., width as f32, 34., 0., c.panel);
    slider_contents(&mut p, i, value, muted, font, c, [left, top]);
    (left * scale, top * scale, p)
}

pub fn quick_panel(
    rows: &[&str],
    battery: &str,
    radios: &[(bool, String); 2],
    sharing: bool,
    players: (usize, usize),
    values: [Option<u8>; 3],
    speaker_muted:Option<bool>,
    mic_muted:Option<bool>,
    audio_hover:Option<Control>,
    selected: usize,
    font: &fontdue::Font,
    scale: u32,
    media: Option<(&str, &str, &str, bool, i64, i64, Option<&Pixmap>)>,
) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let mut p = Pixmap::new(400 * scale, PANEL_HEIGHT * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    // Header and body share the same opacity and the same raster surface.
    round(&mut p, 0., 0., 400., 43., 0., c.roles.tinted(c.roles.chrome(),c.panel[3]));
    round(&mut p, 0., 43., 400., PANEL_HEIGHT as f32-43., 0., c.panel);
    round(&mut p, 0., 0., 1., PANEL_HEIGHT as f32, 0., c.track);
    if let Some((pct, mode)) = battery.split_once(' ').filter(|(p, _)| p.ends_with('%')) {
        round(&mut p, 15., 13., 32., 20., 4., c.text);
        round(&mut p, 17., 15., 28., 16., 2., role(|theme|theme.window));
        round(&mut p, 48., 19., 3., 8., 1., c.text);
        match mode {
            "Charging" => symbol(&mut p, "bolt", 31., 23., c.accent),
            "Plugged" => symbol(&mut p, "plug", 31., 23., c.text),
            _ => round(
                &mut p,
                19.,
                17.,
                24. * pct
                    .trim_end_matches('%')
                    .parse::<f32>()
                    .unwrap_or(0.)
                    .clamp(0., 100.)
                    / 100.,
                12.,
                1.,
                c.text,
            ),
        }
        text(&mut p, font, pct, 59, 28, 14., c.text);
    }
    for (name, x) in [
        ("boot", 178.),
        ("hibernate", 214.),
        ("restart", 250.),
        ("shutdown", 286.),
    ] {
        symbol(&mut p, name, x, 23., c.text);
    }
    symbol(&mut p, "Lock session", 326., 23., c.text);
    symbol(&mut p, "Log off", 370., 23., c.text);
    #[cfg(feature = "qt-menu")]
    {
        // One frame and one divider per seam, including the three pairs of steppers.
        let edge = widgets::menu_edge(c.roles, false);
        round(&mut p, 12., 44., 1., 114., 0., edge);
        round(&mut p, 296., 44., 92., 114., 0., edge);
        round(&mut p, 12., 158., 376., 110., 0., edge);
        for row in 0..3 {
            let top = control_row(row) as f32 + 1.;
            round(&mut p, 13., top - 1., 283., 1., 0., edge);
            round(&mut p, 297., top, 47., 37., 0., c.roles.button);
            round(&mut p, 345., top, 42., 37., 0., c.roles.button);
        }
    }
    for (i, label) in rows.iter().enumerate() {
        if (6..=10).contains(&i) {
            continue;
        }
        let y = control_row(i) as f32;
        if i < 3 {
            let kind = [Control::Brightness, Control::Contrast, Control::Volume][i];
            if i==2{
                for (mic,kind,muted) in [(false,Control::Volume,speaker_muted),
                    (true,Control::Microphone,mic_muted)]{
                    let [x,top,width,height]=audio_button_rect(mic);
                    let color=match muted{Some(true)=>role(|theme|theme.negative),Some(false)=>c.text,None=>c.muted};
                    #[cfg(feature = "qt-menu")]
                    if !mic {
                        round(&mut p, MIC_BUTTON_X - 1., top, 1., height, 0., c.roles.tinted(widgets::menu_edge(c.roles, false), 140));
                    }
                    round(&mut p,x,top,width,height,height/2.,role(|theme|theme.button));
                    icon(&mut p,kind,color,x+width/2.,top+height/2.);
                    if muted==Some(true){
                        let mut b=PathBuilder::new();b.move_to(x+9.,y+10.);b.line_to(x+25.,y+28.);
                        let r=raster_scale(&p);draw_stroke(&mut p,b.finish().unwrap(),color,&Stroke{width:1.8,..Default::default()},
                            Transform::from_scale(r,r));
                    }
                }
            }else{icon(&mut p,kind,c.text,30.,y+19.);}
            slider_contents(&mut p, i, values[i], speaker_muted, font, c, [0, 0]);
            #[cfg(feature = "qt-menu")]
            for (x, name) in [(320., "less"), (366., "add")] {
                symbol(&mut p, name, x, y + 19., c.text);
            }
            #[cfg(not(feature = "qt-menu"))]
            for (x, name) in [(316., "less"), (364., "add")] {
                round(&mut p, x - 17., y + 4., 34., 30., 15., role(|theme|theme.button));
                symbol(&mut p, name, x, y + 19., c.text);
            }
        } else if i < 11 {
            let x = tile_x(i) as f32;
            let active = if i < 5 { radios[i - 3].0 } else { i == selected };
            #[cfg(feature = "qt-menu")]
            {
                let [l, t, w, h] = quick_tile(i, sharing);
                let fill = if active { c.roles.mix(c.roles.view, c.accent, 48) } else { c.roles.button };
                let right = if l + w == 388. { 2. } else { 1. };
                round(&mut p, l + 1., t + 1., w - right, h - 1., 0., fill);
                if active { round(&mut p, l + 1., t + 1., 1., h - 1., 0., widgets::menu_edge(c.roles, true)); }
            }
            #[cfg(not(feature = "qt-menu"))]
            surface(&mut p, quick_tile(i, sharing), active);
            if i == 3 || i == 4 {
                let (on, detail) = &radios[i - 3];

                symbol(&mut p, label, x + 20., y + 22., c.text);
                text(
                    &mut p,
                    font,
                    label,
                    x as i32 + 38,
                    y as i32 + 18,
                    14.,
                    c.text,
                );
                text(
                    &mut p,
                    font,
                    &short(font, detail, 12., 103.),
                    x as i32 + 38,
                    y as i32 + 35,
                    12.,
                    if *on { if cfg!(feature = "qt-menu") { c.text } else { c.accent } } else { c.muted },
                );
                #[cfg(feature = "qt-menu")]
                let separator = widgets::menu_edge(c.roles, false);
                #[cfg(not(feature = "qt-menu"))]
                let separator = c.roles.edge();
                round(&mut p, x + 145., y + 7., 1., 31., 0., separator);
                symbol(&mut p, "chevron", x + 165., y + 22., c.text);
                continue;
            }


            let color = if i == 10 {
                role(|theme|theme.negative)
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
        }
    }
    if sharing {
        let (x, y) = stop_sharing_origin();
        #[cfg(feature = "qt-menu")]
        {
            let [l, t, w, h] = quick_tile(6, true);
            round(&mut p, l + 1., t + 1., w - 2., h - 1., 0., c.roles.mix(c.roles.window, c.roles.negative, 180));
        }
        #[cfg(not(feature = "qt-menu"))]
        round(&mut p, x, y, 185., 45., 6., role(|theme|theme.mix(theme.window,theme.negative,180)));
        round(&mut p, x + 15., y + 16., 13., 13., 3., c.text);
        text(
            &mut p,
            font,
            "Stop sharing",
            x as i32 + 41,
            y as i32 + 28,
            15.,
            c.text,
        );
    }
    if let Some(kind)=audio_hover{
        let (x,label)=if kind==Control::Microphone{(MIC_BUTTON_X,
            match mic_muted{Some(true)=>"Unmute default microphone",Some(false)=>"Mute default microphone",None=>"Toggle default microphone mute"})}
            else{(SPEAKER_BUTTON_X,match speaker_muted{Some(true)=>"Unmute speakers",Some(false)=>"Mute speakers",None=>"Toggle speaker mute"})};
        let y=control_row(2) as f32-24.;
        let width=if kind==Control::Microphone{
            (label.chars().map(|ch|font.metrics(ch,11.).advance_width).sum::<f32>().ceil()+14.).max(156.).min(400.-x)
        }else{156.};
        round(&mut p,x,y,width,23.,4.,role(|theme|theme.window));
        text(&mut p,font,label,(x+6.) as i32,(y+16.) as i32,11.,c.text);
    }
    let Some((bus, title, artist, playing, position, duration, art)) = media else {
        let rect = if cfg!(feature = "qt-menu") { [12., 268., 376., 115.] } else { [12., 271., 376., 109.] };
        surface(&mut p, rect, false);
        symbol(&mut p, "music", 43., 325., c.muted);
        text(&mut p, font, "No media playing", 68, 331, 15., c.muted);
        return p;
    };
    let source = bus
        .trim_start_matches("org.mpris.MediaPlayer2.")
        .split('.')
        .next()
        .unwrap_or("Media");
    surface(&mut p, [12., 268., 376., 115.], playing);

    round(&mut p, 24., 281., 66., 66., 10., role(|theme|theme.selected()));
    if let Some(art) = art {
        let size = 62. * scale as f32;
        let f = size / art.width().max(art.height()) as f32;
        draw_image(&mut p, art, Transform::from_scale(f, f).post_translate(
                57. * scale as f32 - art.width() as f32 * f * 0.5,
                314. * scale as f32 - art.height() as f32 * f * 0.5,
            ), tiny_skia::FilterQuality::Bicubic);
    } else {
        symbol(&mut p, "music", 57., 314., c.accent);
    }
    text(
        &mut p,
        font,
        &short(font, &source.to_uppercase(), 11., 145.),
        103,
        293,
        11.,
        c.accent,
    );
    text(
        &mut p,
        font,
        &short(
            font,
            if title.is_empty() {
                "Unknown track"
            } else {
                title
            },
            16.,
            149.,
        ),
        103,
        317,
        16.,
        c.text,
    );
    text(
        &mut p,
        font,
        &short(
            font,
            if artist.is_empty() {
                if playing {
                    "Playing"
                } else {
                    "Paused"
                }
            } else {
                artist
            },
            13.,
            147.,
        ),
        103,
        338,
        13.,
        role(|theme|theme.muted),
    );
    if players.1 > 1 {
        round(&mut p, 265., 276., 113., 25., 10., role(|theme|theme.button));
        symbol(&mut p, "back", 282., 288., c.accent);
        symbol(&mut p, "chevron", 362., 288., c.accent);
        let label = format!("{} / {}", players.0 + 1, players.1);
        let w = label
            .chars()
            .map(|ch| font.metrics(ch, 13.).advance_width)
            .sum::<f32>();
        text(
            &mut p,
            font,
            &label,
            322 - (w / 2.) as i32,
            293,
            13.,
            c.text,
        );
    }
    let cy = if players.1 > 1 { 328. } else { 320. };
    round(&mut p, 302., cy - 19., 38., 38., 19., c.accent);
    symbol(&mut p, "previous", 274., cy, c.text);
    symbol(
        &mut p,
        if playing { "pause" } else { "play" },
        321.,
        cy,
        role(|theme|theme.selected_text),
    );
    symbol(&mut p, "skip", 365., cy, c.text);
    let timeline = crate::media_time::Timeline::new(position,duration);
    let (left,right) = timeline.track();
    let elapsed_right = if timeline.duration.is_some() {left as i32-8} else {200};
    media_time_text(&mut p,font,&crate::media_time::label(timeline.position),26,elapsed_right,false,c.text);
    if let Some(ratio) = timeline.progress() {
        let (left,width)=(left as f32,(right-left) as f32);
        round(&mut p,left,363.,width,4.,2.,role(|theme|theme.edge()));
        round(&mut p,left,363.,width*ratio,4.,2.,c.accent);
        round(&mut p,left-4.+width*ratio,361.,8.,8.,4.,c.text);
        media_time_text(&mut p,font,&crate::media_time::label(timeline.duration.unwrap_or(0)),right as i32+8,374,true,c.text);
    } else {
        media_time_text(&mut p,font,"Unknown",286,374,true,c.muted);
    }

    p
}


// Fit labels to reserved cells, align the end time to the right edge and clip
// glyph bearings at the actual raster scale (no extra pixmap or scissor pass).
fn media_time_text(p:&mut Pixmap,font:&fontdue::Font,label:&str,left:i32,right:i32,right_aligned:bool,color:[u8;4]) {
    if right<=left { return; }
    let width=(right-left) as f32;
    let measure=|size:f32|label.chars().map(|ch|font.metrics(ch,size).advance_width).sum::<f32>();
    let mut size=12.;
    while size>10. && measure(size)>width-2. { size-=1.; }
    let extent=measure(size).ceil() as i32;
    let x=if right_aligned {(right-extent-1).max(left)} else {left+1};
    text_clipped(p,font,label,x,369,size,color,Some((left,354,right,379)));
}

#[cfg(test)]
#[test]
fn media_labels_cannot_paint_outside_reserved_cells() {
    let font=font().expect("installed font");
    for scale in [1,2,3] {
        let mut p=Pixmap::new(400*scale,PANEL_HEIGHT*scale).unwrap();
        media_time_text(&mut p,&font,"153722867280:55 999999999",332,374,true,[255;4]);
        let mut drawn=false;
        for y in 0..p.height() {
            for x in 0..p.width() {
                let a=p.data()[((y*p.width()+x)*4+3) as usize];
                if a != 0 {
                    drawn=true;
                    assert!((332*scale..374*scale).contains(&x));
                    assert!((354*scale..379*scale).contains(&y));
                }
            }
        }
        assert!(drawn);
    }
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
    thumbnail_impl(bytes,size,false)
}
pub(crate) const ICON_INPUT_LIMIT:usize=8*1024*1024;
fn icon_dimensions_valid(width:u32,height:u32)->bool{
    width>0&&height>0&&width<=4096&&height<=4096&&u64::from(width)*u64::from(height)<=2048*2048
}
const ICON_DECODE_LIMIT:usize=16*1024*1024;
// The decoder's own Limits are best-effort. Make the compositor's explicit
// decoded/RGBA/output allocations fallible as well; no allocator-abort on
// failure of these known buffers.
fn thumbnail_zeroed(len:usize,limit:usize)->Option<Vec<u8>>{
    if len>limit{return None;}
    let mut data=Vec::new();
    data.try_reserve_exact(len).ok()?;
    data.resize(len,0);
    Some(data)
}
fn thumbnail_pixmap(width:u32,height:u32,icon:bool)->Option<Pixmap>{
    if icon&&!icon_dimensions_valid(width,height){return None;}
    // Match tiny-skia's row-byte bound before reserving the backing store.
    if width>i32::MAX as u32/4{return None;}
    let len=usize::try_from(width).ok()?.checked_mul(usize::try_from(height).ok()?)?.checked_mul(4)?;
    let size=tiny_skia::IntSize::from_wh(width,height)?;
    Pixmap::from_vec(thumbnail_zeroed(len,if icon {ICON_DECODE_LIMIT} else {usize::MAX})?,size)
}
pub(crate) fn launcher_thumbnail(bytes:&[u8],size:u32)->Option<Pixmap>{
    if bytes.len()>ICON_INPUT_LIMIT||size==0||size>512{return None;}
    thumbnail_impl(bytes,size,true)
}
fn thumbnail_impl(bytes:&[u8],size:u32,icon:bool)->Option<Pixmap>{
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    if icon {
        // Refuse excessive image geometry before metadata/decompression or
        // conversion to RGBA. A tiny grayscale PNG can otherwise allocate
        // four times the previously checked decoded byte count.
        decoder.set_limits(png::Limits{bytes:ICON_DECODE_LIMIT});
        let header=decoder.read_header_info().ok()?;
        if !icon_dimensions_valid(header.width,header.height){return None;}
    }
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = decoder.read_info().ok()?;
    let len = r.output_buffer_size()?;
    let max_decoded=if icon {ICON_DECODE_LIMIT} else {64*1024*1024};
    let mut data=thumbnail_zeroed(len,max_decoded)?;
    let info = r.next_frame(&mut data).ok()?;
    if icon&&!icon_dimensions_valid(info.width,info.height){return None;}
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        _ => return None,
    };
    // Verify the returned row geometry before slicing/conversion.
    let expected=usize::try_from(info.width).ok()?
        .checked_mul(usize::try_from(info.height).ok()?)?.checked_mul(channels)?;
    if expected!=info.buffer_size()||expected>data.len(){return None;}
    let mut p=thumbnail_pixmap(info.width,info.height,icon)?;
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
    drop(data); // Only the RGBA pixmap is needed during resampling.
    let mut out=thumbnail_pixmap(size,size,icon)?;
    let scale = (size as f32 / p.width() as f32).min(size as f32 / p.height() as f32);
    out.draw_pixmap(
        0,
        0,
        p.as_ref(),
        &tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bicubic,
            ..Default::default()
        },
        Transform::from_scale(scale, scale).post_translate(
            (size as f32 - p.width() as f32 * scale) * 0.5,
            (size as f32 - p.height() as f32 * scale) * 0.5,
        ),
        None,
    );
    Some(out)
}
#[test]
fn launcher_thumbnail_bounds_before_rgba_conversion(){
    assert!(icon_dimensions_valid(512,512));
    assert!(icon_dimensions_valid(4096,1024));
    assert!(!icon_dimensions_valid(4097,1));
    assert!(!icon_dimensions_valid(2049,2049));
    assert!(!icon_dimensions_valid(0,1));
    assert!(thumbnail_zeroed(usize::MAX,ICON_DECODE_LIMIT).is_none());
    assert!(thumbnail_pixmap(u32::MAX,u32::MAX,true).is_none());
    assert!(thumbnail_pixmap(2049,2049,true).is_none());
    assert_eq!(thumbnail_pixmap(16,16,true).unwrap().data(),&[0;16*16*4]);
    fn png(width:u32,height:u32)->Vec<u8>{
        let mut bytes=Vec::new();
        {
            let mut encoder=png::Encoder::new(&mut bytes,width,height);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer=encoder.write_header().unwrap();
            writer.write_image_data(&vec![127;(width*height) as usize]).unwrap();
        }
        bytes
    }
    let allowed=png(512,512);
    assert!(launcher_thumbnail(&allowed,112).is_some());
    assert!(launcher_thumbnail(&allowed,513).is_none());
    assert!(launcher_thumbnail(&png(4097,1),112).is_none());
    assert!(launcher_thumbnail(&png(2049,2049),112).is_none());
    // Generic media/notification thumbnail API retains its original
    // geometry policy; only the launcher budget rejects these dimensions.
    assert!(thumbnail(&png(4097,1),112).is_some());
}

pub fn menu_icons(p: &mut Pixmap, icons: &[Option<&Pixmap>], scale: u32) {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    for (i, icon) in icons.iter().take(10).enumerate() {
        if let Some(icon) = icon {
            let m = Transform::from_translate((18 * scale) as f32, ((70 + i as u32 * 35) * scale) as f32);
            draw_image(p, icon, m, tiny_skia::FilterQuality::Bicubic);
        }
    }
}

fn query_tail<'a>(font: &fontdue::Font, query: &'a str, size: f32, mut remaining: f32) -> &'a str {
    let mut start = query.len();
    for (i, ch) in query.char_indices().rev().take(42) {
        remaining -= font.metrics(ch, size).advance_width;
        if remaining < 0. { break; }
        start = i;
    }
    &query[start..]
}

pub fn app_search(query: &str, count: usize, loading: bool, font: &fontdue::Font, scale: u32) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let _scale = panel_scale(scale);
    let mut p = Pixmap::new(640 * scale, 64 * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    let status = if loading { "Loading…".to_owned() } else { count.to_string() };
    let width = status.chars().map(|ch| font.metrics(ch, 14.).advance_width).sum::<f32>();
    #[cfg(feature = "qt-menu")]
    let left = {
        let edge = widgets::menu_edge(c.roles, true);
        round(&mut p, 2., 7., 636., 50., 0., edge);
        round(&mut p, 3., 8., 634., 48., 0., c.roles.view);
        symbol(&mut p, "search", 30., 32., c.accent);
        let left = 637. - width.ceil().max(20.) - 32.;
        round(&mut p, left - 1., 8., 1., 48., 0., edge);
        round(&mut p, left, 8., 637. - left, 48., 0., c.roles.mix(c.roles.view, c.accent, 50));
        text(&mut p, font, &status, ((left + 637. - width) / 2.).round() as i32, 37, 14., c.text);
        left
    };
    #[cfg(not(feature = "qt-menu"))]
    let left = {
        surface(&mut p, [2., 7., 636., 50.], true);
        symbol(&mut p, "search", 29., 32., c.muted);
        let left = (624. - width.ceil()).min(if loading { 557. } else { 577. });
        text(&mut p, font, &status, left as i32, 37, 14., c.muted);
        left
    };
    let (label, color) = if query.is_empty() {
        ("Search apps", c.muted)
    } else {
        (query_tail(font, query, 17., left - 66.), c.text)
    };
    text_clipped(&mut p, font, label, 52, 38, 17., color, Some((48, 10, left as i32 - 8, 54)));
    p
}
// A desktop entry may contain a very long name. Keep the exact two-line
// wrap and centering rules without repeatedly measuring a shrinking label.
fn app_labels(name: &str, advance: impl Fn(char) -> f32) -> [(String, f32); 2] {
    let mut lines: [(String, f32); 2] = Default::default();
    let mut row = 0;
    let mut prefix = (0, 0.0);
    for word in name.split_whitespace() {
        if row == 0 && !lines[0].0.is_empty() {
            // The original wrapping threshold excludes the separator.
            let mut word_width = 0.0;
            for ch in word.chars() {
                word_width += advance(ch);
                if lines[0].1 + word_width > 115.0 {
                    row = 1;
                    prefix = (0, 0.0);
                    break;
                }
            }
        }
        let (label, width) = &mut lines[row];
        let separator = (!label.is_empty()).then_some(' ');
        for ch in separator.into_iter().chain(word.chars()) {
            *width += advance(ch);
            if *width > 123.0 {
                label.truncate(prefix.0);
                label.push('…');
                *width = prefix.1 + advance('…');
                if row == 1 {
                    return lines;
                }
                row = 1;
                prefix = (0, 0.0);
                break;
            }
            label.push(ch);
            if *width <= 108.0 {
                prefix = (label.len(), *width);
            }
        }
    }
    lines
}

#[test]
fn app_label_wrap_and_ellipsis_match_original_metrics() {
    let advance = |ch| match ch {
        ' ' => 3.25, 'W' => 13.75, '…' => 12.0, '界' => 15.25, '\u{301}' => 0.0, _ => 8.0,
    };
    let measure = |s: &str| s.chars().map(advance).sum::<f32>();
    for size in 0..36 {
        for stem in ["", "A", "WW", "界", "e\u{301}", "A\t"] {
            let name = format!("{}  App\n  Wi界  {} {}", stem.repeat(size), stem.repeat(size), "W".repeat(size));
            let mut labels = [String::new(), String::new()];
            let mut row = 0;
            for word in name.split_whitespace() {
                if row == 0 && !labels[0].is_empty() && measure(&labels[0]) + measure(word) > 115.0 {
                    row = 1;
                }
                if !labels[row].is_empty() { labels[row].push(' '); }
                labels[row].push_str(word);
            }
            let expected = labels.map(|mut label| {
                if measure(&label) > 123.0 {
                    while measure(&label) > 108.0 { label.pop(); }
                    label.push('…');
                }
                let width = measure(&label);
                (label, width)
            });
            assert_eq!(app_labels(&name, advance), expected, "{name}");
        }
    }
}

#[test]
fn app_labels_stop_measuring_after_visible_lines() {
    let calls = std::cell::Cell::new(0);
    let name = "界".repeat(10000) + " " + &"界".repeat(10000);
    let lines = app_labels(&name, |_| {
        calls.set(calls.get() + 1);
        10.0
    });
    assert_eq!(lines, [("界".repeat(10)+"…", 110.0), ("界".repeat(10)+"…", 110.0)]);
    assert_eq!(calls.get(), 28);
}

pub fn app_cell(
    name: &str,
    icon: Option<&Pixmap>,
    selected: bool,
    font: &fontdue::Font,
    scale: u32,
) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let mut p = Pixmap::new(136 * scale, 110 * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    if selected {
        surface(&mut p, [3., 1., 130., 107.], true);
    }
    if let Some(icon) = icon {
        let f = 56. * scale as f32 / icon.width().max(icon.height()) as f32;
        let x = 68. * scale as f32 - icon.width() as f32 * f * 0.5;
        let y = 39. * scale as f32 - icon.height() as f32 * f * 0.5;
        draw_image(&mut p, icon, Transform::from_scale(f, f).post_translate(x, y), tiny_skia::FilterQuality::Bicubic);
    } else {
        round(&mut p, 42., 13., 52., 52., 14., role(|theme|theme.selected()));
        symbol(&mut p, "app", 68., 39., c.text);
    }
    let lines = app_labels(name, |ch| font.metrics(ch, 13.).advance_width);
    for (i, (label, width)) in lines.iter().enumerate() {
        let x = (68. - width * 0.5).round() as i32;
        text(&mut p, font, label, x, 85 + i as i32 * 16, 13., c.text);
    }
    p
}

fn short<'a>(font: &fontdue::Font, s: &'a str, size: f32, limit: f32) -> Cow<'a, str> {
    let mut out = Cow::Borrowed("");
    let mut width = 0.;
    let advance = |ch| font.metrics(ch, size).advance_width;
    for (i, ch) in s.char_indices() {
        let clean = if ch.is_control() { ' ' } else { ch };
        let next = width + advance(clean);
        if next > limit {
            let dots = advance('…');
            if dots > limit { return Cow::Borrowed(""); }
            let label = out.to_mut();
            while width + dots > limit {
                let Some(last) = label.pop() else { break };
                width -= advance(last);
            }
            label.push('…');
            break;
        }
        width = next;
        if clean == ch && matches!(out, Cow::Borrowed(_)) {
            out = Cow::Borrowed(&s[..i + ch.len_utf8()]);
        } else {
            out.to_mut().push(clean);
        }
    }
    out
}

// Measurement only needs line boundaries. Defer edits until the line is visible.
struct HistoryLine<'a> {
    text: &'a str,
    truncated: bool,
}
impl HistoryLine<'_> {
    fn display(&self) -> Cow<'_, str> {
        let mut text = if self.text.contains('\r') {
            Cow::Owned(self.text.replace('\r', ""))
        } else {
            Cow::Borrowed(self.text)
        };
        if self.truncated {
            text.to_mut().pop();
            text.to_mut().push('…');
        }
        text
    }
}
fn history_lines(s: &str, expanded: bool) -> smallvec::SmallVec<[HistoryLine<'_>; 3]> {
    let cols = if expanded { 70 } else { 34 };
    let mut lines = smallvec::SmallVec::new();
    let (mut start, mut n) = (0, 0);
    for (i, ch) in s.char_indices() {
        if ch == '\r' { continue; }
        if n == cols || ch == '\n' {
            let truncated = lines.len() == 2;
            lines.push(HistoryLine { text: &s[start..i], truncated });
            if truncated { return lines; }
            n = 0;
            start = i;
            if ch == '\n' {
                start += 1;
                continue;
            }
        }
        n += 1;
    }
    if n != 0 {
        lines.push(HistoryLine { text: &s[start..], truncated: false });
    }
    lines
}
fn history_height(label: &[HistoryLine<'_>], body: &[HistoryLine<'_>]) -> usize {
    24 + 19 * (label.len().max(1) + body.len())
}
pub fn history_row_height(label: &str, body: &str, expanded: bool) -> usize {
    history_height(&history_lines(label, expanded), &history_lines(body, expanded))
}
pub const CLIP_HEIGHT: u32 = 124;
fn section_title(p: &mut Pixmap, font: &fontdue::Font, notifications: bool) {
    let c = Palette::new(crate::theme::system_theme());
    symbol(
        p,
        if notifications {
            "Notification history"
        } else {
            "Clipboard history"
        },
        31.,
        25.,
        c.accent,
    );
    text(
        p,
        font,
        if notifications {
            "Notifications"
        } else {
            "Clipboard"
        },
        51,
        31,
        16.,
        c.text,
    );
    round(p, 348., 9., 38., 32., 9., role(|theme|theme.button));
    symbol(p, "history", 367., 25., c.text);
}
pub fn clipboard_section(
    font: &fontdue::Font,
    scale: u32,
    label: &str,
    image: Option<&Pixmap>,
) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let mut p = Pixmap::new(400 * scale, CLIP_HEIGHT * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    round(&mut p, 0., 0., 400., CLIP_HEIGHT as f32, 0., c.panel);
    section_title(&mut p, font, false);
    surface(&mut p, [12., 45., 376., 74.], false);
    if let Some(image) = image {
        let f = 60. * scale as f32 / image.width().max(image.height()) as f32;
        draw_image(&mut p, image, Transform::from_scale(f, f).post_translate(24. * scale as f32, 52. * scale as f32), tiny_skia::FilterQuality::Bilinear);
        text(&mut p, font, &short(font, label, 15., 271.), 102, 87, 15., c.text);
    } else if label.trim().is_empty() {
        text(&mut p, font, "Clipboard empty", 25, 87, 15., c.muted);
    } else {
        for (i, line) in history_lines(label, false).iter().enumerate() {
            text(
                &mut p,
                font,
                &short(font, &line.display(), 15., 348.),
                25,
                68 + 19 * i as i32,
                15.,
                c.text,
            );
        }
    }
    p
}
pub fn history_header(expanded: bool) -> u32 {
    if expanded {
        106
    } else {
        54
    }
}
pub fn history_panel(
    width: u32,
    font: &fontdue::Font,
    scale: u32,
    h: u32,
    notifications: bool,
    rows: &[(String, String)],
    icons: &[Option<&Pixmap>],
    query: &str,
    offset: usize,
    expanded: bool,
    top: usize,
    total: usize,
) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let _restore = panel_scale(scale);
    let w = width as f32;
    let mut p = Pixmap::new(width * scale, h * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    let header = history_header(expanded);
    let viewport = h.saturating_sub(header) as usize;
    if !expanded {
        round(&mut p, 0., header as f32, w, viewport as f32, 0., c.panel);
    }
    let offset = offset.min(total.saturating_sub(viewport));
    let mut y = header as i32 - offset.saturating_sub(top) as i32;
    for (i, (label, body)) in rows.iter().enumerate() {
        if notifications && !expanded {
            notice_icon(
                &mut p,
                icons.get(i).copied().flatten(),
                16.,
                y as f32 + 11.,
                scale,
                &c,
            );
            notice_text(&mut p, font, label, body, 56, y, w - 111., &c);
            symbol(&mut p, "cross", w - 32., y as f32 + 26., c.muted);
            y += NOTICE_HEIGHT;
            continue;
        }
        if notifications {
            notice_icon(
                &mut p,
                icons.get(i).copied().flatten(),
                16.,
                y as f32 + 6.,
                scale,
                &c,
            );
        }
        let label = history_lines(label, expanded);
        let body = history_lines(body, expanded);
        let height = history_height(&label, &body) as i32;
        if y + height > header as i32 && y < h as i32 {
            let mut baseline = y + 21;
            for (lines, color) in [(&label, c.text), (&body, c.muted)] {
                for line in lines {
                    if baseline > h as i32 + 18 {
                        break;
                    }
                    if baseline < header as i32 {
                        baseline += 19;
                        continue;
                    }
                    text(
                        &mut p,
                        font,
                        &short(font, &line.display(), 15., w - if notifications { 120. } else { 90. }),
                        if notifications { 56 } else { 20 },
                        baseline,
                        15.,
                        color,
                    );
                    baseline += 19;
                }
            }
            symbol(&mut p, "cross", w - 35., y as f32 + 17., c.muted);
            round(
                &mut p,
                18.,
                (y + height - 1) as f32,
                w - 50.,
                1.,
                0.,
                c.track,
            );
        }
        y += height;
        if y >= h as i32 {
            break;
        }
    }
    if expanded {
        round(&mut p, 0., 0., w, 106., 0., role(|theme|theme.window));

        round(&mut p, 15., 53., w - 30., 1., 0., c.track);
    } else {
        // A partially scrolled row must not show through the translucent header.
        if offset > top {
            let end = p.width() as usize * (header.min(h) * scale) as usize * 4;
            p.data_mut()[..end].fill(0);
        }
        round(&mut p, 0., 0., w, header as f32, 0., c.panel);
        section_title(&mut p, font, notifications);
    }
    if expanded {
        symbol(&mut p, "back", 28., 26., c.accent);
        text(
            &mut p,
            font,
            if notifications {
                "Notification history"
            } else {
                "Clipboard history"
            },
            48,
            32,
            18.,
            c.text,
        );

        surface(&mut p, [15., 60., w - 30., 38.], true);
        symbol(&mut p, "search", 37., 79., c.muted);
        let mut shown = query;
        let mut width = 0.;
        for (idx, ch) in query.char_indices().rev() {
            width += font.metrics(ch, 16.).advance_width;
            if width > w - 130. {
                shown = &query[idx + ch.len_utf8()..];
                break;
            }
        }
        if query.is_empty() {
            text(
                &mut p,
                font,
                if notifications {
                    "Search notifications"
                } else {
                    "Search clipboard"
                },
                58,
                85,
                16.,
                c.muted,
            );
        } else {
            text(&mut p, font, shown, 58, 85, 16., c.text);
            symbol(&mut p, "cross", w - 36., 79., c.muted);
        }
        let end = shown
            .chars()
            .map(|ch| font.metrics(ch, 16.).advance_width)
            .sum::<f32>();
        round(
            &mut p,
            if query.is_empty() { 54. } else { 60. + end },
            69.,
            2.,
            20.,
            1.,
            c.accent,
        );
    }
    if rows.is_empty() {
        text(
            &mut p,
            font,
            if !query.is_empty() {
                "No matches"
            } else if notifications {
                "No notifications"
            } else {
                "Clipboard empty"
            },
            20,
            header as i32 + 36,
            15.,
            c.muted,
        );
    }
    if total > viewport && viewport > 0 {
        let thumb = ((viewport * viewport / total).max(20)).min(viewport);
        let top = offset * (viewport - thumb) / (total - viewport);
        round(
            &mut p,
            w - 10.,
            header as f32,
            5.,
            viewport as f32,
            2.,
            c.track,
        );
        round(
            &mut p,
            w - 10.,
            (header as usize + top) as f32,
            5.,
            thumb as f32,
            2.,
            c.accent,
        );
    }
    p
}
pub fn header(font: &fontdue::Font, scale: u32, items: &[String], clock: bool) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let mut p = Pixmap::new(400 * scale, 64 * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    if clock {
        let label = &items[0];
        let w = label
            .chars()
            .map(|ch| font.metrics(ch, 19.).advance_width)
            .sum::<f32>();
        text(&mut p, font, label, 200 - (w / 2.) as i32, 38, 19., c.text);
    } else {
        for (i, label) in items.iter().take(3).enumerate() {
            let x = 12 + i as i32 * 130;
            text(
                &mut p,
                font,
                &short(font, label, 15., 110.),
                x,
                37,
                15.,
                c.text,
            );
            round(&mut p, x as f32, 49., 24., 2., 1., c.accent);
        }
    }
    p
}

// Empty is informational, not an underlined/clickable launcher entry.
pub fn background_empty_header(font:&fontdue::Font,scale:u32)->Pixmap{
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let mut p=Pixmap::new(400*scale,64*scale).unwrap();
    let c=Palette::new(crate::theme::system_theme());
    text(&mut p,font,"No background items",12,37,15.,c.muted);
    p
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceHeaderHit {
    Bank,
    Slot(usize),
    PreviousPage,
    NextPage,
}

const WORKSPACE_PAGE_SIZE:usize=10;
const BANK_LEFT:f64=55.;
const BANK_RIGHT:f64=115.;
const SLOT_LEFT:f64=130.;
const SLOT_WIDTH:f64=20.;
const SLOT_RIGHT:f64=SLOT_LEFT+SLOT_WIDTH*WORKSPACE_PAGE_SIZE as f64;
const PAGE_RIGHT:f64=SLOT_RIGHT+15.;

// Keep the existing 400x64 logical header surface and its 55px side
// margins (avoid adjacent running/control headers on the tightest fit),
// independent of total
// workspace count. Only the visible page of at most ten slots is rendered.
pub fn workspace_header_page(workspace:usize,requested:Option<usize>)->usize{
    let count=crate::policy::workspaces_per_bank();
    requested.unwrap_or_else(||crate::policy::WorkspaceBank::slot_of(workspace).unwrap_or(0)/WORKSPACE_PAGE_SIZE).min((count-1)/WORKSPACE_PAGE_SIZE)
}

pub fn workspace_header_hit(x:f64,y:f64,page:usize)->Option<WorkspaceHeaderHit>{
    workspace_header_hit_count(x,y,page,crate::policy::workspaces_per_bank())
}
fn workspace_header_hit_count(x:f64,y:f64,page:usize,count:usize)->Option<WorkspaceHeaderHit>{
    if !(34.0..64.0).contains(&y)||count==0||page>(count-1)/WORKSPACE_PAGE_SIZE{return None;}
    if (BANK_LEFT..BANK_RIGHT).contains(&x){return Some(WorkspaceHeaderHit::Bank);}
    if (BANK_RIGHT..SLOT_LEFT).contains(&x)&&page>0{return Some(WorkspaceHeaderHit::PreviousPage);}
    if (SLOT_RIGHT..PAGE_RIGHT).contains(&x)&&page<(count-1)/WORKSPACE_PAGE_SIZE{return Some(WorkspaceHeaderHit::NextPage);}
    if (SLOT_LEFT..SLOT_RIGHT).contains(&x){
        let slot=page*WORKSPACE_PAGE_SIZE+((x-SLOT_LEFT)/SLOT_WIDTH) as usize;
        return (slot<count).then_some(WorkspaceHeaderHit::Slot(slot));
    }
    None
}

fn workspace_number(mut value:usize,storage:&mut[u8;3])->&str{
    let mut i=storage.len();
    loop{i-=1;storage[i]=b'0'+(value%10) as u8;value/=10;if value==0{break;}}
    std::str::from_utf8(&storage[i..]).expect("ASCII workspace digits")
}

pub fn workspace_header(font:&fontdue::Font,scale:u32,clock:&str,workspace:usize,page:usize)->Pixmap{
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    use crate::policy::{WorkspaceBank,workspaces_per_bank};
    let mut p=Pixmap::new(400*scale,64*scale).unwrap();let c=Palette::new(crate::theme::system_theme());
    let width=clock.chars().map(|ch|font.metrics(ch,18.).advance_width).sum::<f32>();
    text(&mut p,font,clock,200-(width/2.) as i32,24,18.,c.text);
    let bank=match WorkspaceBank::of(workspace){
        Some(WorkspaceBank::Normal)=>"Normal",Some(WorkspaceBank::Special)=>"Special",None=>return p,
    };
    let count=workspaces_per_bank();
    let page=page.min((count-1)/WORKSPACE_PAGE_SIZE);
    let bank_width=bank.chars().map(|ch|font.metrics(ch,15.).advance_width).sum::<f32>();
    text(&mut p,font,bank,((BANK_LEFT+BANK_RIGHT) as f32*0.5-bank_width*0.5).round() as i32,53,15.,c.text);
    if page>0{text(&mut p,font,"‹",((BANK_RIGHT+SLOT_LEFT)*0.5) as i32-4,53,15.,c.text);}
    if page<(count-1)/WORKSPACE_PAGE_SIZE{text(&mut p,font,"›",((SLOT_RIGHT+PAGE_RIGHT)*0.5) as i32-4,53,15.,c.text);}
    let first=page*WORKSPACE_PAGE_SIZE;
    for slot in first..(first+WORKSPACE_PAGE_SIZE).min(count){
        let x=SLOT_LEFT as f32+SLOT_WIDTH as f32*(slot-first) as f32;
        let selected=WorkspaceBank::slot_of(workspace)==Some(slot);
        let mut storage=[0;3];let label=workspace_number(slot+1,&mut storage);
        let size=if slot>=99{10.}else{14.};
        let width=label.chars().map(|ch|font.metrics(ch,size).advance_width).sum::<f32>();
        text(&mut p,font,label,(x+(SLOT_WIDTH as f32-width)*0.5).round() as i32,53,size,if selected{c.text}else{c.muted});
        if selected{round(&mut p,x+4.,58.,SLOT_WIDTH as f32-8.,2.,1.,c.accent);}
    }
    p
}

#[test]
fn workspace_header_hits_match_ten_visible_slots_and_paging(){
    use WorkspaceHeaderHit::*;
    assert_eq!(workspace_header_hit(85.,48.,0),Some(Bank));
    for i in 0..10{assert_eq!(workspace_header_hit(SLOT_LEFT+SLOT_WIDTH*(i as f64+0.5),48.,0),Some(Slot(i)));}
    assert_eq!(workspace_header_hit(122.,48.,0),None);
    assert_eq!(workspace_header_hit(337.,48.,0),None);
    assert_eq!(workspace_header_hit(200.,20.,0),None);
    assert_eq!(workspace_header_hit_count(337.,48.,0,23),Some(NextPage));
    assert_eq!(workspace_header_hit_count(122.,48.,2,23),Some(PreviousPage));
    assert_eq!(workspace_header_hit_count(140.,48.,2,23),Some(Slot(20)));
    assert_eq!(workspace_header_hit_count(180.,48.,2,23),Some(Slot(22)));
    assert_eq!(workspace_header_hit_count(200.,48.,2,23),None);
    assert_eq!(workspace_header_hit_count(337.,48.,2,23),None);
    assert_eq!(workspace_header_hit_count(140.,48.,3,23),None);
    let mut storage=[0;3];assert_eq!(workspace_number(256,&mut storage),"256");
}
pub fn clock_height(len: usize) -> u32 {
    456.max(136 + 62 * len.saturating_sub(4) as u32)
}
fn clock_face(p: &mut Pixmap, font: &fontdue::Font, page: usize, field: usize, rows: &[&str]) {
    let c = Palette::new(crate::theme::system_theme());
    let card = c.roles.button;
    let active = c.roles.selected();
    let ink = role(|theme|theme.selected_text);
    let center = |p: &mut Pixmap, s: &str, x: i32, y: i32, size: f32, color| {
        let width = s
            .chars()
            .map(|ch| font.metrics(ch, size).advance_width)
            .sum::<f32>();
        text(p, font, s, x - (width / 2.).round() as i32, y, size, color)
    };
    symbol(p, "back", 30., 32., c.text);
    round(p, 72., 12., 552., 40., 13., card);
    for (i, label) in ["Clock", "Alarm", "Timer", "Stopwatch"].iter().enumerate() {
        let x = 72 + 138 * i as i32;
        if i == page {
            surface(p, [x as f32 + 2., 14., 134., 36.], true);
        }
        let color = if page == i { c.accent } else { c.muted };
        let width = label
            .chars()
            .map(|ch| font.metrics(ch, 15.).advance_width)
            .sum::<f32>();
        symbol(
            p,
            ["Clock & timers", "alarm", "hourglass", "stopwatch"][i],
            x as f32 + 56. - width / 2.,
            32.,
            color,
        );
        center(p, label, x + 82, 37, 15., color);
    }
    round(
        p,
        372.,
        72.,
        252.,
        clock_height(rows.len()) as f32 - 90.,
        14.,
        role(|theme|theme.view),
    );
    text(
        p,
        font,
        if page == 3 { "Laps" } else { "Upcoming" },
        389,
        102,
        17.,
        c.text,
    );
    if rows[2] != "1 / 1" {
        center(p, rows[2], 507, 101, 12., c.muted);
        symbol(p, "back", 552., 96., c.accent);
        symbol(p, "next", 595., 96., c.accent);
    }
    if rows.len() == 4 {
        symbol(p, "Clock & timers", 498., 224., c.muted);
        center(
            p,
            if page == 3 {
                "No laps yet"
            } else {
                "Nothing scheduled"
            },
            498,
            265,
            16.,
            c.text,
        );
        center(
            p,
            if page == 3 {
                "Tap Lap while running"
            } else {
                "Add an alarm or timer"
            },
            498,
            291,
            14.,
            c.muted,
        );
    }
    for (i, row) in rows[4..].iter().enumerate() {
        let y = 120 + i as i32 * 62;
        let (a, b) = row.split_once('|').unwrap_or((row, ""));
        surface(p, [384., y as f32, 228., 56.], false);
        text(p, font, a, 397, y + 23, 17., c.text);
        text(p, font, b, 397, y + 44, 14., c.muted);
        if page != 3 {
            symbol(p, "cross", 594., (y + 28) as f32, c.muted);
        }
    }
    match page {
        0 => {
            round(p, 89., 78., 200., 200., 100., card);
            let point = |v: f32, r: f32| {
                let a = v * std::f32::consts::TAU;
                (189. + r * a.sin(), 178. - r * a.cos())
            };
            for i in 0..60 {
                let (x, y) = point(i as f32 / 60., 89.);
                let r = if i % 5 == 0 { 2.6 } else { 1. };
                round(
                    p,
                    x - r,
                    y - r,
                    2. * r,
                    2. * r,
                    r,
                    if i % 5 == 0 { c.text } else { c.muted },
                );
            }
            let mut time = rows[0]
                .split(':')
                .map(|v| v.parse::<f32>().unwrap_or_default());
            let (h, m, s) = (
                time.next().unwrap_or_default(),
                time.next().unwrap_or_default(),
                time.next().unwrap_or_default(),
            );
            for (v, length, width, color) in [
                ((h + m / 60.) / 12., 48., 6., c.text),
                ((m + s / 60.) / 60., 72., 4., c.text),
                (s / 60., 78., 2., c.accent),
            ] {
                let (x, y) = point(v, length);
                let mut b = PathBuilder::new();
                b.move_to(189., 178.);
                b.line_to(x, y);
                let stroke = tiny_skia::Stroke {
                    width,
                    line_cap: tiny_skia::LineCap::Round,
                    ..Default::default()
                };
                let scale = raster_scale(p);
                draw_stroke(p,
                    b.finish().unwrap(),
                    color,
                    &stroke,
                    tiny_skia::Transform::from_scale(scale, scale));
            }
            round(p, 184., 173., 10., 10., 5., c.accent);
            center(p, rows[0], 189, 321, 36., c.text);
            center(p, rows[1], 189, 350, 16., c.muted);
        }
        1 | 2 => {
            center(
                p,
                if rows[3].is_empty() { rows[1] } else { rows[3] },
                189,
                111,
                19.,
                if rows[3].is_empty() { c.text } else { c.accent },
            );
            let left = if page == 1 { 81 } else { 27 };
            for (i, n) in rows[0].split(':').enumerate() {
                let x = left + i as i32 * 108 + 54;
                round(
                    p,
                    x as f32 - 46.,
                    136.,
                    92.,
                    160.,
                    16.,
                    if field == i { active } else { card },
                );
                symbol(p, "up", x as f32, 160., c.accent);
                center(p, n, x, 223, 42., c.text);
                center(p, ["hours", "minutes", "seconds"][i], x, 245, 13., c.muted);
                symbol(p, "down", x as f32, 272., c.accent);
            }
            if page == 2 {
                for (i, n) in ["1 min", "5 min", "15 min", "25 min"].iter().enumerate() {
                    let x = 68 + i as i32 * 80;
                    round(p, x as f32 - 36., 310., 72., 36., 12., card);
                    center(p, n, x, 334, 14., c.text);
                }
            } else {
                center(
                    p,
                    "Select a field and type, or use the arrows",
                    189,
                    334,
                    14.,
                    c.muted,
                );
            }
        }
        _ => {
            center(p, rows[1], 189, 162, 17., c.accent);
            center(p, rows[0], 189, 239, 47., c.text);
            center(
                p,
                "Hours    ·    Minutes    ·    Seconds",
                189,
                280,
                15.,
                c.muted,
            );
        }
    }
    let (main, extra) = match page {
        0 => ("Set alarm", "New timer"),
        1 => ("Set alarm", ""),
        2 => ("Start timer", ""),
        _ if rows[1] == "Running" => ("Pause", "Lap"),
        _ if rows[1] == "Paused" => ("Resume", "Reset"),
        _ => ("Start", "Reset"),
    };
    let single = extra.is_empty();
    round(
        p,
        28.,
        372.,
        if single { 322. } else { 154. },
        52.,
        15.,
        c.accent,
    );
    center(p, main, if single { 189 } else { 105 }, 404, 17., ink);
    if !single {
        round(p, 198., 372., 152., 52., 15., active);
        center(p, extra, 274, 404, 17., c.text);
    }
}

#[test]
fn short_labels_include_the_ellipsis_in_the_width() {
    let Some(font) = font() else { return };
    let width = |s: &str| s.chars().map(|ch| font.metrics(ch, 15.).advance_width).sum::<f32>();
    let limit = width("WWWW");
    assert!(matches!(short(&font, "WWWW", 15., limit), Cow::Borrowed("WWWW")));
    assert_eq!(short(&font, "a\tb", 15., 100.), "a b");
    let label = short(&font, "WWWWW", 15., limit);
    assert!(label.ends_with('…') && width(&label) <= limit);
    assert!(short(&font, "W", 15., 0.).is_empty());
}

#[test]
fn scrolling_does_not_change_the_notification_header() {
    let Some(font) = font() else { return };
    let rows = [("Title".into(), "Body".into()), ("Next".into(), "".into())];
    for s in [1, 2] {
        let render = |offset| history_panel(400, &font, s, 110, true, &rows, &[], "", offset, false, 0, 104);
        let (first, scrolled) = (render(0), render(40));
        let end = (first.width() * history_header(false) * s * 4) as usize;
        assert!(first.data()[..end] == scrolled.data()[..end]);
        assert_eq!(first.pixel(0, 0).unwrap().alpha(), first.pixel(0, 60 * s).unwrap().alpha());
    }
}

#[test]
fn history_borrows_plain_lines_and_preserves_wrapping() {
    for (expanded, cols) in [(false, 34), (true, 70)] {
        let full = "界".repeat(cols);
        let input = format!("{full}\r\nA\rB\n界X\nignored");
        let lines = history_lines(&input, expanded);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].display(), full);
        assert_eq!(lines[1].display(), "AB");
        assert_eq!(lines[2].display(), "界…");
        assert!(matches!(history_lines("plain", expanded)[0].display(), Cow::Borrowed("plain")));
        assert_eq!(history_row_height("\r", "\r", expanded), 43);
    }
}

#[test]
fn history_measure_matches_wrapping() {
    for expanded in [false, true] {
        for s in ["a\nb".repeat(1000), "宽".repeat(10000), "\n".repeat(1000)] {
            let lines = history_lines(&s, expanded);
            assert_eq!(lines.len(), 3);
            assert!(lines[2].display().ends_with('…'));
            assert!(!lines.spilled());
            assert_eq!(history_row_height(&s, "", expanded), 81);
        }
        assert_eq!(history_row_height("short", "", expanded), 43);
    }
}
#[test]
fn slider_endpoints() {
    for i in (0..4).chain(7..=18).chain([20]) {
        let (a, b, _) = slider_range(i);
        assert_eq!(slider_value(i, 628.), a);
        assert_eq!(slider_value(i, 880.), b);
    }
}

pub fn stop_sharing_origin() -> (f32, f32) {
    (tile_x(6) as f32, control_row(6) as f32)
}
pub fn share_notice(font: &fontdue::Font, scale: u32, app: &str) -> Pixmap {
    let mut p = Pixmap::new(400 * scale, 360 * scale).unwrap();
    let c = Palette::new(crate::theme::system_theme());
    round(&mut p, 0., 0., 400., 360., 16., role(|theme|theme.edge()));
    round(&mut p, 1., 1., 398., 358., 15., c.roles.tinted(c.roles.chrome(),c.panel[3]));
    text(&mut p, font, "Choose what to share", 18, 32, 21., c.text);
    let mut lines = app.lines();
    text(
        &mut p,
        font,
        &short(font, lines.next().unwrap_or(""), 14., 358.),
        18,
        58,
        14.,
        c.muted,
    );
    let page = lines.next().unwrap_or("");
    for (i, label) in lines.enumerate() {
        let y = 76 + i as i32 * 46;
        round(&mut p, 14., y as f32, 372., 42., 9., role(|theme|theme.button));
        text(
            &mut p,
            font,
            &short(font, label, 15., 326.),
            26,
            y + 27,
            15.,
            c.text,
        );
        symbol(&mut p, "next", 366., y as f32 + 21., c.accent);
    }
    if app.lines().count() == 2 {
        text(&mut p, font, "No windows available", 24, 116, 16., c.muted);
    }
    text(&mut p, font, "Cancel", 21, 338, 15., c.text);
    if page != "1 / 1" {
        symbol(&mut p, "back", 252., 332., c.accent);
        text(&mut p, font, page, 283, 337, 14., c.text);
        symbol(&mut p, "next", 366., 332., c.accent);
    }
    p
}

struct RestoreScale(Option<f32>);
impl Drop for RestoreScale {
    fn drop(&mut self) {
        PANEL_SCALE.set(self.0);
    }
}

fn panel_scale(scale: u32) -> RestoreScale {
    RestoreScale(PANEL_SCALE.replace(Some(scale as f32)))
}
pub fn wireless_panel(
    font: &fontdue::Font,
    scale: u32,
    width: u32,
    height: u32,
    bt: bool,
    on: bool,
    status: &str,
    rows: &[(String, String)],
    selected: usize,
    first: usize,
    total: usize,
    entry: bool,
    busy: bool,
) -> Pixmap {
    #[cfg(feature = "qt-menu")]
    let _menu = MenuPaint::enter();
    let _restore = panel_scale(scale);
    let mut p = Pixmap::new(width * scale, height * scale).unwrap();
    let w = width as f32;
    let c = Palette::new(crate::theme::system_theme());

    let title = if bt { "Bluetooth" } else { "Wi-Fi" };

    symbol(&mut p, "back", 27., 31., c.accent);
    text(&mut p, font, title, 50, 38, 20., c.text);
    let mut button = |x: f32, label: &str, highlight: bool| {
        surface(&mut p, [x, 15., 120., 38.], highlight);

        text(
            &mut p,
            font,
            label,
            x as i32 + 16,
            39,
            15.,
            if busy { c.muted } else { c.text },
        );
    };
    if entry {
        button(w - 278., "Cancel", false);
        button(w - 146., "Connect", true);
    } else {
        if on {
            button(w - 278., if bt { "Pair new" } else { "Scan" }, false);
        }
        button(w - 146., if on { "Turn off" } else { "Turn on" }, !on);
    }
    text(
        &mut p,
        font,
        &short(font, status, 15., w - 52.),
        25,
        79,
        15.,
        c.muted,
    );
    for (i, (name, detail)) in rows.iter().enumerate() {
        let y = 96. + 62. * i as f32;
        let current = first + i == selected;
        let connected = detail.starts_with("Connected");
        surface(&mut p, [16., y, w - 36., 56.], current);
        if connected {
            round(&mut p, 22., y + 16., 3., 24., 1.5, role(|theme|theme.positive));
        }

        symbol(
            &mut p,
            title,
            42.,
            y + 28.,
            if connected { c.accent } else { c.muted },
        );
        text(
            &mut p,
            font,
            &short(font, name, 16., w - 345.),
            70,
            y as i32 + 23,
            16.,
            c.text,
        );
        text(
            &mut p,
            font,
            detail,
            70,
            y as i32 + 43,
            14.,
            if connected { c.accent } else { c.muted },
        );
        if !entry && !busy {
            if bt {
                text(
                    &mut p,
                    font,
                    if detail.ends_with("Trusted") {
                        "Untrust"
                    } else {
                        "Trust"
                    },
                    width as i32 - 244,
                    y as i32 + 33,
                    14.,
                    c.muted,
                );
            }
            text(
                &mut p,
                font,
                if connected {
                    "Disconnect"
                } else if bt && detail.starts_with("New") {
                    "Pair"
                } else {
                    "Connect"
                },
                width as i32 - 132,
                y as i32 + 33,
                15.,
                c.accent,
            );
        }
    }
    if on && !rows.is_empty() && total > rows.len() && height > 108 {
        let track = height as f32 - 108.;
        let thumb = (track * rows.len() as f32 / total as f32).max(20.).min(track);
        let y = 96. + (track - thumb) * first as f32 / (total - rows.len()) as f32;
        round(&mut p, w - 11., y, 5., thumb, 2., c.accent);
    }
    p
}

#[test]
fn capture_buttons_match_label() {
    let origin = capture_label_origin(100, 100, 500, 400, 1920, 1080);
    assert_eq!(origin, (140, 408));
    assert_eq!(capture_label_hit(162., 428., origin), Some(true));
    assert_eq!(capture_label_hit(438., 428., origin), Some(false));
    assert_eq!(capture_label_hit(200., 428., origin), None);
    assert_eq!(
        capture_label_origin(0, 900, 100, 1080, 1920, 1080),
        (0, 852)
    );
}
