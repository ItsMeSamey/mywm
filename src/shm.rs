//! Let NVIDIA sample large SHM windows from a directly mapped GBM buffer.
//! Import into Smithay's normal surface cache, using the same GLES context.
use smithay::{
    backend::allocator::{
        dmabuf::{Dmabuf, DmabufFlags, DmabufMapping, DmabufMappingMode, DmabufSyncFlags as Sync},
        Buffer as AllocatorBuffer, Fourcc, Modifier,
    },
    backend::{
        allocator::gbm::{GbmBufferFlags, GbmDevice},
        drm::DrmDeviceFd,
    },
};
use smithay::{
    backend::renderer::{
        gles::{GlesError, GlesFrame, GlesRenderer, GlesTarget, GlesTexture},
        sync::SyncPoint,
        utils::import_surface,
        ContextId, DebugFlags, ImportAll, ImportDma, Renderer, RendererSuper, TextureFilter,
    },
    reexports::wayland_server::{
        protocol::{wl_buffer::WlBuffer, wl_shm::Format, wl_surface::WlSurface},
        Resource,
    },
    utils::{Buffer, Physical, Rectangle, Size, Transform},
    wayland::{
        compositor::{with_states, SurfaceData},
        shm::{with_buffer_contents, BufferData, ShmBufferUserData},
    },
};
use std::cell::RefCell;
type Device = GbmDevice<DrmDeviceFd>;
type Cached = RefCell<Option<Linear>>;
#[derive(Default)]
struct Fallback(std::cell::Cell<bool>);
struct Linear {
    buffer: Dmabuf,
    mapping: DmabufMapping,
    texture: GlesTexture,
}

impl Linear {
    fn new(
        renderer: &mut GlesRenderer,
        device: &Device,
        size: Size<i32, Buffer>,
        format: Fourcc,
    ) -> Option<Self> {
        if i64::from(size.w) * i64::from(size.h) > 16 * 1024 * 1024 {
            return None;
        }
        let bo = device
            .create_buffer_object::<()>(
                size.w as u32,
                size.h as u32,
                format,
                GbmBufferFlags::LINEAR,
            )
            .ok()?;
        let stride = bo.stride();
        if bo.modifier() != Modifier::Linear || stride < size.w as u32 * 4 {
            return None;
        }
        let bytes = stride as u64 * size.h as u64;
        let mut builder = Dmabuf::builder(size, format, Modifier::Linear, DmabufFlags::empty());
        builder.add_plane(bo.fd().ok()?, 0, 0, stride);
        let buffer = builder.build()?;
        // Use only external textures. The normal path handles renderable layouts.
        if renderer
            .egl_context()
            .dmabuf_render_formats()
            .contains(&buffer.format())
        {
            return None;
        }
        let mapping = buffer.map_plane(0, DmabufMappingMode::WRITE).ok()?;
        if mapping.length() < bytes as usize {
            return None;
        }
        // The DMA-BUF Arc, not this CPU mapping, owns the copied snapshot.
        // A future retained early-release snapshot keeps its capacity counted.
        #[cfg(debug_assertions)]
        buffer.mark_owned_copy_capacity(mapping.length() as u64);
        let texture = renderer.import_dmabuf(&buffer, None).ok()?;
        Some(Self {
            buffer,
            mapping,
            texture,
        })
    }
}

#[cfg(debug_assertions)]
pub fn mapped_bytes(surface: &WlSurface) -> usize {
    with_states(surface, |s| {
        s.data_map
            .get::<Cached>()
            .and_then(|cache| cache.borrow().as_ref().map(|v| v.mapping.length()))
            .unwrap_or(0)
    })
}

pub fn release(surface: &WlSurface) -> bool {
    with_states(surface, |s| {
        s.data_map.get::<Cached>().is_some_and(|cache| cache.take().is_some())
    })
}

pub(crate) struct HiddenEviction {
    pub changed: bool,
    pub unreimportable: bool,
    #[cfg(debug_assertions)]
    pub bytes: usize,
}

/// Reclaim only compositor-owned imports. The retained Wayland buffer
/// remains attached, so a later show can reimport it without a client commit.
pub fn evict_hidden(
    renderer: &mut GlesRenderer,
    states: &SurfaceData,
    keep_dma: &impl Fn(&smithay::backend::allocator::dmabuf::WeakDmabuf) -> bool,
) -> HiddenEviction {
    use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
    let (keep, unreimportable) = states.data_map.get::<RendererSurfaceStateUserData>()
        .and_then(|data| {
            let data = data.lock().unwrap();
            let buffer = data.buffer()?;
            Some((smithay::wayland::dmabuf::get_dmabuf(buffer).ok()
                .is_some_and(|dma| keep_dma(&dma.weak())), !buffer.is_alive()))
        }).unwrap_or((false, false));
    let Some(mut changed) = renderer.evict_surface_import(states, keep) else {
        return HiddenEviction { changed: false, unreimportable, #[cfg(debug_assertions)] bytes: 0 };
    };
    let linear = states.data_map.get::<Cached>().and_then(|cache| cache.take());
    #[cfg(debug_assertions)]
    let mut bytes = 0;
    if let Some(linear) = linear {
        #[cfg(debug_assertions)]
        { bytes = linear.mapping.length(); }
        let buffer = linear.buffer.clone();
        drop(linear);
        renderer.evict_unused_dmabuf_import(&buffer);
        changed = true;
    }
    HiddenEviction { changed, unreimportable, #[cfg(debug_assertions)] bytes }
}

pub fn prepare(renderer: &mut GlesRenderer, device: &Device, surface: &WlSurface) {
    with_states(surface, |states| {
        // On failure the normal render path can still import the buffer.
        let _ = import_surface(&mut Upload(renderer, device), states);
    });
}

#[derive(Debug)]
struct Upload<'a>(&'a mut GlesRenderer, &'a Device);
impl RendererSuper for Upload<'_> {
    type Error = GlesError;
    type TextureId = GlesTexture;
    type Framebuffer<'b> = GlesTarget<'b>;
    type Frame<'f, 'b>
        = GlesFrame<'f, 'b>
    where
        'b: 'f,
        Self: 'f;
}
impl Renderer for Upload<'_> {
    fn context_id(&self) -> ContextId<GlesTexture> {
        self.0.context_id()
    }
    fn downscale_filter(&mut self, f: TextureFilter) -> Result<(), GlesError> {
        self.0.downscale_filter(f)
    }
    fn upscale_filter(&mut self, f: TextureFilter) -> Result<(), GlesError> {
        self.0.upscale_filter(f)
    }
    fn set_debug_flags(&mut self, f: DebugFlags) {
        self.0.set_debug_flags(f)
    }
    fn debug_flags(&self) -> DebugFlags {
        self.0.debug_flags()
    }
    fn render<'f, 'b>(
        &'f mut self,
        target: &'f mut GlesTarget<'b>,
        size: Size<i32, Physical>,
        transform: Transform,
    ) -> Result<GlesFrame<'f, 'b>, GlesError>
    where
        'b: 'f,
    {
        self.0.render(target, size, transform)
    }
    fn wait(&mut self, sync: &SyncPoint) -> Result<(), GlesError> {
        self.0.wait(sync)
    }
    fn cleanup_texture_cache(&mut self) -> Result<(), GlesError> {
        self.0.cleanup_texture_cache()
    }
}

const MIN_BYTES: i32 = 1024 * 1024;
fn supported(d: &BufferData, len: usize) -> bool {
    matches!(d.format, Format::Argb8888 | Format::Xrgb8888)
        && d.width > 0
        && d.height > 0
        && d.offset >= 0
        && d.stride % 4 == 0
        && i64::from(d.stride) >= i64::from(d.width) * 4
        && i64::from(d.width) * i64::from(d.height) * 4 > i64::from(MIN_BYTES)
        && i64::from(d.offset)
            + i64::from(d.height - 1) * i64::from(d.stride)
            + i64::from(d.width) * 4
            <= len as i64
}

impl ImportAll for Upload<'_> {
    fn import_buffer(
        &mut self,
        buffer: &WlBuffer,
        surface: Option<&SurfaceData>,
        damage: &[Rectangle<i32, Buffer>],
    ) -> Option<Result<GlesTexture, GlesError>> {
        let states = surface?;
        if buffer.data::<ShmBufferUserData>().is_none() {
            if let Some(c) = states.data_map.get::<Cached>() {
                c.take();
            }
            return self.0.import_buffer(buffer, surface, damage);
        }
        let fallback = states.data_map.get_or_insert(Fallback::default);
        if fallback.0.get() {
            return self.0.import_buffer(buffer, surface, damage);
        }
        let cache = states.data_map.get_or_insert(Cached::default);
        let result = with_buffer_contents(buffer, |ptr, len, d| {
            if !supported(&d, len) {
                cache.take();
                return None;
            }
            let size = (d.width, d.height).into();
            let format = if d.format == Format::Xrgb8888 {
                Fourcc::Xrgb8888
            } else {
                Fourcc::Argb8888
            };
            let mut slot = cache.borrow_mut();
            let fresh = !slot
                .as_ref()
                .is_some_and(|v| v.buffer.size() == size && v.buffer.format().code == format);
            if fresh {
                slot.take();
                *slot = Linear::new(self.0, self.1, size, format);
            }
            let Some(v) = slot.as_ref() else {
                // Unsupported maps must not retry an allocation every frame.
                fallback.0.set(true);
                return None;
            };
            let full = Rectangle::from_size(size);
            let regions = if fresh || damage.is_empty() {
                std::slice::from_ref(&full)
            } else {
                damage
            };
            let stride = v.buffer.strides().next()? as usize;
            // Native waits for the previous composed frame before queuing it.
            // Bracket CPU writes for DMA cache coherency, including partial damage.
            v.buffer.sync_plane(0, Sync::START | Sync::WRITE).ok()?;
            for region in regions {
                let Some(r) = full.intersection(*region) else {
                    continue;
                };
                let x = r.loc.x as usize * 4;
                for row in r.loc.y..r.loc.y + r.size.h {
                    let src = d.offset as usize + row as usize * d.stride as usize + x;
                    let dst = row as usize * stride + x;
                    // SAFETY: supported() validates the pool and Linear::new checks
                    // the separate destination mapping. Each row is clipped to both.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            ptr.add(src),
                            v.mapping.ptr().cast::<u8>().add(dst),
                            r.size.w as usize * 4,
                        );
                    }
                }
            }
            v.buffer.sync_plane(0, Sync::END | Sync::WRITE).ok()?;
            Some(v.texture.clone())
        });
        match result {
            Ok(Some(texture)) => Some(Ok(texture)),
            Ok(None) => {
                if cache.take().is_some() {
                    fallback.0.set(true);
                }
                self.0.import_buffer(buffer, surface, damage)
            }
            Err(e) => Some(Err(GlesError::BufferAccessError(e))),
        }
    }
}

#[test]
fn shared_memory_bounds() {
    let mut d = BufferData {
        width: 3840,
        height: 2160,
        stride: 15360,
        offset: 64,
        format: Format::Xrgb8888,
    };
    let len = 15360 * 2160 + 64;
    assert!(supported(&d, len));
    assert!(!supported(&d, len - 1));
    d.stride -= 4;
    assert!(!supported(&d, len));
    d.width = i32::MAX;
    assert!(!supported(&d, len));
}

#[test]
#[ignore = "requires MYWM_TEST_RENDER_NODE with linear external DMA-BUF support"]
fn shared_texture_readback() -> Result<(), Box<dyn std::error::Error>> {
    use smithay::backend::{
        allocator::gbm::GbmDevice,
        egl::{EGLContext, EGLDisplay},
        renderer::{Bind, Frame, Offscreen},
    };
    let node = std::env::var("MYWM_TEST_RENDER_NODE")?;
    let fd: std::os::fd::OwnedFd = std::fs::File::options()
        .read(true)
        .write(true)
        .open(node)?
        .into();
    let device = GbmDevice::new(DrmDeviceFd::new(smithay::utils::DeviceFd::from(fd)))?;
    // SAFETY: the GBM device outlives the current renderer on this test thread.
    let display = unsafe { EGLDisplay::new(device.clone())? };
    let mut renderer = unsafe { GlesRenderer::new(EGLContext::new(&display)?)? };
    let mut out: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, (4, 4).into())?;
    let rect = Rectangle::from_size((4, 4).into());
    for size in [(1024, 1024), (1917, 1079), (3840, 2160)] {
        for format in [Fourcc::Xrgb8888, Fourcc::Argb8888] {
            let v = Linear::new(&mut renderer, &device, size.into(), format)
                .ok_or("external import failed")?;
            for value in [18u8, 113, 229] {
                v.buffer.sync_plane(0, Sync::START | Sync::WRITE)?;
                // SAFETY: this test owns the complete mapping and waits after each draw.
                unsafe {
                    std::ptr::write_bytes(v.mapping.ptr().cast::<u8>(), value, v.mapping.length());
                }
                v.buffer.sync_plane(0, Sync::END | Sync::WRITE)?;
                let mut target = renderer.bind(&mut out)?;
                let mut frame = renderer.render(&mut target, rect.size, Transform::Normal)?;
                frame.clear([0., 0., 0., 0.].into(), &[rect])?;
                Frame::render_texture_from_to(
                    &mut frame,
                    &v.texture,
                    Rectangle::from_size((size.0 as f64, size.1 as f64).into()),
                    rect,
                    &[rect],
                    &[],
                    Transform::Normal,
                    1.,
                )?;
                frame.finish()?.wait()?;
                let (rgba, _) = crate::render::read_pixels(&mut renderer, &target, rect, true)?;
                drop(target);
                let alpha = if format == Fourcc::Xrgb8888 {
                    255
                } else {
                    value
                };
                assert_eq!(rgba, [value, value, value, alpha].repeat(16));
            }
            drop(v);
            renderer.cleanup_texture_cache()?;
        }
    }
    Ok(())
}
