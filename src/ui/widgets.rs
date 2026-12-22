//! Stateless desktop controls in logical pixels. Draw directly into the parent surface.
use super::{round, Palette, Pixmap};
pub(super) const SURFACE: [u8; 4] = [40, 46, 59, 255];
pub(super) const SELECTED: [u8; 4] = [43, 72, 111, 255];
const EDGE: [u8; 4] = [65, 74, 92, 255];
pub(super) fn card(p: &mut Pixmap, [x, y, w, h]: [f32; 4], selected: bool) {
    let r = (h * 0.3).min(12.);
    round(
        p,
        x,
        y,
        w,
        h,
        r,
        if selected { [102, 157, 227, 255] } else { EDGE },
    );
    round(
        p,
        x + 1.,
        y + 1.,
        w - 2.,
        h - 2.,
        r - 1.,
        if selected { SELECTED } else { SURFACE },
    );
}
pub(super) fn slider(p: &mut Pixmap, [x, y, w]: [f32; 3], value: Option<f32>, accent: [u8; 4]) {
    round(p, x, y - 3., w, 6., 3., [80, 91, 112, 255]);
    if let Some(f) = value {
        let dx = w * f.clamp(0., 1.);
        if dx > 0. {
            round(p, x, y - 3., dx, 6., dx.min(6.) / 2., accent);
        }
        round(p, x + dx - 8., y - 8., 16., 16., 8., [19, 26, 39, 255]);
        round(p, x + dx - 6., y - 6., 12., 12., 6., accent);
    }
}
pub(super) fn switch(p: &mut Pixmap, x: f32, y: f32, on: bool, c: Palette) {
    round(p, x, y, 44., 22., 11., if on { c.accent } else { EDGE });
    round(
        p,
        x + if on { 25. } else { 3. },
        y + 3.,
        16.,
        16.,
        8.,
        if on { [15, 33, 57, 255] } else { c.text },
    );
}

#[test]
fn slider_limits_and_unavailable() {
    let draw = |value| {
        let mut p = Pixmap::new(240, 36).unwrap();
        slider(&mut p, [50., 18., 142.], value, [136, 197, 255, 255]);
        p
    };
    assert_eq!(draw(Some(-1.)).data(), draw(Some(0.)).data());
    assert_eq!(draw(Some(2.)).data(), draw(Some(1.)).data());
    assert_ne!(draw(None).data(), draw(Some(0.)).data());
}
