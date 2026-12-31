//! Synchronous Qt raster calls. No QGuiApplication, platform plugin or retained images.
use tiny_skia::{Path, Pixmap, Transform};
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

extern "C" {
    fn menu_rect(dst: Image, rect: *const f32, scale: f32, color: *const u8);
    fn menu_path(
        dst: Image,
        verbs: *const u8,
        len: usize,
        points: *const tiny_skia::Point,
        matrix: *const f32,
        width: f32,
        color: *const u8,
    );
    fn menu_image(dst: Image, data: *const u8, w: i32, h: i32, transform: *const f32);
}

// Pixmap owns tightly packed premultiplied RGBA. Qt borrows each slice only
// for the duration of the call, with exclusive access to the destination.
pub fn rect(dst: &mut Pixmap, rect: [f32; 5], scale: f32, color: [u8; 4]) {
    unsafe { menu_rect(Image::target(dst), rect.as_ptr(), scale, color.as_ptr()) }
}

pub fn stroke(dst: &mut Pixmap, path: &Path, m: Transform, width: f32, color: [u8; 4]) {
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
        menu_path(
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
    let matrix = [m.sx, m.ky, m.kx, m.sy, m.tx, m.ty];
    unsafe {
        menu_image(
            Image::target(dst),
            src.data().as_ptr(),
            src.width() as i32,
            src.height() as i32,
            matrix.as_ptr(),
        )
    }
}
