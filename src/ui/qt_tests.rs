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
