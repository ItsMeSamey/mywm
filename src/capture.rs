use std::{io, path::PathBuf};
pub fn region(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    scale: f64,
    width: u32,
    height: u32,
) -> Option<(u32, u32, u32, u32)> {
    let x = (ax.min(bx) * scale).floor().clamp(0., width as f64) as u32;
    let y = (ay.min(by) * scale).floor().clamp(0., height as f64) as u32;
    let r = (ax.max(bx) * scale).ceil().clamp(0., width as f64) as u32;
    let b = (ay.max(by) * scale).ceil().clamp(0., height as f64) as u32;
    (r > x && b > y).then(|| (x, y, r - x, b - y))
}
pub fn save(
    bytes: &[u8],
    width: u32,
    height: u32,
    flipped: bool,
    (x, y, w, h): (u32, u32, u32, u32),
) -> io::Result<PathBuf> {
    let rgb = crop_rgb(bytes, width, height, flipped, (x, y, w, h))?;
    save_rgb(&rgb, w, h)
}
fn rgba_len(w: u32, h: u32) -> Option<usize> {
    (w as usize).checked_mul(h as usize)?.checked_mul(4)
}

fn pixel_buffer(len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| io::ErrorKind::OutOfMemory)?;
    Ok(bytes)
}

pub fn crop_rgb(
    bytes: &[u8],
    width: u32,
    height: u32,
    flipped: bool,
    (x, y, w, h): (u32, u32, u32, u32),
) -> io::Result<Vec<u8>> {
    if w == 0
        || h == 0
        || x.checked_add(w).is_none_or(|r| r > width)
        || y.checked_add(h).is_none_or(|b| b > height)
        || rgba_len(width, height) != Some(bytes.len())
    {
        return Err(io::Error::other("invalid screenshot buffer"));
    }
    // The validated RGBA source bounds the smaller RGB crop.
    let mut rgb = pixel_buffer(w as usize * h as usize * 3)?;
    for row in 0..h {
        let sy = if flipped {
            height - 1 - y - row
        } else {
            y + row
        };
        let start = (sy as usize * width as usize + x as usize) * 4;
        for px in bytes[start..start + w as usize * 4].chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
    }
    Ok(rgb)
}
// Keep png's whole-image compression and stored-block fallback for byte
// compatibility. This handles the output allocation, not codec internals.
#[derive(Default)]
struct PngOutput(Vec<u8>);
impl io::Write for PngOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.0.capacity() - self.0.len() {
            // Leave space for the chunk CRC and IEND after a large IDAT.
            self.0.try_reserve_exact(bytes.len().saturating_add(16))
                .map_err(|_| io::ErrorKind::OutOfMemory)?;
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn png_error(error: png::EncodingError) -> io::Error {
    match error {
        png::EncodingError::IoError(e) => e,
        other => io::Error::other(other),
    }
}

pub fn encode_rgb(rgb: &[u8], w: u32, h: u32) -> io::Result<Vec<u8>> {
    let mut out = PngOutput::default();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().map_err(png_error)?;
        writer.write_image_data(rgb).map_err(png_error)?;
        writer.finish().map_err(png_error)?;
    }
    Ok(out.0)
}
pub fn save_rgb(rgb: &[u8], w: u32, h: u32) -> io::Result<PathBuf> {
    let png = encode_rgb(rgb, w, h)?;
    save_png(&png)
}
pub fn save_png(png: &[u8]) -> io::Result<PathBuf> {
    let dir =
        PathBuf::from(std::env::var_os("HOME").ok_or_else(|| io::Error::other("missing HOME"))?)
            .join("Pictures/Screenshots");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!(
        "{}.png",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos()
    ));
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    use std::io::Write;
    file.write_all(png)?;
    file.as_file().sync_all()?;
    file.persist(&path).map_err(|e| e.error)?;
    Ok(path)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scaled_region() {
        assert_eq!(
            region(30., 40., 10., 20., 2., 100, 100),
            Some((20, 40, 40, 40))
        );
        assert_eq!(
            region(-5., -5., 100., 100., 1., 50, 50),
            Some((0, 0, 50, 50))
        );
        assert_eq!(region(2., 2., 2., 2., 1., 50, 50), None);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Drag {
    pub origin: (f64, f64),
    pub rect: (f64, f64, f64, f64),
    pub edges: u8,
}
impl Drag {
    pub fn begin(pos: (f64, f64), rect: Option<(f64, f64, f64, f64)>) -> Self {
        if let Some((a, b, c, d)) = rect {
            let (l, t, r, b) = (a.min(c), b.min(d), a.max(c), b.max(d));
            let (x, y) = pos;
            if x >= l - 8. && x <= r + 8. && y >= t - 8. && y <= b + 8. {
                let mut e = 0;
                if (x - l).abs() <= 8. {
                    e |= 1;
                } else if (x - r).abs() <= 8. {
                    e |= 2;
                }
                if (y - t).abs() <= 8. {
                    e |= 4;
                } else if (y - b).abs() <= 8. {
                    e |= 8;
                }
                return Self {
                    origin: pos,
                    rect: (l, t, r, b),
                    edges: e,
                };
            }
        }
        Self {
            origin: pos,
            rect: (pos.0, pos.1, pos.0, pos.1),
            edges: 10,
        }
    }
    pub fn update(self, pos: (f64, f64), width: f64, height: f64) -> (f64, f64, f64, f64) {
        let (mut l, mut t, mut r, mut b) = self.rect;
        let (dx, dy) = (pos.0 - self.origin.0, pos.1 - self.origin.1);
        if self.edges == 0 {
            let dx = dx.clamp(-l, (width - r).max(-l));
            let dy = dy.clamp(-t, (height - b).max(-t));
            l += dx;
            r += dx;
            t += dy;
            b += dy;
        } else {
            if self.edges & 1 != 0 {
                l += dx;
            }
            if self.edges & 2 != 0 {
                r += dx;
            }
            if self.edges & 4 != 0 {
                t += dy;
            }
            if self.edges & 8 != 0 {
                b += dy;
            }
        }
        (
            l.clamp(0., width),
            t.clamp(0., height),
            r.clamp(0., width),
            b.clamp(0., height),
        )
    }
}
#[cfg(test)]
mod drag_tests {
    use super::*;
    #[test]
    fn move_resize() {
        let d = Drag::begin((50., 50.), Some((10., 10., 90., 90.)));
        assert_eq!(d.update((100., 100.), 100., 100.), (20., 20., 100., 100.));
        let d = Drag::begin((90., 90.), Some((10., 10., 90., 90.)));
        assert_eq!(d.update((70., 80.), 100., 100.), (10., 10., 70., 80.));
    }
}

#[cfg(test)]
mod png_tests {
    use super::*;
    #[test]
    fn lossless_and_flipped() {
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let rgb = crop_rgb(&rgba, 2, 2, true, (0, 0, 2, 2)).unwrap();
        assert_eq!(&rgb[..3], &[0, 0, 255]);
        let png = encode_rgb(&rgb, 2, 2).unwrap();
        let mut r = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut out = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut out).unwrap();
        assert_eq!(&out[..info.buffer_size()], &rgb);
    }
}

pub fn normalize_rgba(bytes: &[u8], w: u32, h: u32, flipped: bool) -> io::Result<Vec<u8>> {
    if rgba_len(w, h) != Some(bytes.len()) {
        return Err(io::Error::other("invalid snapshot"));
    }
    let mut rgba = pixel_buffer(bytes.len())?;
    rgba.extend_from_slice(bytes);
    if flipped {
        flip_rgba(&mut rgba, w, h)?;
    }
    Ok(rgba)
}

/// Reverse readback rows without allocating another full snapshot.
pub fn flip_rgba(rgba: &mut [u8], w: u32, h: u32) -> io::Result<()> {
    if rgba_len(w, h) != Some(rgba.len()) {
        return Err(io::Error::other("invalid snapshot"));
    }
    if !rgba.is_empty() {
        let stride = w as usize * 4;
        for y in 0..h as usize / 2 {
            let opposite = h as usize - 1 - y;
            let (a, b) = rgba.split_at_mut(opposite * stride);
            a[y * stride..(y + 1) * stride].swap_with_slice(&mut b[..stride]);
        }
    }
    Ok(())
}
#[cfg(test)]
mod frozen_tests {
    use super::*;
    #[test]
    fn snapshot_is_immutable_and_crop_oriented() {
        let mut live = vec![
            0, 0, 255, 255, 255, 255, 255, 255, 255, 0, 0, 255, 0, 255, 0, 255,
        ];
        let snapshot = normalize_rgba(&live, 2, 2, true).unwrap();
        live.fill(99);
        assert_eq!(
            crop_rgb(&snapshot, 2, 2, false, (0, 0, 1, 2)).unwrap(),
            vec![255, 0, 0, 0, 0, 255]
        );
        assert_eq!(
            crop_rgb(&snapshot, 2, 2, false, (1, 0, 1, 2)).unwrap(),
            vec![0, 255, 0, 255, 255, 255]
        );
    }
}

pub struct Frame<T = Vec<u8>> {
    pub rgba: T,
    pub width: u32,
    pub height: u32,
    pub flipped: bool,
    pub crop: (u32, u32, u32, u32),
    pub copies: usize,
    pub remote: Option<u64>,
    /// Local clipboard screenshots must not cross a lock boundary while
    /// queued or encoding. Remote IPC capture already has its request ID.
    pub clipboard_lock_epoch:u64,
}
pub type SharedFrame = Frame<std::sync::Arc<Vec<u8>>>;

impl<T: std::ops::Deref> Frame<T>
where
    T::Target: AsRef<[u8]>,
{
    pub fn encode(self) -> io::Result<Vec<u8>> {
        let (_, _, w, h) = self.crop;
        let rgb = crop_rgb(self.rgba.deref().as_ref(), self.width, self.height, self.flipped, self.crop)?;
        drop(self.rgba);
        encode_rgb(&rgb, w, h)
    }
}
