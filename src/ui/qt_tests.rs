use super::*;

#[test]
fn menu_paint_restores_nested_scopes() {
    assert!(!IN_MENU.get());
    {
        let _outer = MenuPaint::enter();
        drop(MenuPaint::enter());
        assert!(IN_MENU.get());
    }
    assert!(!IN_MENU.get());
}

#[test]
fn menu_rectangles_keep_square_corners() {
    let _menu = MenuPaint::enter();
    let _scale = panel_scale(1);
    let mut p = Pixmap::new(12, 10).unwrap();
    round(&mut p, 1., 1., 10., 8., 4., [255; 4]);
    for (x, y) in [(1, 1), (10, 1), (1, 8), (10, 8)] {
        assert_eq!(p.pixel(x, y).unwrap().alpha(), 255);
    }
    assert_eq!(p.pixel(0, 1).unwrap().alpha(), 0);
}

#[test]
fn scaled_icon_keeps_premultiplied_rgba_and_position() {
    let _menu = MenuPaint::enter();
    let _scale = panel_scale(2);
    let mut icon = Pixmap::new(8, 8).unwrap();
    round(&mut icon, 1., 1., 2., 2., 0., [255, 0, 0, 128]);
    let mut dst = Pixmap::new(24, 24).unwrap();
    let m = Transform::from_scale(2., 2.).post_translate(6., 2.);
    draw_image(&mut dst, &icon, m, tiny_skia::FilterQuality::Bilinear);
    let c = dst.pixel(14, 10).unwrap();
    assert_eq!([c.red(), c.green(), c.blue(), c.alpha()], [128, 0, 0, 128]);
    assert_eq!(dst.pixel(8, 10).unwrap().alpha(), 0);
    assert_eq!(dst.pixel(14, 16).unwrap().alpha(), 0);
}

#[test]
fn search_outline_is_one_logical_pixel() {
    let Some(font) = font() else { return };
    let theme = crate::theme::snapshot();
    for s in [1, 2] {
        let p = app_search("", 0, false, &font, s);
        let pixel = |x, y| {
            let c = p.pixel(x, y).unwrap();
            [c.red(), c.green(), c.blue(), c.alpha()]
        };
        for i in 0..s {
            assert_eq!(pixel(2 * s + i, 32 * s), widgets::menu_edge(theme, true));
            assert_eq!(pixel(320 * s, 7 * s + i), widgets::menu_edge(theme, true));
            assert_eq!(pixel(320 * s, 56 * s + i), widgets::menu_edge(theme, true));
            assert_eq!(pixel(637 * s + i, 32 * s), widgets::menu_edge(theme, true));
        }
        assert_eq!(pixel(3 * s, 32 * s), theme.view);
        assert_eq!(pixel(320 * s, 8 * s), theme.view);
        assert_eq!(pixel(320 * s, 56 * s - 1), theme.view);
    }
}

#[test]
fn long_search_keeps_the_tail_and_leaves_status_intact() {
    let Some(font) = font() else { return };
    let prefix = "界W".repeat(256);
    for (scale, loading) in [(1, false), (2, true)] {
        let render = |q: &str| app_search(q, 123, loading, &font, scale);
        let long = render(&format!("{prefix}WWW"));
        let other = render(&format!("{prefix}iii"));
        assert!(long.data() != other.data());
        let empty = render("");
        let stride = long.width() as usize * 4;
        let status = 580 * scale as usize * 4;
        for (a, b) in long
            .data()
            .chunks_exact(stride)
            .zip(empty.data().chunks_exact(stride))
        {
            assert_eq!(&a[status..], &b[status..]);
        }
        assert!(!IN_MENU.get());
    }
}

#[test]
fn submenu_uses_requested_theme_and_keeps_search_inside_field() {
    let Some(font) = font() else { return };
    let query = format!("Clipboard history: {}", "W".repeat(80));
    for theme in [Theme::Dark, Theme::Light] {
        let roles = Palette::new(theme).roles;
        for s in [1, 2] {
            let p = menu(theme, &query, &[], 0, &font, s);
            let edge = p.pixel(0, 20 * s).unwrap();
            assert_eq!(
                [edge.red(), edge.green(), edge.blue(), edge.alpha()],
                roles.edge()
            );
            for y in 13 * s..49 * s {
                assert_eq!(p.pixel(620 * s, y), p.pixel(620 * s, 13 * s));
            }
        }
    }
}
