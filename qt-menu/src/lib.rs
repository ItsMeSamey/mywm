//! Synchronous Qt raster calls. No QGuiApplication, platform plugin or retained images.
use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use std::sync::OnceLock;
use tiny_skia::{Paint, Path, Pixmap, Transform};
use tiny_skia_path::PathVerb;

#[repr(C)]
struct Image {
    data: *mut u8,
    width: i32,
    height: i32,
}

impl Image {
    fn target(p: &mut Pixmap) -> Self {
        Self {
            data: p.data_mut().as_mut_ptr(),
            width: p.width() as i32,
            height: p.height() as i32,
        }
    }
}

struct Qt {
    rect: unsafe extern "C" fn(Image, *const f32, f32, *const u8),
    path: unsafe extern "C" fn(
        Image,
        *const u8,
        usize,
        *const tiny_skia::Point,
        *const f32,
        f32,
        *const u8,
    ),
    image: unsafe extern "C" fn(Image, *const u8, i32, i32, *const f32),
    _library: Library,
}

static QT: OnceLock<Option<Qt>> = OnceLock::new();

fn qt() -> Option<&'static Qt> {
    QT.get_or_init(|| {
        // Resolve every entry point before painting. Keep the library mapped
        // for the lifetime of its function pointers, including worker calls.
        let loaded = unsafe {
            Library::open(Some("libmywm_menu.so"), RTLD_NOW | RTLD_LOCAL).and_then(|lib| {
                Ok(Qt {
                    rect: *lib.get(b"menu_rect\0")?,
                    path: *lib.get(b"menu_path\0")?,
                    image: *lib.get(b"menu_image\0")?,
                    _library: lib,
                })
            })
        };
        loaded
            .inspect_err(|e| eprintln!("Qt menu unavailable, using tiny-skia: {e}"))
            .ok()
    })
    .as_ref()
}

fn paint([r, g, b, a]: [u8; 4]) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, a);
    paint
}

// Pixmap owns tightly packed premultiplied RGBA. Qt borrows each slice only
// for the duration of the call, with exclusive access to the destination.
pub fn rect(dst: &mut Pixmap, rect: [f32; 4], scale: f32, color: [u8; 4]) {
    let Some(qt) = qt() else {
        let [x, y, w, h] = rect;
        if let Some(bounds) = tiny_skia::Rect::from_xywh(x, y, w, h) {
            dst.fill_rect(
                bounds,
                &paint(color),
                Transform::from_scale(scale, scale),
                None,
            );
        }
        return;
    };
    unsafe { (qt.rect)(Image::target(dst), rect.as_ptr(), scale, color.as_ptr()) }
}

pub fn stroke(dst: &mut Pixmap, path: &Path, m: Transform, width: f32, color: [u8; 4]) {
    let Some(qt) = qt() else {
        let style = tiny_skia::Stroke {
            width,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        };
        return dst.stroke_path(path, &paint(color), &style, m, None);
    };
    let matrix = [m.sx, m.ky, m.kx, m.sy, m.tx, m.ty];
    // Never assume the Rust enum has a stable C representation.
    let verbs: smallvec::SmallVec<[u8; 64]> = path
        .verbs()
        .iter()
        .map(|v| match v {
            PathVerb::Move => 0,
            PathVerb::Line => 1,
            PathVerb::Quad => 2,
            PathVerb::Cubic => 3,
            PathVerb::Close => 4,
        })
        .collect();
    unsafe {
        (qt.path)(
            Image::target(dst),
            verbs.as_ptr(),
            verbs.len(),
            path.points().as_ptr(),
            matrix.as_ptr(),
            width,
            color.as_ptr(),
        )
    }
}

pub fn image(dst: &mut Pixmap, src: &Pixmap, m: Transform) {
    let Some(qt) = qt() else {
        let style = tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bilinear,
            ..Default::default()
        };
        return dst.draw_pixmap(0, 0, src.as_ref(), &style, m, None);
    };
    let matrix = [m.sx, m.ky, m.kx, m.sy, m.tx, m.ty];
    unsafe {
        (qt.image)(
            Image::target(dst),
            src.data().as_ptr(),
            src.width() as i32,
            src.height() as i32,
            matrix.as_ptr(),
        )
    }
}

#[test]
fn lazy_menu_paints_with_or_without_qt() {
    assert!(QT.get().is_none());
    let mut icon = Pixmap::new(8, 8).unwrap();
    rect(&mut icon, [1., 1., 2., 2.], 2., [255, 0, 0, 128]);
    assert!(QT.get().is_some());
    let mut dst = Pixmap::new(16, 16).unwrap();
    image(&mut dst, &icon, Transform::from_translate(3., 2.));
    let c = dst.pixel(5, 4).unwrap();
    assert_eq!([c.red(), c.green(), c.blue(), c.alpha()], [128, 0, 0, 128]);
    assert_eq!(dst.pixel(4, 4).unwrap().alpha(), 0);
    let mut path = tiny_skia::PathBuilder::new();
    path.move_to(2., 12.);
    path.line_to(12., 12.);
    stroke(
        &mut dst,
        &path.finish().unwrap(),
        Transform::identity(),
        2.,
        [255; 4],
    );
    assert_eq!(dst.pixel(7, 12).unwrap().alpha(), 255);
}
