//! Stateless desktop controls in logical pixels. Draw directly into the parent surface.
use super::{round, Palette, Pixmap};
#[cfg(feature = "qt-menu")]
pub(super) fn menu_edge(roles: crate::theme::SystemTheme, selected: bool) -> [u8; 4] {
    if selected { roles.mix(roles.view, roles.accent, 135) }
    else { roles.mix(roles.button, roles.text, 22) }
}

pub(super) fn card(p: &mut Pixmap, [x, y, w, h]: [f32; 4], selected: bool) {
    let roles=crate::theme::snapshot();
    #[cfg(feature = "qt-menu")]
    if super::IN_MENU.get() {
        let fill = if selected { roles.mix(roles.view, roles.accent, 48) } else { roles.button };
        round(p, x, y, w, h, 0., menu_edge(roles, selected));
        round(p, x + 1., y + 1., w - 2., h - 2., 0., fill);
        return;
    }
    let r = (h * 0.3).min(12.);
    round(
        p,
        x,
        y,
        w,
        h,
        r,
        if selected { roles.accent } else { roles.edge() },
    );
    round(
        p,
        x + 1.,
        y + 1.,
        w - 2.,
        h - 2.,
        r - 1.,
        if selected { roles.selected() } else { roles.button },
    );
}
pub(super) fn slider(p: &mut Pixmap, [x, y, w]: [f32; 3], value: Option<f32>, accent: [u8; 4]) {
    let roles=crate::theme::snapshot();
    round(p, x, y - 3., w, 6., 3., roles.edge());
    if let Some(f) = value {
        let dx = w * f.clamp(0., 1.);
        if dx > 0. {
            round(p, x, y - 3., dx, 6., dx.min(6.) / 2., accent);
        }
        round(p, x + dx - 8., y - 8., 16., 16., 8., roles.window);
        round(p, x + dx - 6., y - 6., 12., 12., 6., accent);
    }
}
pub(super) fn switch(p: &mut Pixmap, x: f32, y: f32, on: bool, c: Palette) {
    round(p, x, y, 44., 22., 11., if on { c.accent } else { c.roles.edge() });
    round(
        p,
        x + if on { 25. } else { 3. },
        y + 3.,
        16.,
        16.,
        8.,
        if on { c.roles.selected_text } else { c.text },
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
