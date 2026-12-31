//! Single-output DRM/GBM backend. Session ownership is managed by systemd-logind.
use crate::{CalloopData, MyWm};
use smithay::{
    backend::{
        allocator::{
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Fourcc,
        },
        drm::{
            compositor::{DrmCompositor, FrameError, FrameFlags, PrimaryPlaneElement, RenderFrameError},
            exporter::gbm::GbmFramebufferExporter,
            DrmDevice, DrmDeviceFd, DrmEvent,
        },
        egl::{EGLContext, EGLDisplay},
        libinput::LibinputInputBackend,
        renderer::{
            element::surface::WaylandSurfaceRenderElement, gles::GlesRenderer, Bind, ImportDma,
        },
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::EventLoop,
        drm::control::{connector, Device, ModeTypeFlags},
        input::Libinput,
    },
    utils::{DeviceFd, Transform},
};
use std::{cell::RefCell, rc::Rc, time::Duration};
mod display_cleanup;
use display_cleanup::DisplayCleanup;
smithay::backend::renderer::element::render_elements! {
 NativeElement<='a,GlesRenderer>;
 LockBlur=&'a TextureShaderElement,
 Preview=crate::drag::Overlay,

 Surface=WaylandSurfaceRenderElement<GlesRenderer>,
 Memory=smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement<GlesRenderer>,
 Space=smithay::desktop::space::SpaceRenderElements<GlesRenderer,WaylandSurfaceRenderElement<GlesRenderer>>,
}
use smithay::backend::renderer::{
    element::texture::{TextureBuffer, TextureRenderElement},
    gles::{
        element::TextureShaderElement, GlesTexProgram, GlesTexture, Uniform, UniformName,
        UniformType,
    },
    Texture,
};
struct Backdrop {
    texture: TextureBuffer<GlesTexture>,
    source: smithay::utils::Rectangle<f64, smithay::utils::Logical>,
}

// Render clients at 1/24 resolution, then reduce the blurred image to 1/48.
fn backdrop_size(w: i32, h: i32) -> (i32, i32) {
    (((w + 47) / 48).max(3), ((h + 47) / 48).max(3))
}
fn backdrop_source(w: i32, h: i32) -> smithay::utils::Rectangle<f64, smithay::utils::Logical> {
    smithay::utils::Rectangle::new((0.5, 0.5).into(), ((w - 1) as f64, (h - 1) as f64).into())
}
#[test]
fn backdrop_samples_stay_inside_edge_texels() {
    assert_eq!(backdrop_size(3840, 2160), (80, 45));
    for (width, height) in [(1, 1), (1366, 768), (3840, 2160), (2160, 3840)] {
        let (w, h) = backdrop_size(width, height);
        let r = backdrop_source(w, h);
        assert!(r.size.w > 0. && r.size.h > 0.);
        assert_eq!(r.loc.x, 0.5);
        assert_eq!(r.loc.y, 0.5);
        assert_eq!(r.loc.x + r.size.w, w as f64 - 0.5);
        assert_eq!(r.loc.y + r.size.h, h as f64 - 0.5);
    }
}
// Render only the approved surface tree. Cropping the output could disclose
// overlapping windows, notifications or the lock screen.
fn capture_window(
    renderer: &mut GlesRenderer,
    share: &mut crate::cast::Share,
    bank: Option<mywm::policy::WorkspaceBank>,
) -> Result<(), Box<dyn std::error::Error>> {
    use smithay::backend::renderer::{
        element::{surface::render_elements_from_surface_tree, Kind},
        utils::draw_render_elements,
        Frame, Offscreen, Renderer,
    };
    let window = share.window().ok_or("missing window")?;
    let g = window.geometry();
    let size = share.size().ok_or("missing size")?;
    if g.size.is_empty() {
        return Err("unmapped".into());
    }
    let scale = (size.w as f64 / g.size.w as f64).min(size.h as f64 / g.size.h as f64);
    let pos = g.loc.to_physical_precise_round::<f64, i32>(scale);
    let origin = (
        (size.w - (g.size.w as f64 * scale).round() as i32) / 2 - pos.x,
        (size.h - (g.size.h as f64 * scale).round() as i32) / 2 - pos.y,
    );
    let elements = render_elements_from_surface_tree::<
        GlesRenderer,
        WaylandSurfaceRenderElement<GlesRenderer>,
    >(
        renderer,
        window.toplevel().ok_or("closed")?.wl_surface(),
        origin,
        scale,
        1.,
        Kind::Unspecified,
    );
    if elements.is_empty() {
        return Err("no surface".into());
    }
    if share.texture.is_none() {
        share.texture = Some(renderer.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())?);
    }
    let mut target = renderer.bind(share.texture.as_mut().unwrap())?;
    let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
    let rect = smithay::utils::Rectangle::from_size(size);
    frame.clear([0., 0., 0., 1.].into(), &[rect])?;
    draw_render_elements::<GlesRenderer, _, _>(&mut frame, scale, &elements, &[rect])?;
    frame.finish()?.wait()?;
    let (bytes, flipped) = crate::render::read_pixels(renderer, &target, rect, true)?;
    drop(target);
    if flipped {
        return Err("unsupported orientation".into());
    }
    share.send(bytes,bank);
    Ok(())
}

#[derive(Default)]
struct BlurScratch {
    scene: Option<GlesTexture>,
    result: Option<GlesTexture>,
    compute_result: Option<GlesTexture>,
}
impl BlurScratch {
    fn retire(&mut self) -> bool {
        let old = std::mem::take(self);
        old.scene.is_some() || old.result.is_some() || old.compute_result.is_some()
    }
}
fn blur_texture(
    renderer: &mut GlesRenderer,
    slot: &mut Option<GlesTexture>,
    w: i32,
    h: i32,
) -> Result<GlesTexture, smithay::backend::renderer::gles::GlesError> {
    use smithay::backend::renderer::Offscreen;
    if let Some(texture) = slot.as_mut() {
        if texture.size() == (w, h).into() && texture.is_unique_reference() {
            return Ok(texture.clone());
        }
    }
    let texture: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, (w, h).into())?;
    *slot = Some(texture.clone());
    Ok(texture)
}

struct Blur {
    direct: GlesTexProgram,
    compute: Option<crate::blur_compute::ComputeBlur>,
    // Opt-in only until the actual frame-cost/memory benchmark passes.
    scene_antialias:Option<GlesTexProgram>,
    scratch: BlurScratch,
}
// Unsupported GLES shader variants retain the old renderer automatically.
// MY_WM_SPATIAL_BLUR=0 explicitly restores the legacy single-fetch path.
fn spatial_blur_enabled(value:Option<&std::ffi::OsStr>)->bool{
    !value.is_some_and(|v|v=="0"||v=="off"||v=="false")
}
#[test]
fn spatial_blur_default_and_legacy_override(){
    use std::ffi::OsStr;
    assert!(spatial_blur_enabled(None));
    assert!(spatial_blur_enabled(Some(OsStr::new("1"))));
    for off in ["0","off","false"]{assert!(!spatial_blur_enabled(Some(OsStr::new(off))));}
}
impl Blur {
    fn new(
        renderer: &mut GlesRenderer,
    ) -> Result<Self, smithay::backend::renderer::gles::GlesError> {
        let direct = renderer.compile_custom_texture_shader(
            include_str!("backdrop.frag"),
            &[UniformName::new("step_uv", UniformType::_2f)],
        )?;
        let scene_antialias=spatial_blur_enabled(std::env::var_os("MY_WM_SPATIAL_BLUR").as_deref())
            .then(||Self::compile_scene_antialias(renderer)).flatten();
        Ok(Self {
            direct,
            scene_antialias,
            compute: crate::blur_compute::ComputeBlur::new(renderer),
            scratch: BlurScratch::default(),
        })
    }
    fn compile_scene_antialias(renderer:&mut GlesRenderer)->Option<GlesTexProgram>{
        renderer.compile_custom_texture_shader(
            include_str!("backdrop_downsample.frag"),
            &[
                UniformName::new("sample_dx",UniformType::_2f),
                UniformName::new("sample_dy",UniformType::_2f),
                UniformName::new("sample_min",UniformType::_2f),
                UniformName::new("sample_max",UniformType::_2f),
                UniformName::new("sample_taps",UniformType::_1i),
            ]).ok()
    }
    fn pass(
        renderer: &mut GlesRenderer,
        source: &GlesTexture,
        target: &mut GlesTexture,
        program: &GlesTexProgram,
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        use smithay::backend::renderer::{Frame, Renderer};
        use smithay::utils::Rectangle;
        let size = source.size();
        let dst_size = target.size();
        let mut target = renderer.bind(target)?;
        let mut frame = renderer.render(
            &mut target,
            (dst_size.w, dst_size.h).into(),
            Transform::Normal,
        )?;
        let dst = Rectangle::from_size((dst_size.w, dst_size.h).into());
        frame.render_texture_from_to(
            source,
            Rectangle::from_size((size.w as f64, size.h as f64).into()),
            dst,
            &[dst],
            &[dst],
            Transform::Normal,
            1.,
            Some(program),
            &[Uniform::new(
                "step_uv",
                [1. / size.w as f32, 1. / size.h as f32],
            )],
        )?;
        let _ = frame.finish()?;
        Ok(())
    }
    fn filter(
        &mut self,
        renderer: &mut GlesRenderer,
        scene: &GlesTexture,
    ) -> Result<GlesTexture, smithay::backend::renderer::gles::GlesError> {
        let size = scene.size();
        let (w, h) = (size.w / 2, size.h / 2);
        // The tiled compute pass avoids Smithay's per-pass setup and an
        // intermediate render target, and won the end-to-end filter benchmark
        // on both tested GPUs. Use the fragment path on older GLES drivers.
        if let Some(compute) = &self.compute {
            if let Some(result) = compute.filter(renderer, scene, &mut self.scratch.compute_result)
            {
                return Ok(result);
            }
            eprintln!("compute backdrop failed; using fragment fallback");
            self.compute = None;
            self.scratch.compute_result = None;
        }
        let mut result = blur_texture(renderer, &mut self.scratch.result, w, h)?;
        Self::pass(renderer, scene, &mut result, &self.direct)?;
        Ok(result)
    }
    fn backdrop(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        scene: &[NativeElement],
        lock: bool,
        background: [u8; 4],
    ) -> Result<Backdrop, Box<dyn std::error::Error>> {
        use smithay::{
            backend::renderer::{
                element::utils::RescaleRenderElement, utils::draw_render_elements, Frame, Renderer,
            },
            utils::Rectangle,
        };
        let scale = output.current_scale().fractional_scale();
        let size = output.current_mode().unwrap().size;
        let (w, h) = backdrop_size(size.w, size.h);
        let (w, h) = if lock {
            (2 * (w / 2).max(3), 2 * (h / 2).max(3))
        } else {
            (2 * w, 2 * h)
        };
        let mut tex = blur_texture(renderer, &mut self.scratch.scene, w, h)?;
        {
            let mut target = renderer.bind(&mut tex)?;
            let mut frame = renderer.render(&mut target, (w, h).into(), Transform::Normal)?;
            let damage = [Rectangle::from_size((w, h).into())];
            frame.clear(background.map(|v| f32::from(v) / 255.).into(), &damage)?;
            let antialias=self.scene_antialias.is_some() && (w<size.w || h<size.h);
            if antialias{
                if let Some(program)=self.scene_antialias.as_ref(){
                    frame.override_default_region_sampling_program(program.clone());
                }
            }
            let small: smallvec::SmallVec<[_; 8]> = scene
                .iter()
                .map(|e| {
                    RescaleRenderElement::from_element(
                        e,
                        (0, 0).into(),
                        (w as f64 / size.w as f64, h as f64 / size.h as f64),
                    ).with_conservative_opaque(antialias)
                })
                .collect();
            draw_render_elements::<GlesRenderer, _, _>(&mut frame, scale, &small, &damage)?;
            let _ = frame.finish()?;
        }
        let tex = self.filter(renderer, &tex)?;
        let (w, h) = (w / 2, h / 2);
        Ok(Backdrop {
            source: backdrop_source(w, h),
            // A new render-element ID invalidates old damage even when storage is recycled.
            texture: TextureBuffer::from_texture(
                renderer,
                tex,
                1,
                Transform::Normal,
                Some(vec![Rectangle::from_size((w, h).into())]),
            ),
        })
    }
}
impl Backdrop {
    fn element(&self, state: &MyWm, output: &Output) -> TextureRenderElement<GlesTexture> {
        let size = state.space.output_geometry(output).unwrap().size;
        TextureRenderElement::from_texture_buffer(
            (0., 0.),
            &self.texture,
            None,
            Some(self.source),
            Some(size),
            smithay::backend::renderer::element::Kind::Unspecified,
        )
    }
}
type SceneKey = Vec<(
    smithay::backend::renderer::element::Id,
    smithay::backend::renderer::utils::CommitCounter,
    smithay::utils::Rectangle<i32, smithay::utils::Physical>,
)>;
#[derive(PartialEq, Clone)]
struct VisibleElement {
    id: smithay::backend::renderer::element::Id,
    commit: smithay::backend::renderer::utils::CommitCounter,
    rect: smithay::utils::Rectangle<i32, smithay::utils::Physical>,
    src: smithay::utils::Rectangle<f64, smithay::utils::Buffer>,
    transform: Transform,
    alpha: f32,
}
impl VisibleElement {
    fn of<E: smithay::backend::renderer::element::Element>(element: &E, scale: f64) -> Self {
        Self {
            id: element.id().clone(),
            commit: element.current_commit(),
            rect: element.geometry(scale.into()),
            src: element.src(),
            transform: element.transform(),
            alpha: element.alpha(),
        }
    }
}

// A same-sized viewport crop can change which pixels we sample without
// advancing its buffer damage counter. The scene clear colour is sampled too.
#[derive(Default)]
struct BackdropSceneKey {
    background: Option<[u8; 4]>,
    elements: Vec<VisibleElement>,
}
impl BackdropSceneKey {
    // Capture each element once, including on a late mismatch in a busy scene.
    fn update(&mut self, background: [u8; 4], elements: impl ExactSizeIterator<Item = VisibleElement>) -> bool {
        let len = elements.len();
        let mut changed = self.background != Some(background) || self.elements.len() != len;
        self.background = Some(background);
        self.elements.truncate(len);
        for (i, element) in elements.enumerate() {
            if let Some(old) = self.elements.get_mut(i) {
                if *old != element {
                    *old = element;
                    changed = true;
                }
            } else {
                self.elements.push(element);
            }
        }
        changed
    }
    fn clear(&mut self) {
        self.background = None;
        self.elements.clear();
    }
}

#[test]
fn backdrop_scene_key_tracks_crop_transform_alpha_palette_and_reuses_unchanged_storage() {
    let base = VisibleElement {
        id: smithay::backend::renderer::element::Id::new(),
        commit: Default::default(),
        rect: smithay::utils::Rectangle::new((20, 20).into(), (120, 90).into()),
        src: smithay::utils::Rectangle::new((0., 0.).into(), (240., 180.).into()),
        transform: Transform::Normal,
        alpha: 1.,
    };
    let background = [32, 35, 38, 255];
    let other_background = [239, 240, 241, 255];
    let mut key = BackdropSceneKey::default();
    assert!(key.update(background, std::iter::once(base.clone())));
    let capacity = key.elements.capacity();
    assert_eq!(crate::render::cache_tests::count_allocations(|| {
        for _ in 0..100 {
            assert!(!key.update(background, std::iter::once(base.clone())));
        }
    }), [0, 0, 0]);
    // Crop-only viewport commit: the same surface, damage and destination
    // geometry now sample different pixels from the retained buffer.
    let mut crop = base.clone();
    crop.src.loc.x = 60.;
    assert!(key.update(background, std::iter::once(crop.clone())));
    assert!(!key.update(background, std::iter::once(crop.clone())));
    assert_eq!(key.elements.capacity(), capacity);
    let mut rotated = crop.clone();
    rotated.transform = Transform::_180;
    assert!(key.update(background, std::iter::once(rotated)));
    assert!(key.update(background, std::iter::once(crop.clone())));
    let mut translucent = crop.clone();
    translucent.alpha = 0.7;
    assert!(key.update(background, std::iter::once(translucent)));
    assert!(key.update(background, std::iter::once(crop.clone())));
    assert!(key.update(other_background, std::iter::once(crop.clone())));
    assert!(!key.update(other_background, std::iter::once(crop.clone())));
    assert!(key.update(other_background, std::iter::empty()));
    key.clear();
    assert!(key.update(other_background, std::iter::once(crop)));
    assert_eq!(key.elements.capacity(), capacity);
}
// Keep shader element IDs for unchanged rectangles. A changed texture or
// tint clears the cache first, so Smithay still damages every changed region.
fn sync_frost<R: Copy + Eq, E>(cache: &mut Vec<(R, E)>, regions: &[R], mut make: impl FnMut(R) -> E) {
    for (i, &region) in regions.iter().enumerate() {
        if cache.get(i).is_some_and(|entry| entry.0 == region) { continue; }
        if let Some(j) = cache[i..].iter().position(|entry| entry.0 == region) {
            cache.swap(i, i + j);
        } else {
            cache.insert(i, (region, make(region)));
        }
    }
    cache.truncate(regions.len());
}

#[test]
fn frost_keeps_existing_damage_ids_when_osd_or_notices_change() {
    let mut cache = Vec::with_capacity(4);
    let mut id = 0;
    let mut make = |_| { id += 1; id };
    sync_frost(&mut cache, &[1, 2], &mut make);
    sync_frost(&mut cache, &[0, 1, 2], &mut make);
    assert_eq!(cache, [(0, 3), (1, 1), (2, 2)]);
    sync_frost(&mut cache, &[1, 2], &mut make);
    assert_eq!(cache, [(1, 1), (2, 2)]);
    assert_eq!(crate::render::cache_tests::count_allocations(|| {
        sync_frost(&mut cache, &[1, 2], |_| panic!("unchanged region recreated"));
    }), [0, 0, 0]);
    cache.clear();
    sync_frost(&mut cache, &[1, 2], &mut make);
    assert_eq!(cache, [(1, 4), (2, 5)]);
}

// A new frame soon after reclaim means the workload was only briefly quiet.
// Back off repeated release/reallocate cycles, but still reclaim after real idle.
fn next_trim_delay(delay: Duration, since_trim: Duration) -> Duration {
    if since_trim < Duration::from_secs(15) {
        (delay * 2).min(Duration::from_secs(30))
    } else {
        Duration::from_secs(4)
    }
}
#[cfg(test)]
#[test]
fn trim_delay_backs_off_repeated_buffer_churn() {
    let mut delay = Duration::from_secs(4);
    for seconds in [8, 16, 30, 30] {
        delay = next_trim_delay(delay, Duration::from_secs(1));
        assert_eq!(delay, Duration::from_secs(seconds));
    }
    assert_eq!(
        next_trim_delay(delay, Duration::from_secs(16)),
        Duration::from_secs(4)
    );
}
#[cfg(test)]
#[test]
fn reset_damage_ages_keeps_held_scanout_storage() {
    use smithay::backend::allocator::{Allocator, Buffer, Format, Fourcc, Modifier, Swapchain};
    #[derive(Debug)]
    struct FakeBuffer {
        serial: usize,
        size: smithay::utils::Size<i32, smithay::utils::Buffer>,
        format: Format,
    }
    impl Buffer for FakeBuffer {
        fn size(&self) -> smithay::utils::Size<i32, smithay::utils::Buffer> {
            self.size
        }
        fn format(&self) -> Format {
            self.format
        }
        #[cfg(debug_assertions)]
        fn capacity_hint_bytes(&self)->Option<u64>{
            Some(self.size.w as u64*self.size.h as u64*4)
        }
    }
    #[derive(Default)]
    struct FakeAllocator(usize, bool);
    impl Allocator for FakeAllocator {
        type Buffer = FakeBuffer;
        type Error = std::io::Error;
        fn create_buffer(
            &mut self,
            w: u32,
            h: u32,
            code: Fourcc,
            _: &[Modifier],
        ) -> Result<FakeBuffer, Self::Error> {
            if self.1 {
                return Err(std::io::Error::from_raw_os_error(12));
            }
            self.0 += 1;
            Ok(FakeBuffer {
                serial: self.0,
                size: (w as i32, h as i32).into(),
                format: Format {
                    code,
                    modifier: Modifier::Linear,
                },
            })
        }
    }
    let mut chain = Swapchain::new(
        FakeAllocator::default(),
        3840,
        2160,
        Fourcc::Argb8888,
        vec![Modifier::Linear],
    );
    let front = chain.acquire().unwrap().unwrap();
    chain.submitted(&front);
    assert_eq!(front.serial, 1);
    assert_eq!(front.age(), 1);
    let spare = chain.acquire().unwrap().unwrap();
    assert_eq!(spare.serial, 2);
    #[cfg(debug_assertions)]
    {
        let accounting=chain.diagnostic_slots();
        assert_eq!((accounting.slots,accounting.held),(2,2));
        assert_eq!(accounting.known_capacity_bytes,2*3840*2160*4);
        assert_eq!(accounting.held_known_capacity_bytes,accounting.known_capacity_bytes);
        assert_eq!(accounting.unknown_capacity_slots,0);
        assert_eq!(accounting.format,Fourcc::Argb8888);
    }
    chain.reset_buffer_ages();
    assert_eq!(front.age(), 0);
    chain.submitted(&spare);
    drop(front);
    let reused = chain.acquire().unwrap().unwrap();
    assert_eq!(reused.serial, 1);
    assert_eq!(reused.age(), 0);
    assert_eq!(chain.allocator.0, 2);
    // The display can still swap after the allocator runs out of memory.
    drop(spare);
    chain.trim_spare_buffers();
    chain.allocator.1 = true;
    for _ in 0..8 {
        chain.reset_buffer_ages();
        let next = chain.acquire().unwrap().unwrap();
        assert!(next.serial <= 2);
        drop(next);
        chain.trim_spare_buffers();
    }
    assert_eq!(chain.allocator.0, 2);
    drop(reused);
    chain.allocator.1 = false;
    chain.reset_buffers();
    let a = chain.acquire().unwrap().unwrap();
    let b = chain.acquire().unwrap().unwrap();
    let c = chain.acquire().unwrap().unwrap();
    let d = chain.acquire().unwrap().unwrap();
    assert_eq!((a.serial,b.serial,c.serial,d.serial), (3,4,5,6));
    // Trim from four allocations to two, including held high-index d.
    // Reacquiring d must prefer that existing buffer over the empty holes.
    drop(a);
    drop(b);
    drop(c);
    chain.trim_spare_buffers();
    chain.allocator.1 = true;
    let back = chain.acquire().unwrap().unwrap();
    assert_eq!(back.serial,3);
    drop(d);
    let next = chain.acquire().unwrap().unwrap();
    assert_eq!(next.serial,6);
    assert_eq!(chain.allocator.0,6);
    drop(back);
    drop(next);
    // An actual failed allocate must leave the chain reusable on recovery.
    chain.reset_buffers();
    assert_eq!(chain.acquire().unwrap_err().raw_os_error(), Some(12));
    chain.allocator.1 = false;
    assert_eq!(chain.acquire().unwrap().unwrap().serial,7);
}
// A failed allocation is a recoverable display incident, not a reason to
// spin in the dispatch callback or tear down the Wayland session.
#[derive(Default)]
struct AllocationRecovery {
    failures: u32,
    allocator_failures: u32,
    retry_after: Option<std::time::Instant>,
    fallback_attempted: bool,
    queued_recovery: bool,
}
impl AllocationRecovery {
    fn waiting(&self, now: std::time::Instant) -> bool {
        self.retry_after.is_some_and(|until| now < until)
    }
    fn active(&self) -> bool { self.failures != 0 }
    fn defer(&mut self, now: std::time::Instant) {
        if self.active() {
            self.queued_recovery = false;
            let exponent = self.failures.saturating_sub(1).min(4);
            self.retry_after = Some(now + Duration::from_millis((100u64 << exponent).min(1000)));
        }
    }
    fn failure(&mut self, now: std::time::Instant, allocator_rejected: bool) {
        self.failures = self.failures.saturating_add(1);
        if allocator_rejected {
            self.allocator_failures = self.allocator_failures.saturating_add(1);
        }
        self.defer(now);
    }
    fn queued(&mut self) {
        self.queued_recovery = self.active();
        self.retry_after = None;
    }
    fn take_fallback(&mut self) -> bool {
        // Occupied swapchain slots are not evidence of GPU allocation pressure.
        if self.allocator_failures < 4 || self.fallback_attempted {
            return false;
        }
        self.fallback_attempted = true;
        true
    }
    fn completed_flip(&mut self) -> Option<u32> {
        if !self.queued_recovery { return None; }
        let failures = self.failures;
        *self = Self::default();
        Some(failures)
    }
}

// Render/queue errors without a submitted flip also owe visible clients
// progress. Allocation and GL-cleanup failures have their own retry
// deadlines; an ordinary transient error must not wait for the next
// unrelated input or the 30-second idle diagnostics tick.
#[derive(Default)]
struct DrawFailureRetry {
    failures: u8,
    deadline: Option<std::time::Instant>,
}
impl DrawFailureRetry {
    fn clear(&mut self) { *self = Self::default(); }
    fn failed(&mut self, now: std::time::Instant, active: bool, pending_flip: bool,
        allocation_retry: bool, cleanup_retry: bool) {
        if !active || pending_flip || allocation_retry || cleanup_retry {
            self.clear();
            return;
        }
        self.failures = self.failures.saturating_add(1).min(5);
        let delay = (100u64 << self.failures.saturating_sub(1)).min(1000);
        self.deadline = Some(now + Duration::from_millis(delay));
    }
    fn deadline(&self) -> Option<std::time::Instant> { self.deadline }
}

// Smithay may keep an old page flip pending over a VT pause. Its receipt
// can complete and submit a newly queued frame without presenting that new
// frame. Match receipts, not merely a CRTC event or an external pending bit.
#[derive(Clone, Copy)]
struct FrameReceipt {
    serial: u64,
    protected: bool,
}

#[derive(Default)]
struct FrameSubmission {
    serial: u64,
    expected: Option<u64>,
    queued_at: Option<std::time::Instant>,
    stall_reported: bool,
}
impl FrameSubmission {
    fn pending(&self) -> bool {
        self.expected.is_some()
    }
    fn receipt(&mut self, protected: bool) -> FrameReceipt {
        self.serial = self.serial.wrapping_add(1);
        FrameReceipt { serial: self.serial, protected }
    }
    fn queued(&mut self, receipt: FrameReceipt) {
        self.queued_at(receipt, std::time::Instant::now());
    }
    fn queued_at(&mut self, receipt: FrameReceipt, now: std::time::Instant) {
        debug_assert!(!self.pending());
        self.expected = Some(receipt.serial);
        self.queued_at = Some(now);
        self.stall_reported = false;
    }
    fn pending_age(&self, now: std::time::Instant) -> Option<Duration> {
        self.queued_at.map(|at| now.saturating_duration_since(at))
    }
    fn stall_once(&mut self, now: std::time::Instant) -> Option<Duration> {
        let age = self.pending_age(now)?;
        if age < Duration::from_secs(1) || self.stall_reported { return None; }
        self.stall_reported = true;
        Some(age)
    }
    fn completed(&mut self, receipt: FrameReceipt) -> bool {
        if self.expected != Some(receipt.serial) {
            return false;
        }
        self.cancel();
        true
    }
    fn cancel(&mut self) -> bool {
        self.queued_at = None;
        self.stall_reported = false;
        self.expected.take().is_some()
    }
}

#[test]
fn pending_receipt_watchdog_warns_once_and_never_completes_stale() {
    let now = std::time::Instant::now();
    let mut f = FrameSubmission::default();
    let stale = f.receipt(false);
    let good = f.receipt(true);
    f.queued_at(good, now);
    assert_eq!(f.stall_once(now+Duration::from_millis(999)),None);
    assert_eq!(f.stall_once(now+Duration::from_secs(1)),Some(Duration::from_secs(1)));
    assert_eq!(f.stall_once(now+Duration::from_secs(5)),None);
    assert!(!f.completed(stale));
    assert!(f.pending()&&f.stall_reported);
    assert!(f.completed(good));
    assert!(!f.pending()&&!f.stall_reported);
    let next=f.receipt(false);
    f.queued_at(next,now+Duration::from_secs(10));
    assert_eq!(f.stall_once(now+Duration::from_secs(11)),Some(Duration::from_secs(1)));
    f.cancel();
    assert_eq!(f.pending_age(now+Duration::from_secs(12)),None);
}

// Prefer a supported mode whose scanout memory is at most half the current
// size. If none exists, even a smaller supported mode can relieve pressure.
// Never invent a mode or automatically increase resolution during recovery.
fn smaller_scanout_mode(current: Mode, modes: impl Iterator<Item = Mode>) -> Option<Mode> {
    let area = |m: Mode| i64::from(m.size.w) * i64::from(m.size.h);
    let current_area = area(current);
    modes
        .filter(|m| m.size.w > 0 && m.size.h > 0 && area(*m) < current_area)
        .max_by_key(|m| {
            let pixels = area(*m);
            let half = pixels <= current_area / 2;
            (half, if half { pixels } else { -pixels },
                m.refresh <= current.refresh, -i64::from((m.refresh-current.refresh).abs()))
        })
}

#[cfg(test)]
#[test]
fn allocation_failure_backoff_and_emergency_mode() {
    let start = std::time::Instant::now();
    let mut recovery = AllocationRecovery::default();
    for i in 0..4 {
        recovery.failure(start, true);
        assert!(recovery.waiting(start));
        assert!(!recovery.waiting(start + Duration::from_secs(1)));
        assert_eq!(recovery.take_fallback(), i == 3);
    }
    assert!(!recovery.take_fallback());
    assert_eq!(recovery.completed_flip(), None);
    recovery.queued();
    assert!(recovery.active());
    recovery.defer(start); // no real flip: failed commit, pause, or empty render
    assert_eq!(recovery.completed_flip(), None);
    assert!(!recovery.take_fallback());
    recovery.queued();
    assert_eq!(recovery.completed_flip(), Some(4));
    assert!(!recovery.waiting(start));
    assert_eq!(recovery.failures, 0);
    recovery.queued(); // ordinary successful queue is not a recovery
    assert_eq!(recovery.completed_flip(), None);
    let mode = |w, h, refresh| Mode { size: (w, h).into(), refresh };
    let full = mode(3840,2160,60000);
    let lower = mode(1920,1080,60000);
    assert_eq!(smaller_scanout_mode(full,[full,mode(1280,720,60000),lower].into_iter()), Some(lower));
    assert_eq!(smaller_scanout_mode(lower,[lower,full].into_iter()),None);
}

#[cfg(test)]
#[test]
fn slot_exhaustion_does_not_count_toward_emergency_mode() {
    let now = std::time::Instant::now();
    let mut recovery = AllocationRecovery::default();
    for _ in 0..6 {
        recovery.failure(now, false);
        assert!(recovery.waiting(now));
        assert!(!recovery.take_fallback());
    }
    for allocator_attempt in 1..=4 {
        recovery.failure(now, true);
        assert_eq!(recovery.take_fallback(), allocator_attempt == 4);
        recovery.defer(now); // queue/render error without another allocation refusal
        assert!(!recovery.take_fallback());
    }
    assert_eq!(recovery.failures, 10);
    assert_eq!(recovery.allocator_failures, 4);
    recovery.queued();
    assert_eq!(recovery.completed_flip(), Some(10));
    assert_eq!(recovery.allocator_failures, 0);
    assert!(!recovery.take_fallback());
}

#[cfg(test)]
#[test]
fn stale_flip_receipt_cannot_complete_new_recovery() {
    let now = std::time::Instant::now();
    let mut recovery = AllocationRecovery::default();
    let mut frames = FrameSubmission::default();
    for _ in 0..4 {
        recovery.failure(now, true);
    }
    assert!(recovery.take_fallback());
    let old = frames.receipt(true);
    frames.queued(old);
    recovery.queued();
    // Pause cancels our expected receipt; Smithay can still return the old
    // receipt after resume, when it submits a new queued frame.
    assert!(frames.cancel());
    recovery.defer(now);
    assert_eq!(recovery.completed_flip(), None);
    let failed_queue = frames.receipt(false);
    // A failed call to queue_frame never makes a receipt expected.
    assert!(!frames.completed(failed_queue));
    let current = frames.receipt(false);
    frames.queued(current);
    recovery.queued();
    assert!(!frames.completed(old)); // must not confirm a lock or recovery
    assert!(frames.pending());
    assert!(!frames.completed(failed_queue));
    assert!(recovery.active());
    assert!(!recovery.take_fallback());
    assert!(frames.completed(current));
    assert_eq!(recovery.completed_flip(), Some(4));
    assert!(!frames.pending());
    assert!(!frames.completed(current)); // duplicate must not complete anything
    assert_eq!(recovery.completed_flip(), None);
}

fn primary_fence_handoff_allowed(empty: bool, readback: bool) -> bool {
    !empty && !readback
}
#[test]
fn primary_fence_handoff_never_skips_readback_or_unqueued_frame_sync() {
    assert!(primary_fence_handoff_allowed(false, false));
    for (empty, readback) in [(true, false), (false, true), (true, true)] {
        assert!(!primary_fence_handoff_allowed(empty, readback));
    }
}

// The common unblurred route has no prefix elements. Transfer the existing
// scene allocation rather than extending a new vector and freeing its source.
fn append_scene<T>(elements: &mut Vec<T>, scene: Vec<T>) {
    if elements.capacity() == 0 {
        *elements = scene;
    } else {
        elements.extend(scene);
    }
}
#[test]
fn unprefixed_scene_transfers_backing_without_allocating() {
    use crate::render::cache_tests::count_allocations;
    use std::hint::black_box;
    let expected: Vec<u64> = (0..64).collect();
    let scene = expected.clone();
    let allocation = scene.as_ptr();
    let mut elements = Vec::new();
    let moved = count_allocations(|| append_scene(black_box(&mut elements), black_box(scene)));
    assert_eq!(moved, [0, 0, 0]);
    assert_eq!(elements.as_ptr(), allocation);
    assert_eq!(elements, expected);

    // Compare the previous exact hot-route operation, keeping outputs live.
    let mut old = Vec::new();
    let old_scene = expected.clone();
    let previous = count_allocations(|| black_box(&mut old).extend(black_box(old_scene)));
    assert_eq!(old, expected);
    assert!(previous[0] + previous[1] > moved[0] + moved[1]);
    eprintln!("unprefixed scene old/new alloc,realloc,free: {previous:?}/{moved:?}");

    // Frost prefix, source order, and already-reserved empty buffers retain
    // the previous append semantics. Empty scenes are valid too.
    let mut prefixed = vec![91, 92];
    append_scene(&mut prefixed, vec![1, 2, 3]);
    append_scene(&mut prefixed, Vec::new());
    assert_eq!(prefixed, [91, 92, 1, 2, 3]);
    let mut reserved = Vec::with_capacity(16);
    let reserved_ptr = reserved.as_ptr();
    append_scene(&mut reserved, vec![7, 8]);
    assert_eq!(reserved.as_ptr(), reserved_ptr);
    assert_eq!(reserved, [7, 8]);
}

fn theme_surface_rgb()->[f32;3]{
    let [r,g,b,_]=mywm::theme::snapshot().window;
    [f32::from(r)/255.,f32::from(g)/255.,f32::from(b)/255.]
}
struct Native {
    shm_device: GbmDevice<DrmDeviceFd>,
    hidden_imports: crate::hidden_imports::HiddenImports,
    last_desktop: Vec<VisibleElement>,
    last_desktop_valid: bool,
    last_render: Option<std::time::Instant>,
    last_trim: Option<std::time::Instant>,
    trim_delay: Duration,
    allocation_recovery: AllocationRecovery,
    draw_failure_retry: DrawFailureRetry,
    scene_key: BackdropSceneKey,
    ui_scene: SceneKey,
    frost: Vec<(smithay::utils::Rectangle<i32, smithay::utils::Logical>, TextureShaderElement)>,
    frost_theme_revision: u64,
    blur: Option<Blur>,
    backdrop: Option<Backdrop>,
    lock_image: Option<TextureShaderElement>,
    lock_finish: Option<GlesTexProgram>,
    lock_attempted: bool,

    drm: DrmDevice,
    surface: DrmCompositor<
        GbmAllocator<DrmDeviceFd>,
        GbmFramebufferExporter<DrmDeviceFd>,
        FrameReceipt,
        DrmDeviceFd,
    >,
    renderer: GlesRenderer,
    output: Output,
    modes: Vec<smithay::reexports::drm::control::Mode>,
    composite_clients: bool,
    #[cfg(debug_assertions)]
    direct: bool,
    frames: FrameSubmission,
    presentation_receipt: crate::protocol_feedback::PresentationReceipt,
    screen_off: bool,
    display_cleanup: DisplayCleanup,
    active: bool,
    font: Option<fontdue::Font>,
}
impl Native {
    fn draw(&mut self, data: &mut CalloopData) -> Result<(), Box<dyn std::error::Error>> {
        let result = self.draw_inner(data);
        // If there is no actually queued frame, pending callbacks cannot
        // claim a presentation. Discard rather than fabricate a timestamp
        // from a no-damage, off-screen, failed or cached-render path.
        if !self.frames.pending(){data.state.presentation_feedback.discard();}
        #[cfg(debug_assertions)]
        {
            data.state.stats.validation_pending_imports = self.renderer.validation_pending_count();
            let scanout = self.surface.diagnostic_slots();
            let (dmabuf,fbo)=self.renderer.diagnostic_cache_counts();
            data.state.stats.native_cache_sample=Some(crate::diagnostics::NativeCacheSample{scanout,dmabuf,fbo});
            let (pending, evictions, misses, grace) = self.renderer.idle_import_stats();
            data.state.stats.idle_import_pending = pending;
            data.state.stats.idle_import_evictions = evictions;
            data.state.stats.idle_import_misses = misses;
            data.state.stats.idle_import_grace_seconds = grace;
        }
        // Only an actual failed draw owns this extra wake. The ordinary
        // render path still runs on every real event; no new gate delays
        // input, no fake callback or presentation receipt is manufactured.
        if result.is_err() {
            let now = std::time::Instant::now();
            let pending = self.frames.pending();
            if !pending { self.allocation_recovery.defer(now); }
            self.draw_failure_retry.failed(now, self.active, pending,
                self.allocation_recovery.active(), self.display_cleanup.maintenance_deadline(None, None).is_some());
        } else {
            self.draw_failure_retry.clear();
        }
        result
    }
    fn cleanup_retired_cache(renderer: &mut GlesRenderer) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        use smithay::backend::renderer::Renderer;
        renderer.cleanup_texture_cache()?;
        renderer.with_context(|gl| unsafe { gl.Flush() })
    }
    fn drain_display_cleanup(&mut self, state: &mut MyWm) -> Result<(), Box<dyn std::error::Error>> {
        if self.display_cleanup.waiting(std::time::Instant::now()) { return Ok(()); }
        let renderer = &mut self.renderer;
        let result = self.display_cleanup.drain(|| Self::cleanup_retired_cache(renderer));
        match result {
            Ok(true) => {
                #[cfg(debug_assertions)]
                { state.stats.display_cleanup_runs += 1; }
                // Cleanup is independent of an allocation/scanout incident.
                // Success clears only its own deadline, without forcing a flip.
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(err) => {
                self.defer_display_cleanup(state);
                Err(err.into())
            }
        }
    }
    fn defer_display_cleanup(&mut self, state: &mut MyWm) {
        #[cfg(debug_assertions)]
        { state.stats.display_cleanup_failures += 1; }
        self.display_cleanup.failed(std::time::Instant::now());
    }
    fn prepare_desktop_shm(&mut self,state:&mut MyWm){
        if self.composite_clients && std::mem::take(&mut state.shm_dirty){
            for window in state.space.elements(){
                if let Some(t)=window.toplevel(){crate::shm::prepare(&mut self.renderer,&self.shm_device,t.wl_surface());}
            }
        }
    }
    fn draw_inner(&mut self, data: &mut CalloopData) -> Result<(), Box<dyn std::error::Error>> {
        crate::cursor::clear_deadline();
        if !self.active { return Ok(()); }
        let state = &mut data.state;
        // Closed/frozen PipeWire sessions don't require a KMS receipt or GL.
        // Service their bounded deadline even during a stalled flip.
        state.share.tick_parked();
        if self.frames.pending() {
            let now = std::time::Instant::now();
            #[cfg(debug_assertions)]
            { state.stats.pending_flip_ms = self.frames.pending_age(now)
                .map_or(0, |age| age.as_millis().min(u128::from(u64::MAX)) as u64); }
            if let Some(age) = self.frames.stall_once(now) {
                #[cfg(debug_assertions)]
                { state.stats.flip_stalls += 1; }
                eprintln!("DRM receipt still pending after {} ms; retaining scanout storage", age.as_millis());
                self.presentation_receipt.discard();
                state.presentation_feedback.discard();
            }
            // A clock or framebuffer query cannot prove the outstanding
            // receipt completed. Retain ownership and keep dispatching input.
            return Ok(());
        }
        #[cfg(debug_assertions)]
        { state.stats.pending_flip_ms = 0; }
        if self.allocation_recovery.waiting(std::time::Instant::now()) {
            #[cfg(debug_assertions)]
            { state.stats.allocation_retry_skips += 1; }
            return Ok(());
        }
        state.check_display_timeout();
        {
            let mut changed = false;
            if let Some(mode) = state.display_request.take() {
                if let Some(raw) = self.modes.iter().find(|m| Mode::from(**m) == mode) {
                    match self.surface.use_mode(*raw) {
                        Ok(()) => {
                            self.output
                                .change_current_state(Some(mode), None, None, None);
                            changed = true;
                        }
                        Err(e) => eprintln!("display mode: {e}"),
                    }
                }
            }
            if let Some(scale) = state.display_scale_request.take() {
                self.output
                    .change_current_state(None, None, Some(Scale::Fractional(scale)), None);
                changed = true;
            }
            if changed {
                if state.isolation_enabled(){state.domain_outputs.sync_config(&self.output);}
                state.reconfigure_lock_surface(&self.output);
                state.retile();
                self.last_desktop_valid = false;
                self.last_desktop.clear();
                self.backdrop = None;
                if state.selecting || state.screenshot || state.ipc_capture.is_some() {
                    crate::render::fail_capture(state, "output geometry changed");
                } else {
                    state.frozen = None;
                    state.full_shots = 0;
                }
                state.update_mapped_surface_scales();
            }
        }

        // Mapping, window mode, input and output changes already update the layout.
        // A new video buffer or a frame callback does not change tile sizes.
        state.space.refresh();
        if std::mem::take(&mut state.retired_surfaces) {
            state.cleanup_domain_popups();
            state.retired_buffers = true;
        }
        state.check_idle();
        state.flush_keyboard_delivery();
        if state.screen_off_due() {
            // Stop portal admission before an optional KMS clear/GL cleanup
            // can fail. An unavailable output cannot retain a producer.
            state.share.suspend();
            if !self.screen_off {
                self.surface.clear()?;
                if let Some(c) = state.lock_confirmation.take() {
                    c.lock();
                }
                self.screen_off = true;
                state.set_output_active(false);
                self.last_desktop_valid = false;
                self.last_desktop.clear();
                self.surface.reset_buffers();
                self.hidden_imports.display_cleared();
                self.backdrop = None;
                self.frost.clear();
                self.lock_image = None;
                self.lock_attempted = false;
                // No compositor chrome is visible after the proven clear.
                // Its thread-local raster owners otherwise outlive screen-off,
                // since the normal overlay traversal is skipped while idle.
                crate::render::retire_ui_rasters();
                if let Some(blur)=self.blur.as_mut(){blur.scratch=BlurScratch::default();}
                // The KMS clear succeeded and old owned buffers were dropped.
                // Their EGLImages/FBOs still need explicit renderer cleanup
                // even when no further frame is ever presented.
                self.display_cleanup.request();
            }
            // Surface destruction, wl_buffer retirement and real texture
            // replacement while off can be the last owner release. Coalesce
            // them into the same successful-clear GL cleanup obligation.
            self.display_cleanup.observe_retired(&mut state.retired_buffers);
        } else if self.screen_off {
            self.screen_off = false;
            self.display_cleanup.resumed();
            state.set_output_active(true);
            self.surface.reset_buffer_ages();
            self.last_desktop_valid = false;
            self.last_desktop.clear();
            state.shm_dirty = true;
        }
        // Expire cache-only validation imports even while screen-off, after
        // physical output transitions. An EGL context failure leaves the
        // validation lease intact; share the retirement retry deadline so an
        // overdue lease cannot bypass the cleanup backoff on every wake.
        let now = std::time::Instant::now();
        if !self.display_cleanup.waiting(now) {
            match self.renderer.expire_validation_imports(now) {
                Ok(_retired) => {
                    #[cfg(debug_assertions)]
                    { state.stats.validation_import_evictions += _retired; }
                },
                Err(err) => {
                    self.defer_display_cleanup(state);
                    return Err(err.into());
                }
            }
        }
        // Only touch GL after the active, flip and backoff guards above.
        self.drain_display_cleanup(state)?;
        if state.locked||self.screen_off||self.font.is_none(){
            if !self.screen_off {state.share.suspend();}
        }else{
            state.share.resume_admission();
            if state.selecting&&!state.share.active(){state.share.stop();}
            state.refresh_capture_bank();
        }

        // Protocol import requests still need their terminal result while
        // the output sleeps. Validate only after a successful KMS clear,
        // under the same guards as on-screen imports. Unused warm imports
        // get the renderer's existing one-shot validation expiry deadline.
        for (buffer, notifier) in state.dmabuf_imports.drain() {
            if self.renderer.validate_dmabuf(&buffer).is_ok() {
                let _ = notifier.successful::<MyWm>();
            } else {
                notifier.failed();
            }
        }
        if self.screen_off {
            if !self.display_cleanup.pending() {
                if let Err(e) = self.hidden_imports.reclaim(state, &mut self.renderer, true, false) {
                    // Imports may already have been detached when GL cleanup
                    // failed. Preserve the no-frame cleanup obligation.
                    self.defer_display_cleanup(state);
                    return Err(e.into());
                }
            }
            return Ok(());
        }
        let cast_size = self.output.current_mode().unwrap().size;
        if !self.display_cleanup.pending() {
            let desktop_needed = !state.locked && state.frozen.is_none();
            if let Err(e) = self.hidden_imports.reclaim(state, &mut self.renderer, false, desktop_needed) {
                self.defer_display_cleanup(state);
                return Err(e.into());
            }
        }
        let scale = self.output.current_scale().fractional_scale();
        let drawer = crate::render::drawer_open(state) && !state.locked && state.frozen.is_none();
        let media_panel = drawer && crate::render::quick_panel_visible(state);
        mywm::media_time::refresh_visible(
            &state.media_refresh, &mut state.media_checked, std::time::Instant::now(),
            media_panel, state.internal_lock,
        );
        let size = state.space.output_geometry(&self.output).unwrap().size;
        let mut regions=smallvec::SmallVec::<[smithay::utils::Rectangle<i32,smithay::utils::Logical>;8]>::new();
        if drawer {
            regions.push(smithay::utils::Rectangle::from_size(size));
        } else if !state.locked && state.frozen.is_none() {
            if state
                .osd
                .is_some_and(|(_, _, until)| until > std::time::Instant::now())
            {
                regions.push(smithay::utils::Rectangle::new(
                    ((size.w - 240) / 2, (size.h - 48).max(0)).into(),
                    (240, 36).into(),
                ));
            }
            if let Some(service) = state.notices.as_ref().filter(|_|!state.notice_history&&self.font.is_some()) {
                let limit=crate::render::active_notice_limit(size.h);
                let raster=(scale.ceil() as u32).max(1);
                let theme=mywm::theme::system_theme();
                for i in 0..crate::render::active_notice_region_count(service,limit,raster,theme) {
                    regions.push(crate::render::active_notice_rect(size.w,i));
                }
            }
        }
        if regions.is_empty() {
            self.backdrop = None;
            self.frost.clear();
            self.scene_key.clear();
            // Keep scratch textures across active frames only. A displayed lock
            // snapshot owns its own reference until the lock is dismissed.
            if let Some(blur) = &mut self.blur {
                state.retired_buffers |= blur.scratch.retire();
            }
        }
        #[cfg(debug_assertions)]
        let opening = (drawer
            && self.backdrop.is_none()
            && std::env::var_os("MY_WM_TRACE_LATENCY").is_some())
        .then(std::time::Instant::now);
        let mut elements: Vec<NativeElement> = Vec::new();
        if !state.locked || !state.internal_lock {
            self.lock_image = None;
            self.lock_attempted = false;
        } else if !state.lock_allow_snapshot {
            // Recovery from an external locker never samples desktop clients.
            self.lock_image=None;
            self.lock_attempted=true;
        }
        // Set only by the actual scene branch, before capture readback can
        // mutate state.frozen. Do not infer submission ownership afterwards.
        let mut sampled_desktop=false;
        let mut sampled_frozen=None;
        if state.locked {
            if state.internal_lock {
                // Sample once. Never present client surfaces on the lock path,
                // including on import failure, VT resume or an empty desktop.
                if !self.lock_attempted {
                    self.lock_attempted = true;
                    // A lock backdrop may sample the desktop once; keep that
                    // receipt conservative, while lock callbacks stay separate.
                    self.prepare_desktop_shm(state);
                    if let (Some(program), Some(finish)) =
                        (self.blur.as_mut(), self.lock_finish.as_ref())
                    {
                        sampled_desktop=true;
                        let snapshot =
                            (|| -> Result<Option<Backdrop>, Box<dyn std::error::Error>> {
                                let scene: Vec<_> = smithay::desktop::space::space_render_elements(
                                    &mut self.renderer,
                                    [&state.space],
                                    &self.output,
                                    1.,
                                )?
                                .into_iter()
                                .map(NativeElement::Space)
                                .collect();
                                if scene.is_empty() {
                                    return Ok(None);
                                }
                                program
                                    .backdrop(&mut self.renderer, &self.output, &scene, true,
                                        mywm::theme::snapshot().window)
                                    .map(Some)
                            })();
                        match snapshot {
                            Ok(image) => {
                                self.lock_image = image.map(|b| {
                                    TextureShaderElement::new(
                                        b.element(state, &self.output),
                                        finish.clone(),
                                        vec![Uniform::new("lock_mode", 1f32),
                                            Uniform::new("theme_surface", theme_surface_rgb())],
                                    )
                                })
                            }
                            Err(e) => eprintln!("lock background: {e}"),
                        }
                        #[cfg(debug_assertions)]
                        if std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
                            eprintln!("lock backdrop ready {}", self.lock_image.is_some());
                        }
                    }
                }

                elements.extend(
                    crate::render::lock_overlay(
                        state,
                        &mut self.renderer,
                        &self.output,
                        &self.font,
                    )
                    .into_iter()
                    .map(NativeElement::Memory),
                );
                if let Some(bg) = &self.lock_image {
                    elements.push(NativeElement::LockBlur(bg));
                }
            }
            if let Some(surface) = state.lock_surface.as_ref().filter(|s| s.alive()) {
                elements.extend(smithay::backend::renderer::element::surface::render_elements_from_surface_tree::<GlesRenderer,WaylandSurfaceRenderElement<GlesRenderer>>(&mut self.renderer,surface.wl_surface(),(0,0),scale,1.,smithay::backend::renderer::element::Kind::Unspecified).into_iter().map(NativeElement::Surface));
            }
        } else {
            if let Some(f) = crate::render::frozen_element(state, &mut self.renderer, &self.output)
            {
                sampled_frozen = state.frozen.as_ref().map(|f| std::sync::Arc::downgrade(&f.0));
                state.visibility.frozen_scene.live_fallback(false);
                elements.push(NativeElement::Memory(f));
            } else {
                // If the frozen element cannot be imported, preserve the old
                // actual fallback branch and its real desktop ownership.
                // Preserve its last accepted raster identity separately;
                // a live fallback needs clients even if queueing fails.
                state.visibility.frozen_scene.live_fallback(state.frozen.is_some());
                sampled_desktop=true;
                self.prepare_desktop_shm(state);
                let mut desktop=smithay::desktop::space::space_render_elements(&mut self.renderer,[&state.space],&self.output,1.)?;
                state.promote_ime_scene(&mut desktop);
                let scene:Vec<_>=desktop.into_iter().map(NativeElement::Space).collect();
                if !regions.is_empty() {
                    let background = mywm::theme::snapshot().window;
                    let keys = scene.iter().map(|e| VisibleElement::of(e, scale));
                    if self.scene_key.update(background, keys) || self.backdrop.is_none() {
                        self.frost.clear();
                        self.backdrop = None;
                        self.backdrop =
                            self.blur
                                .as_mut()
                                .filter(|_| !scene.is_empty())
                                .and_then(|program| {
                                    program
                                        .backdrop(&mut self.renderer, &self.output, &scene, false, background)
                                        .map_err(|e| eprintln!("live backdrop: {e}"))
                                        .ok()
                                });
                    }
                    let theme_revision = mywm::theme::revision();
                    if self.frost_theme_revision != theme_revision {
                        self.frost_theme_revision = theme_revision;
                        self.frost.clear();
                    }
                    if let (Some(bg), Some(finish)) = (&self.backdrop, &self.lock_finish) {
                        sync_frost(&mut self.frost, &regions, |r| {
                            let mut src = bg.source;
                            let sx = src.size.w / size.w as f64;
                            let sy = src.size.h / size.h as f64;
                            src.loc.x += sx * r.loc.x as f64;
                            src.loc.y += sy * r.loc.y as f64;
                            src.size.w = sx * r.size.w as f64;
                            src.size.h = sy * r.size.h as f64;
                            let texture = TextureRenderElement::from_texture_buffer(
                                (r.loc.x as f64 * scale, r.loc.y as f64 * scale),
                                &bg.texture,
                                None,
                                Some(src),
                                Some(r.size),
                                smithay::backend::renderer::element::Kind::Unspecified,
                            );
                            TextureShaderElement::new(
                                texture,
                                finish.clone(),
                                vec![Uniform::new("lock_mode", 0f32),
                                    Uniform::new("theme_surface", theme_surface_rgb())],
                            )
                        });
                    }
                    elements.extend(self.frost.iter().map(|(_, element)| NativeElement::LockBlur(element)));
                }
                if !drawer || self.frost.is_empty() {
                    append_scene(&mut elements, scene);
                }
            }
            let ui = crate::render::overlays(
                state,
                &mut self.renderer,
                &self.output,
                &self.font,
                true,
                self.frost.is_empty(),
            );
            let client_cursor=crate::cursor::client_elements(state,&mut self.renderer,&self.output);
            let cursor_first = crate::drag::cursor_first(&ui);
            let preview = crate::drag::preview(state, &mut self.renderer, &self.output);
            elements.splice(..0, crate::drag::front_layers(
                client_cursor.into_iter().map(NativeElement::Surface),
                ui.into_iter().map(NativeElement::Memory),
                cursor_first,
                preview.into_iter().map(NativeElement::Preview),
            ));
        }
        if state
            .share
            .window()
            .is_some_and(|w| !state.window_order.contains(w) || w.geometry().size.is_empty())
        {
            state.share.stop();
        }
        // Smithay tracks damage per swapchain slot. Retain ages while the drawer
        // is open so a changed control can update just its own rectangle.
        use smithay::backend::renderer::element::{Element, Kind};
        let ui_keys = || {
            elements.iter().filter_map(|element| {
                let NativeElement::Memory(e) = element else {
                    return None;
                };
                (e.kind() != Kind::Cursor)
                    .then(|| (e.id().clone(), e.current_commit(), e.geometry(scale.into())))
            })
        };
        let ui_changed = !ui_keys().eq(self.ui_scene.iter().cloned());
        let ui_empty = if ui_changed {
            ui_keys().next().is_none()
        } else {
            self.ui_scene.is_empty()
        };
        #[cfg(debug_assertions)]
        { state.stats.frost = self.frost.len(); }
        let retired = std::mem::take(&mut state.retired_buffers);
        if retired || (ui_empty && !self.ui_scene.is_empty()) {
            if !self.display_cleanup.pending() {
                if let Err(e) = Self::cleanup_retired_cache(&mut self.renderer) {
                    self.defer_display_cleanup(state);
                    return Err(e.into());
                }
            }
            // Do not trim heap on every short-lived menu/OSD close. Spare
            // allocations will be reclaimed once the desktop is quiet.
        }
        if (ui_changed && (!drawer || self.ui_scene.is_empty() || ui_empty))
            || state.screenshot || (state.selecting && state.frozen.is_none()) {
            self.surface.reset_buffer_ages();
        }
        if ui_changed {
            self.ui_scene.clear();
            self.ui_scene.extend(ui_keys());
        }
        #[cfg(debug_assertions)]
        { state.stats.ui = self.ui_scene.len(); }
        // Stable notifications and OSDs are cacheable too. Their rendered
        // element IDs/commits change when actual visible pixels change.
        if state.share.take_fresh_needed(){
            // Never read a swapchain slot retained from another workspace
            // bank or a previously blocked global overlay.
            self.surface.reset_buffer_ages();
            self.last_desktop_valid=false;
            self.last_desktop.clear();
        }
        let recovering = self.allocation_recovery.active();
        let cacheable = sampled_desktop && !recovering && !state.locked
            && !drawer
            && !state.selecting
            && !state.screenshot
            && !state.share.live_active()
            && state.dnd.is_none()
            && state.drag.is_none()
            && self.composite_clients;
        let visible = || elements.iter().map(|e| VisibleElement::of(e, scale));
        if cacheable && self.last_desktop_valid && visible().eq(self.last_desktop.iter().cloned()) {
            #[cfg(debug_assertions)]
            { state.stats.skipped += 1; }
            // Retain an essential front/back pair: reclaiming the back
            // buffer here can make the next input event depend on a new GPU
            // allocation, which can fail under unrelated client pressure.
            if !self.display_cleanup.pending()
                && self.ui_scene.is_empty()
                && self.frost.is_empty()
                && self
                    .last_render
                    .is_some_and(|t| t.elapsed() >= self.trim_delay)
            {
                #[cfg(debug_assertions)]
                { state.stats.trims += 1; }
                self.last_render = None;
                self.surface.trim_spare_buffers();
                let cleanup = Self::cleanup_retired_cache(&mut self.renderer);
                if let Err(e) = cleanup {
                    self.defer_display_cleanup(state);
                    return Err(e.into());
                }
                crate::trim_heap();
                self.last_trim = Some(std::time::Instant::now());
            }
            crate::drag::frame(state, &self.output);
            for w in state.space.elements() {
                w.send_frame(
                    &self.output,
                    state.start_time.elapsed(),
                    Some(Duration::from_millis(16)),
                    |_, _| Some(self.output.clone()),
                );
            }
            return Ok(());
        }
        self.last_desktop_valid = false;
        self.last_desktop.clear();
        if cacheable {
            self.last_desktop.extend(visible());
        }
        #[cfg(debug_assertions)]
        { state.stats.renders += 1; }
        let window_cast = state.share.window().is_some();
        let flags = if state.share.display_active()
            || state.screenshot
            || (state.selecting && state.frozen.is_none())
        {
            FrameFlags::empty()
        } else if self.composite_clients {
            FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        } else {
            FrameFlags::DEFAULT
        };
        // A real flip is required to finish recovery. Invalidate only damage
        // ages (not storage) so an unchanged scene can actually be queued.
        if recovering {
            self.surface.reset_buffer_ages();
        }
        let result = match self.surface.render_frame(
            &mut self.renderer, &elements, [0., 0., 0., 1.], flags
        ) {
            Ok(frame) => frame,
            Err(e @ RenderFrameError::PrepareFrame(FrameError::Allocator(_) | FrameError::NoFreeSlotsError)) => {
                // Drop references into the optional cached scene before
                // reclaiming it. Preserve the last displayed scanout.
                drop(elements);
                #[cfg(debug_assertions)]
                { state.stats.allocation_failures += 1; }
                let allocator_rejected = matches!(&e, RenderFrameError::PrepareFrame(FrameError::Allocator(_)));
                self.allocation_recovery.failure(std::time::Instant::now(), allocator_rejected);
                eprintln!("DRM allocation recovery, attempt {}: {e}", self.allocation_recovery.failures);
                if self.allocation_recovery.failures == 1 {
                    #[cfg(debug_assertions)]
                    { state.stats.pressure_trims += 1; }
                    self.surface.trim_spare_buffers();
                    self.backdrop = None;
                    self.frost.clear();
                    self.scene_key.clear();
                    self.ui_scene.clear();
                    if !state.locked {
                        self.lock_image = None;
                    }
                    if !self.display_cleanup.pending() {
                        let cleanup = Self::cleanup_retired_cache(&mut self.renderer);
                        if cleanup.is_err() { self.defer_display_cleanup(state); }
                    }
                    crate::trim_heap();
                }
                // A user-initiated mode experiment that cannot allocate
                // should revert immediately, rather than waiting 15 seconds.
                if state.display_rollback.is_some() {
                    state.revert_display();
                } else if allocator_rejected
                    && !state.locked && state.display_request.is_none()
                    && self.allocation_recovery.take_fallback() {
                    if let Some(mode) = self.output.current_mode().and_then(|current|
                        smaller_scanout_mode(current, self.modes.iter().copied().map(Mode::from))) {
                        eprintln!("DRM allocation fallback: temporary {}x{}",mode.size.w,mode.size.h);
                        state.display_request = Some(mode);
                        #[cfg(debug_assertions)]
                        { state.stats.allocation_fallbacks += 1; }
                    }
                }
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let due = !state.locked && state.share.tick(cast_size, window_cast || !result.is_empty);
        if due && window_cast {
            if let Some(w) = state
                .share
                .window()
                .filter(|w| !sampled_desktop || state.space.element_location(w).is_none())
            {
                if self.composite_clients {
                    if let Some(t) = w.toplevel() {
                        crate::shm::prepare(&mut self.renderer, &self.shm_device, t.wl_surface());
                    }
                }
                w.send_frame(
                    &self.output,
                    state.start_time.elapsed(),
                    Some(Duration::ZERO),
                    |_, _| Some(self.output.clone()),
                );
            }
            let bank=mywm::policy::WorkspaceBank::of(state.active_workspace);
            if let Err(e) = capture_window(&mut self.renderer, &mut state.share,bank) {
                eprintln!("Window sharing stopped: {e}");
                state.share.stop();
            }
        }
        let casting = due && !window_cast;
        let readback = casting || state.screenshot || (state.selecting && state.frozen.is_none());
        let mut kms_owns_primary_sync = false;
        if !result.is_empty || readback {
            if let PrimaryPlaneElement::Swapchain(ref primary) = result.primary_element {
                // Ordinary scanout may delegate to KMS only after the exact
                // prepared plane retains an exported fence. An export error,
                // unsupported driver, or CPU readback keeps the old wait.
                // FrameSubmission still prevents a second in-flight render.
                kms_owns_primary_sync = primary_fence_handoff_allowed(result.is_empty, readback)
                    && self.surface.retain_primary_scanout_fence();
                if !kms_owns_primary_sync { primary.sync.wait()?; }
            }
        }
        #[cfg(debug_assertions)]
        let direct = matches!(result.primary_element, PrimaryPlaneElement::Element(_));
        #[cfg(debug_assertions)]
        { state.stats.direct = direct; }
        #[cfg(debug_assertions)]
        if direct != self.direct {
            #[cfg(debug_assertions)]
            if std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
                eprintln!("Direct scanout: {direct}");
            }
            self.direct = direct;
        }
        if !state.locked
            && (casting || state.screenshot || (state.selecting && state.frozen.is_none()))
        {
            // Capture is optional. An export/bind failure must not discard a
            // successfully rendered desktop frame or keep an IPC capture busy.
            let capture_result = (|| -> Result<(), Box<dyn std::error::Error>> {
                let PrimaryPlaneElement::Swapchain(ref primary) = result.primary_element else {
                    return Err("capture requires a rendered swapchain buffer".into());
                };
                use smithay::backend::allocator::dmabuf::AsDmabuf;
                let mut buffer = primary.buffer().export()?;
                let target = self.renderer.bind(&mut buffer)?;
                if casting {
                    match crate::render::read_pixels(
                        &mut self.renderer,
                        &target,
                        smithay::utils::Rectangle::from_size(cast_size),
                        true,
                    ) {
                        Ok((bytes, false)) => state.share.send(bytes,mywm::policy::WorkspaceBank::of(state.active_workspace)),
                        _ => state.share.stop(),
                    }
                }
                crate::render::capture(
                    state,
                    &mut self.renderer,
                    &target,
                    cast_size,
                    scale,
                    true,
                );
                Ok(())
            })();
            if let Err(e) = capture_result {
                if casting {
                    eprintln!("Screen sharing stopped: {e}");
                    state.share.stop();
                }
                if state.screenshot || (state.selecting && state.frozen.is_none()) {
                    crate::render::fail_capture(state, &e.to_string());
                }
            }
        }
        if result.is_empty {
            self.allocation_recovery.defer(std::time::Instant::now());
            if state.locked {
                if let Some(surface) = state.lock_surface.as_ref() {
                    smithay::desktop::utils::send_frames_surface_tree(
                        surface.wl_surface(),
                        &self.output,
                        state.start_time.elapsed(),
                        Some(Duration::from_millis(16)),
                        |_, _| Some(self.output.clone()),
                    );
                }
            } else {
                crate::drag::frame(state, &self.output);
                if sampled_desktop {
                    for w in state.space.elements() {
                        w.send_frame(
                            &self.output,
                            state.start_time.elapsed(),
                            Some(Duration::from_millis(16)),
                            |_, _| Some(self.output.clone()),
                        );
                    }
                }
            }
        } else {
            let receipt = self.frames.receipt(state.locked);
            let feedback=state.presentation_feedback.collect(&result.states);
            if let Err(error) = self.surface.queue_frame(receipt) {
                // KMS did not accept ownership. The RenderFrameResult still
                // retains this slot; restore the conservative CPU wait before
                // releasing it, even though normal fenced flips need no wait.
                if kms_owns_primary_sync {
                    if let PrimaryPlaneElement::Swapchain(ref primary) = result.primary_element {
                        if let Err(wait_error) = primary.sync.wait() {
                            eprintln!("Failed queued-frame fence wait: {wait_error}");
                        }
                    }
                }
                return Err(error.into());
            }
            self.presentation_receipt.queued(receipt.serial,feedback);
            self.hidden_imports.queued(state,sampled_desktop);
            state.visibility.frozen_scene.queued(receipt.serial, sampled_frozen);
            self.frames.queued(receipt);
            self.allocation_recovery.queued();
            if let Some(trimmed) = self.last_trim.take() {
                self.trim_delay = next_trim_delay(self.trim_delay, trimmed.elapsed());
            }
            #[cfg(debug_assertions)]
            { state.stats.queued += 1; }
            #[cfg(debug_assertions)]
            if let Some(t) = opening {
                eprintln!("drawer composition to queue {:?}", t.elapsed());
            }
            #[cfg(debug_assertions)]
            if state.osd.is_some() && std::env::var_os("MY_WM_TRACE_LATENCY").is_some() {
                eprintln!("OSD queued {:?}", std::time::SystemTime::now());
            }
        }
        self.last_render = Some(std::time::Instant::now());
        self.last_desktop_valid = cacheable;
        Ok(())
    }
}
pub fn init(
    event_loop: &mut EventLoop<CalloopData>,
    data: &mut CalloopData,
) -> Result<(), Box<dyn std::error::Error>> {
    let profile = std::env::var("GPU_PRIMARY").unwrap_or_else(|_| "nvidia".into());
    let cards = mywm::gpu::discover(std::path::Path::new("/sys/class/drm"))?;
    let card = mywm::gpu::choose(&cards, &profile).ok_or("no connected GPU")?;
    let (session, session_notifier) = crate::logind::Session::new(&card.path)?;
    let fd = session.card()?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let monotonic_timestamp=smithay::reexports::drm::Device::get_driver_capability(
        &fd,smithay::reexports::drm::DriverCapability::MonotonicTimestamp).unwrap_or(0)==1;
    let (mut drm, notifier) = DrmDevice::new(fd.clone(), false)?;
    let resources = drm.resource_handles()?;
    let connector = resources
        .connectors()
        .iter()
        .filter_map(|c| drm.get_connector(*c, true).ok())
        .find(|c| c.state() == connector::State::Connected && !c.modes().is_empty())
        .ok_or("no connected DRM connector")?;
    let mode = *connector
        .modes()
        .iter()
        .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
        .unwrap_or(&connector.modes()[0]);
    let crtc = connector
        .encoders()
        .iter()
        .filter_map(|e| drm.get_encoder(*e).ok())
        .flat_map(|e| resources.filter_crtcs(e.possible_crtcs()))
        .next()
        .ok_or("no compatible CRTC")?;
    use smithay::wayland::drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjState};
    if supports_syncobj_eventfd(&fd) {
        if data.state.isolation_enabled(){data.state.domain_capabilities.syncobj_device=Some(fd.clone());}
        data.state.initial_protocols_mut().syncobj = Some(DrmSyncobjState::new::<MyWm>(
            &data.display_handle,
            fd.clone(),
        ));
        eprintln!("DRM explicit sync enabled");
    }
    let gbm = GbmDevice::new(fd)?;
    // SAFETY: GBM device remains alive through the allocator and EGL display.
    let display = unsafe { EGLDisplay::new(gbm.clone())? };
    let context = EGLContext::new(&display)?;
    // SAFETY: renderer and context are used only on this event-loop thread.
    let mut renderer = unsafe { GlesRenderer::new(context)? };
    let lock_finish = renderer
        .compile_custom_texture_shader(
            include_str!("lock_finish.frag"),
            &[UniformName::new("lock_mode", UniformType::_1f), UniformName::new("theme_surface", UniformType::_3f)],
        )
        .map_err(|e| eprintln!("lock shader: {e}"))
        .ok();
    let blur = Blur::new(&mut renderer)
        .map_err(|e| eprintln!("drawer shader: {e}"))
        .ok();
    let formats = display
        .dmabuf_render_formats()
        .iter()
        .copied()
        .collect::<Vec<_>>();
    let output = Output::new(
        format!(
            "{}-{}",
            connector.interface().as_str(),
            connector.interface_id()
        ),
        PhysicalProperties {
            size: connector
                .size()
                .map(|(w, h)| (w as i32, h as i32))
                .unwrap_or((0, 0))
                .into(),
            subpixel: Subpixel::Unknown,
            make: profile.clone(),
            model: "DRM".into(),
        },
    );
    let saved = crate::config::DisplayConfig::load(&output.name()).ok();
    let mode = saved
        .and_then(|c| {
            connector
                .modes()
                .iter()
                .find(|m| {
                    let m = Mode::from(**m);
                    m.size.w == c.width && m.size.h == c.height && m.refresh == c.refresh
                })
                .copied()
        })
        .unwrap_or(mode);
    let drm_mode = mode;
    let mode = Mode::from(mode);
    if !data.state.isolation_enabled(){output.create_global::<MyWm>(&data.display_handle);}
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Fractional(
            saved
                .map(|c| c.scale)
                .unwrap_or(if profile == "nvidia" { 2. } else { 1. }),
        )),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    for m in connector.modes() {
        output.add_mode(Mode::from(*m));
    }
    data.state.space.map_output(&output, (0, 0));
    if data.state.isolation_enabled(){data.state.domain_outputs.advertise(crate::session_domain::DomainId::INITIAL,&output,&data.display_handle);}
    if monotonic_timestamp {
        smithay::wayland::presentation::PresentationState::new::<MyWm>(
            &data.display_handle,libc::CLOCK_MONOTONIC as u32);
        data.state.presentation_feedback.enabled=true;
        if data.state.isolation_enabled(){data.state.domain_capabilities.presentation=true;}
    }
    let feedback = smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(
        drm.device_id(),
        renderer.dmabuf_formats().iter().copied(),
    )
    .build()?;
    if data.state.isolation_enabled(){data.state.domain_capabilities.dmabuf_feedback=Some(feedback.clone());}
    data.state
        .initial_protocols_mut().dmabuf_state
        .create_global_with_default_feedback::<MyWm>(&data.display_handle, &feedback);
    let cursor_size = drm.cursor_size();
    let surface = DrmCompositor::new(
        &output,
        drm.create_surface(crtc, drm_mode, &[connector.handle()])?,
        None,
        GbmAllocator::new(
            gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        ),
        GbmFramebufferExporter::new(gbm.clone(), None),
        [Fourcc::Argb8888, Fourcc::Abgr8888],
        formats,
        cursor_size,
        Some(gbm.clone()),
    )?;
    let native = Rc::new(RefCell::new(Native {
        shm_device: gbm,
        scene_key: BackdropSceneKey::default(),
        ui_scene: vec![],
        hidden_imports: Default::default(),
        last_desktop: Vec::new(),
        last_desktop_valid: false,
        last_render: None,
        last_trim: None,
        trim_delay: Duration::from_secs(4),
        allocation_recovery: AllocationRecovery::default(),
        draw_failure_retry: DrawFailureRetry::default(),
        frost: vec![],
        frost_theme_revision: 0,
        backdrop: None,
        lock_image: None,
        lock_finish,
        lock_attempted: false,
        blur,
        drm,
        surface,
        renderer,
        output,
        modes: connector.modes().to_vec(),
        composite_clients: profile == "nvidia",
        #[cfg(debug_assertions)]
        direct: false,
        frames: FrameSubmission::default(),
        presentation_receipt: Default::default(),
        screen_off: false,
        display_cleanup: DisplayCleanup::default(),
        active: true,
        font: mywm::ui::font(),
    }));
    let n = native.clone();
    event_loop
        .handle()
        .insert_source(notifier, move |event, metadata, data| match event {
            DrmEvent::VBlank(crtc) => {
                let mut n = n.borrow_mut();
                if crtc != n.surface.crtc() { return; }
                let completion = n.surface.frame_submitted();
                if let Ok(Some(receipt)) = completion {
                    // Completing an old receipt can initiate a newer flip; do
                    // not clear the newer pending reservation or confirm its
                    // lock until the actual matching flip completes.
                    let was_stalled = n.frames.stall_reported;
                    if !n.active || !n.frames.completed(receipt) { return; }
                    let output=n.output.clone();
                    n.presentation_receipt.presented(receipt.serial,&output,metadata.as_ref().copied(),data.state.isolation_enabled().then_some(&data.state.domain_outputs));
                    n.hidden_imports.presented();
                    data.state.visibility.frozen_scene.completed(receipt.serial);
                    #[cfg(debug_assertions)]
                    { data.state.stats.pending_flip_ms = 0; }
                    if was_stalled {
                        #[cfg(debug_assertions)]
                        { data.state.stats.late_flips += 1; }
                        eprintln!("DRM delayed receipt completed");
                    }
                    #[cfg(debug_assertions)]
                    { data.state.stats.presented += 1; }
                    if let Some(failures) = n.allocation_recovery.completed_flip() {
                        #[cfg(debug_assertions)]
                        { data.state.stats.allocation_recoveries += 1; }
                        eprintln!("DRM allocation recovered after {failures} failures and completed flip");
                    }
                    if receipt.protected {
                        if let Some(c) = data.state.lock_confirmation.take() {
                            c.lock();
                        }
                    }
                    if receipt.protected && data.state.locked {
                        if let Some(surface) = data.state.lock_surface.as_ref() {
                            smithay::desktop::utils::send_frames_surface_tree(
                                surface.wl_surface(),
                                &n.output,
                                data.state.start_time.elapsed(),
                                Some(Duration::ZERO),
                                |_, _| Some(n.output.clone()),
                            );
                        }
                    } else if !receipt.protected && !data.state.locked {
                        crate::drag::frame(&data.state, &n.output);
                        // Exact accepted/presented scene, not a current mapped
                        // list changed by freeze, unfreeze or workspace input.
                        for w in n.hidden_imports.presented_windows().iter().filter(|w|data.state.window_order.contains(w)) {
                            w.send_frame(
                                &n.output,
                                data.state.start_time.elapsed(),
                                Some(Duration::ZERO),
                                |_, _| Some(n.output.clone()),
                            );
                        }
                    }
                } else {
                    if n.frames.cancel() { n.allocation_recovery.defer(std::time::Instant::now()); }
                    n.presentation_receipt.discard();
                    data.state.visibility.frozen_scene.cancel_pending();
                    #[cfg(debug_assertions)]
                    { data.state.stats.pending_flip_ms = 0; }
                    if let Err(e) = completion {
                        // Completing an older flip can fail to submit the
                        // desktop queued behind it. Force a full retry while
                        // retaining the actual scanout and its storage.
                        n.last_desktop_valid = false;
                        n.last_desktop.clear();
                        n.surface.reset_buffer_ages();
                        eprintln!("DRM frame completion: {e}");
                    }
                }
            }
            DrmEvent::Error(e) => eprintln!("DRM event: {e}"),
        })
        .map_err(|e| e.error)?;
    let mut input = Libinput::new_with_udev(session.clone());
    input
        .udev_assign_seat(&session.seat)
        .map_err(|_| "libinput seat assignment failed")?;
    event_loop
        .handle()
        .insert_source(LibinputInputBackend::new(input.clone()), {
            let mut devices: Vec<smithay::reexports::input::Device> = Vec::new();
            let mut applied = None;
            let mut last_leds = None;
            move |event, _, data| {
                use smithay::backend::input::InputEvent;
                match &event {
                    InputEvent::DeviceAdded { device } => {
                        devices.push(device.clone());
                        applied = None;
                    }
                    InputEvent::DeviceRemoved { device } => devices.retain(|d| d != device),
                    _ => {}
                }
                data.state.process_input_event(event);
                let leds = data.state.interpretation_keyboard().led_state();
                if applied.is_none() || last_leds != Some(leds) {
                    for device in &mut devices {
                        if device
                            .has_capability(smithay::reexports::input::DeviceCapability::Keyboard)
                        {
                            device.led_update(leds.into());
                        }
                    }
                    last_leds = Some(leds);
                }
                let cfg = &data.state.input_config;
                if applied.as_ref() != Some(cfg) {
                    for device in &mut devices {
                        apply_input_config(device, cfg);
                    }
                    applied = Some(cfg.clone());
                }
            }
        })
        .map_err(|e| e.error)?;
    let n = native.clone();
    event_loop
        .handle()
        .insert_source(session_notifier, move |event, _, data| {
            let mut n = n.borrow_mut();
            use crate::logind::Event;
            use smithay::reexports::calloop::channel::Event as Channel;
            match event {
                Channel::Closed | Channel::Msg(Event::Removed) => data.state.loop_signal.stop(),
                Channel::Msg(Event::Pause(ack)) => {
                    data.state.share.suspend();
                    data.state.retire_suspended_keys();
                    data.state.drag = None;
                    data.state.cancel_panel_drag();
                    n.backdrop = None;
                    n.lock_image = None;
                    n.active = false;
                    data.state.set_output_active(false);
                    n.frames.cancel();
                    n.presentation_receipt.reset();
                    data.state.presentation_feedback.discard();
                    #[cfg(debug_assertions)]
                    { data.state.stats.pending_flip_ms = 0; }
                    n.allocation_recovery.defer(std::time::Instant::now());
                    input.suspend();
                    n.drm.pause();
                    if ack {
                        session.paused();
                    }
                }
                Channel::Msg(Event::Resume) => {
                    if n.drm.activate(false).is_ok() {
                        let _ = input.resume();
                        let _ = n.surface.reset_state();
                        n.last_desktop_valid = false;
                        n.last_desktop.clear();
                        n.surface.reset_buffers();
                        n.active = true;
                        n.display_cleanup.buffers_reset_on_resume();
                        data.state.set_output_active(true);
                        n.screen_off = false;
                        if let Err(e) = n.draw(data) {
                            eprintln!("DRM resume: {e}");
                        }
                    }
                }
            }
        })
        .map_err(|e| e.error)?;
    std::env::set_var("WAYLAND_DISPLAY", &data.state.socket_name);
    native.borrow_mut().draw(data)?;
    use smithay::reexports::calloop::{Dispatcher,timer::{Timer,TimeoutAction}};
    use std::{cell::Cell,time::Instant};
    let initial=Instant::now()+Duration::from_millis(100);
    // A cursor-shape transition can introduce a sooner animation deadline
    // while the idle housekeeping timer is still armed for 500ms.
    let armed=Rc::new(Cell::new((initial,false)));
    let fired=armed.clone();
    let housekeeping=Rc::new(Cell::new(Instant::now()));
    let callback_house=housekeeping.clone();
    let timer=Dispatcher::new(Timer::from_deadline(initial),move |_,_,data:&mut CalloopData|{
        let mut last=callback_house.get();
        maintain_native(data,&mut last);callback_house.set(last);
        let next=Instant::now()+legacy_native_delay(&data.state);
        fired.set((next,true));
        TimeoutAction::ToInstant(next)
    });
    let handle=data.state.loop_handle.clone();
    let token=handle.register_dispatcher(timer.clone())?;
    let n=native.clone();
    let mut fallback=false;
    data.state.native_wakeup=Some(Box::new(move |data|{
        let mut backend=n.borrow_mut();
        if let Err(e)=backend.draw(data){eprintln!("DRM dispatch: {e}");}
        if fallback{return;}
        let now=Instant::now();
        let desired=backend.next_deadline(&data.state,housekeeping.get(),now);
        let (current,was_fired)=armed.get();
        if was_fired||desired<current{
            timer.as_source_mut().set_deadline(desired);
            if let Err(e)=handle.update(&token){
                eprintln!("Native timer rearm failed; retaining bounded polling: {e}");
                handle.remove(token);
                let mut house=Instant::now();
                let _=handle.insert_source(Timer::from_duration(Duration::from_millis(16)),move |_,_,data|{
                    maintain_native(data,&mut house);
                    TimeoutAction::ToDuration(crate::cursor::deadline().map_or(legacy_native_delay(&data.state),|at|legacy_native_delay(&data.state).min(at.saturating_duration_since(Instant::now()).max(Duration::from_millis(16)))))
                });
                fallback=true;
            }else{armed.set((desired,false));}
        }
    }));
    Ok(())
}

// Distinguish due maintenance from already-serviced visual boundaries.
// An unexpected still-overdue obligation gets a bounded retry, not a 1ms spin.
struct WakePlan{now:std::time::Instant,next:std::time::Instant}
impl WakePlan{
    fn new(now:std::time::Instant)->Self{Self{now,next:now+Duration::from_secs(30)}}
    fn after(&mut self,delay:Duration){self.next=self.next.min(self.now+delay.max(Duration::from_millis(1)));}
    fn required(&mut self,at:std::time::Instant){self.after(at.checked_duration_since(self.now).filter(|d|!d.is_zero()).unwrap_or(Duration::from_millis(100)));}
    fn control(&mut self,at:std::time::Instant){self.after(at.saturating_duration_since(self.now));}
    fn drawer(&mut self, radio: std::time::Instant, media: Option<std::time::Instant>) {
        self.required(radio + Duration::from_secs(4));
        if let Some(at) = media { self.required(at + Duration::from_secs(2)); }
    }
    fn drawer_motion(&mut self, scroll: Option<std::time::Instant>, stopwatch: bool) {
        if scroll.is_some_and(|at| self.now.saturating_duration_since(at) < Duration::from_millis(140)) {
            self.after(Duration::from_millis(16));
        }
        if stopwatch { self.after(Duration::from_millis(100)); }
    }
    fn import_deadline(&mut self,at:Option<std::time::Instant>){if let Some(at)=at{self.required(at);}}
    fn boundary(&mut self,at:std::time::Instant){if at>self.now{self.next=self.next.min(at);}}
}
impl Native{
    fn next_deadline(&self,state:&MyWm,housekeeping:std::time::Instant,now:std::time::Instant)->std::time::Instant{
        let mut plan=WakePlan::new(now);
        #[cfg(debug_assertions)]
        if let Some(at)=crate::diagnostics::next_deadline(state){plan.required(at);}
        if state.has_polled_children(){plan.required(housekeeping+Duration::from_millis(500));}
        for (start,_,_) in &state.ipc_subscribers{plan.required(*start+Duration::from_secs(20));}
        if let Some((_,_,_,at))=state.held_control{
            plan.control(at);
        }
        if visible_drawer(state) {
            // Input and worker replies already wake calloop.
            let media = state.media_checked.filter(|_| crate::render::quick_panel_visible(state));
            plan.drawer(state.radio_checked, media);
            plan.drawer_motion(state.history_motion.map(|(_, at)| at),
                state.timer_menu == Some(3) && state.clock_app.started.is_some());
            if state.timer_menu == Some(0) || (state.timer_menu.is_some_and(|p| p < 3) && !state.timers.is_empty())
                || (state.settings_menu.is_none() && !state.history_expanded && !state.submenu_open())
            {
                let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                let seconds = if state.timer_menu.is_some() { 1 } else { 60 - wall.as_secs() % 60 };
                plan.after(Duration::from_secs(seconds) - Duration::from_nanos(wall.subsec_nanos() as u64));
            }
            if let Some((_, _, until)) = state.display_rollback.filter(|_| state.settings_menu.is_some()) {
                let left = until.saturating_duration_since(now).as_millis() as u64;
                if left > 0 { plan.after(Duration::from_millis((left - 1) % 1000 + 1)); }
            }
        }
        if !self.active{return plan.next;}
        if let Some(at)=state.share.parked_deadline(){plan.required(at);}
        if self.frames.pending(){
            if !self.frames.stall_reported{
                if let Some(at)=self.frames.queued_at{plan.required(at+Duration::from_secs(1));}
            }
            // VBlank wakes calloop. After the once-only stall diagnostic,
            // never hammer the pending scanout with periodic render attempts.
            return plan.next;
        }
        if let Some(at)=self.allocation_recovery.retry_after.filter(|at|*at>now){
            plan.required(at);return plan.next;
        }
        if let Some((_,_,at))=state.display_rollback{plan.required(at);}
        // Wall-clock alarms retain the old half-second recheck only while
        // actually scheduled, including clock jumps and failed persistence.
        if !state.timers.is_empty(){plan.after(Duration::from_millis(500));}
        if !state.locked&&!state.idle_inhibited()&&state.input_config.idle_lock_seconds!=0{
            plan.required(state.last_activity+Duration::from_secs(state.input_config.idle_lock_seconds));
        }
        if !self.screen_off&&!state.idle_inhibited()&&state.input_config.idle_screen_off_seconds!=0{
            plan.required(state.last_activity+Duration::from_secs(state.input_config.idle_screen_off_seconds));
        }
        plan.import_deadline(self.display_cleanup.maintenance_deadline(
            self.renderer.validation_deadline(), self.hidden_imports.deadline()));
        plan.import_deadline(self.draw_failure_retry.deadline());
        if self.screen_off{return plan.next;}
        if state.input_config.cursor_hide_seconds!=0{
            if let Some(at)=state.cursor_activity{plan.boundary(at+Duration::from_secs(state.input_config.cursor_hide_seconds));}
        }
        if let Some(at)=crate::cursor::deadline(){plan.after(at.saturating_duration_since(now));}
        if let Some((_,_,until))=state.osd{plan.required(until);}
        if state.share.live_active()||crate::render::capture_flash_wake(state)||state.pending_frame.is_some()||state.screenshot||state.full_shots!=0||state.ipc_capture_inflight{
            plan.after(Duration::from_millis(16));
        }
        if state.share.portal.has_pending(){plan.after(Duration::from_millis(100));}
        if state.selecting||state.drag.is_some()||state.panel_drag.is_some()||state.dnd.is_some(){
            plan.after(Duration::from_millis(100));
        }
        if active_notice_retry_visible(state.locked,state.frozen.is_some(),crate::render::drawer_open(state),
            state.notice_history,self.font.is_some()) && state.notices.as_ref().is_some_and(|n|
                crate::render::active_notices_pending()||n.try_active_count().is_none()) {
            plan.after(Duration::from_millis(100));
        }
        if state.internal_lock{
            // Lock clock and sender/header state: bounded wall-time recheck
            // plus actual media-worker results (which already wake calloop).
            plan.after(Duration::from_secs(5));
            plan.after(Duration::from_secs(60-crate::panel::epoch()%60));
            if let Some(at)=state.media_checked.filter(|at|*at+Duration::from_secs(10)>now){plan.boundary(at+Duration::from_secs(10));}
            else{plan.after(Duration::from_millis(500));}
        }
        if !self.display_cleanup.pending()&&self.last_desktop_valid&&self.ui_scene.is_empty()&&self.frost.is_empty()&&!state.locked&&!crate::render::drawer_open(state)&&!state.selecting&&!state.share.live_active()&&state.dnd.is_none()&&state.drag.is_none()&&self.composite_clients{
            if let Some(at)=self.last_render{plan.required(at+self.trim_delay);}
        }
        plan.next
    }
}
#[test]
fn held_control_waits_for_repeat_unless_other_work_is_due() {
    let now = std::time::Instant::now();
    for ms in [190, 2000] {
        let mut plan = WakePlan::new(now);
        plan.control(now + Duration::from_millis(ms));
        assert_eq!(plan.next, now + Duration::from_millis(ms));
        plan.after(Duration::from_millis(16));
        plan.control(now + Duration::from_millis(ms));
        assert_eq!(plan.next, now + Duration::from_millis(16));
    }
    let mut plan = WakePlan::new(now);
    plan.control(now - Duration::from_millis(1));
    assert_eq!(plan.next, now + Duration::from_millis(1));
}

#[test]
fn idle_wake_plan_ignores_serviced_boundaries_and_backs_off_stale_obligations(){
    let now=std::time::Instant::now();let mut p=WakePlan::new(now);
    p.boundary(now-Duration::from_secs(1));assert_eq!(p.next,now+Duration::from_secs(30));
    p.boundary(now+Duration::from_secs(2));assert_eq!(p.next,now+Duration::from_secs(2));
    p.required(now-Duration::from_secs(1));assert_eq!(p.next,now+Duration::from_millis(100));
    p.after(Duration::from_millis(16));assert_eq!(p.next,now+Duration::from_millis(16));
}

#[test]
fn failed_draw_wakes_visible_callback_retry_without_unrelated_input() {
    let now = std::time::Instant::now();
    let mut retry = DrawFailureRetry::default();
    let mut idle = WakePlan::new(now);
    idle.import_deadline(retry.deadline());
    assert_eq!(idle.next, now + Duration::from_secs(30));
    // A transient error happened before any real frame could be queued.
    // The compositor will re-enter its ordinary draw/callback path promptly
    // even if the waiting client sends no further event.
    retry.failed(now, true, false, false, false);
    let mut wake = WakePlan::new(now);
    wake.import_deadline(retry.deadline());
    assert_eq!(wake.next, now + Duration::from_millis(100));
    let mut at = wake.next;
    for delay in [200, 400, 800, 1000, 1000] {
        retry.failed(at, true, false, false, false);
        let mut wake = WakePlan::new(at);
        wake.import_deadline(retry.deadline());
        assert_eq!(wake.next, at + Duration::from_millis(delay));
        at = wake.next;
    }
    // First successful draw retires the special wake and its backoff.
    retry.clear();
    let mut idle = WakePlan::new(at);
    idle.import_deadline(retry.deadline());
    assert_eq!(idle.next, at + Duration::from_secs(30));
    retry.failed(at, true, false, false, false);
    assert_eq!(retry.deadline(), Some(at + Duration::from_millis(100)));
}

#[test]
fn draw_failure_retry_never_duplicates_real_flip_or_existing_recovery() {
    let now = std::time::Instant::now();
    let mut retry = DrawFailureRetry::default();
    for (active, pending, allocator, cleanup) in [
        (false, false, false, false), // VT inactive
        (true, true, false, false),   // real outstanding KMS flip
        (true, false, true, false),   // allocation backoff already owns wake
        (true, false, false, true),   // GL cleanup already owns wake
    ] {
        retry.failed(now, true, false, false, false);
        assert!(retry.deadline().is_some());
        retry.failed(now, active, pending, allocator, cleanup);
        assert_eq!(retry.deadline(), None);
        assert_eq!(retry.failures, 0);
    }
}

#[test]
fn offscreen_validation_deadline_is_one_shot() {
    let now = std::time::Instant::now();
    let expiry = now + Duration::from_secs(15);
    let mut pending = WakePlan::new(now);
    pending.import_deadline(Some(expiry));
    assert_eq!(pending.next, expiry);
    // After servicing the lease, no import-specific wake remains.
    let mut serviced = WakePlan::new(expiry);
    serviced.import_deadline(None);
    assert_eq!(serviced.next, expiry + Duration::from_secs(30));
    // If context activation failed, normal bounded retry remains available.
    let mut failed = WakePlan::new(expiry);
    failed.import_deadline(Some(expiry));
    assert_eq!(failed.next, expiry + Duration::from_millis(100));
    // Hidden-import cleanup can fail before any allocator recovery. A
    // cleanup-only deadline must back off independently of scanout.
    let recovery = AllocationRecovery::default();
    let mut cleanup = DisplayCleanup::default();
    cleanup.failed(expiry);
    assert_eq!(cleanup.deadline(), Some(expiry + Duration::from_millis(100)));
    assert!(!recovery.active());
    cleanup.drain(|| Ok::<_, ()>(())).unwrap();
    assert_eq!(cleanup.deadline(), None);
}

// Drawer state survives VT pause and DPMS. It is not visible just because
// its menu model is still open. The output-active receipt is set only on
// actual native pause/clear/resume transitions; never infer it from focus.
fn active_notice_retry_visible(locked:bool,frozen:bool,drawer:bool,history:bool,font:bool)->bool{
    !locked&&!frozen&&!drawer&&!history&&font
}
#[test]
fn notice_retry_only_while_active_popup_can_be_drawn(){
    assert!(active_notice_retry_visible(false,false,false,false,true));
    assert!(!active_notice_retry_visible(true,false,false,false,true));
    assert!(!active_notice_retry_visible(false,true,false,false,true));
    assert!(!active_notice_retry_visible(false,false,true,false,true));
    assert!(!active_notice_retry_visible(false,false,false,true,true));
    assert!(!active_notice_retry_visible(false,false,false,false,false));
}
fn drawer_visible(open:bool,output_active:bool,locked:bool,frozen:bool)->bool{
    open&&output_active&&!locked&&!frozen
}
fn visible_drawer(state:&MyWm)->bool{
    drawer_visible(crate::render::drawer_open(state),state.visibility.is_output_active(),state.locked,state.frozen.is_some())
}

#[test]
fn drawer_sleeps_until_refresh_unless_animating() {
    let now = std::time::Instant::now();
    let mut plan = WakePlan::new(now);
    plan.drawer(now, None);
    assert_eq!(plan.next, now + Duration::from_secs(4));
    plan.drawer(now, Some(now));
    plan.drawer_motion(Some(now - Duration::from_millis(140)), false);
    assert_eq!(plan.next, now + Duration::from_secs(2));
    plan.drawer_motion(None, true);
    assert_eq!(plan.next, now + Duration::from_millis(100));
    plan.drawer_motion(Some(now), false);
    assert_eq!(plan.next, now + Duration::from_millis(16));
    plan.control(now + Duration::from_millis(5));
    plan.drawer(now, Some(now));
    assert_eq!(plan.next, now + Duration::from_millis(5));
}

#[test]
fn hidden_drawer_has_no_drawer_wake_deadline_until_visible_again(){
    let now=std::time::Instant::now();
    // Open drawer retained across VT/DPMS, lock, frozen overlay and resume.
    for (open,active,locked,frozen,expected) in [
        (true,true,false,false,true),
        (true,false,false,false,false),
        (true,true,true,false,false),
        (true,true,false,true,false),
        (false,true,false,false,false),
        (true,true,false,false,true),
    ]{
        let visible=drawer_visible(open,active,locked,frozen);
        assert_eq!(visible,expected);
        let mut plan=WakePlan::new(now);
        // Independent future maintenance must remain armed.
        plan.required(now+Duration::from_secs(2));
        if visible { plan.drawer(now - Duration::from_secs(3), None); }
        assert_eq!(plan.next,now+if expected{Duration::from_secs(1)}else{Duration::from_secs(2)});
    }
}

#[test]
fn hidden_capture_flash_has_no_16ms_wake_and_visible_flash_keeps_existing_cadence(){
    let now=std::time::Instant::now();
    for (active,locked,selecting,frozen,screenshot,expected) in [
        (true,false,false,false,false,true),(true,false,true,false,false,false),
        (true,false,false,true,false,false),(false,false,false,false,false,false),
        (true,true,false,false,false,false),(true,false,false,false,true,false),
    ]{
        let visible=crate::render::capture_flash_visible_flags(active,locked,selecting,frozen,screenshot);
        assert_eq!(visible,expected);
        let mut plan=WakePlan::new(now);
        plan.required(now+Duration::from_secs(2));
        if selecting||frozen{plan.after(Duration::from_millis(100));}
        if visible{plan.after(Duration::from_millis(16));}
        let next=if expected{Duration::from_millis(16)}else if selecting||frozen{Duration::from_millis(100)}else{Duration::from_secs(2)};
        assert_eq!(plan.next,now+next);
    }
}

fn maintain_native(data:&mut CalloopData,housekeeping:&mut std::time::Instant){
    if housekeeping.elapsed()>=Duration::from_millis(500){
        data.state.reap();*housekeeping=std::time::Instant::now();
    }
    #[cfg(debug_assertions)]
    crate::diagnostics::tick(&mut data.state);
    data.state.repeat_control();
    if visible_drawer(&data.state)&&data.state.radio_checked.elapsed()>=Duration::from_secs(4){
        data.state.radio_checked=std::time::Instant::now();let _=data.state.radio_refresh.try_send(());
    }
}
fn legacy_native_delay(state:&MyWm)->Duration{
    if let Some((_,_,_,deadline))=state.held_control{
        deadline.saturating_duration_since(std::time::Instant::now()).clamp(Duration::from_millis(1),Duration::from_millis(25))
    }else if state.share.live_active()||crate::render::capture_flash_wake(state){Duration::from_millis(16)}
    else if state.share.has_parked(){Duration::from_secs(1)}
    else if visible_drawer(state)||state.osd.is_some()||state.notices.as_ref().is_some_and(|n|n.active_count()>0){Duration::from_millis(100)}
    else {Duration::from_millis(500)}
}

fn apply_input_config(
    device: &mut smithay::reexports::input::Device,
    cfg: &crate::config::InputConfig,
) {
    let touchpad = device.config_tap_finger_count() > 0;
    if device.config_accel_is_available() {
        let _ = device.config_accel_set_speed(if touchpad {
            cfg.touchpad_sensitivity
        } else {
            cfg.mouse_sensitivity
        });
    }
    if touchpad {
        let _ = device.config_scroll_set_natural_scroll_enabled(cfg.natural_scroll);
        let _ = device.config_scroll_set_method(smithay::reexports::input::ScrollMethod::TwoFinger);
        let _ = device.config_tap_set_drag_lock_enabled(cfg.drag_lock);
        let _ = device.config_dwt_set_enabled(cfg.disable_while_typing);
    }
}

#[cfg(test)]
mod blur_tests;
#[cfg(test)]
mod readback_pbo_tests;

#[test]
fn compositor_signal_dispatches_without_an_ordinary_event() {
    use smithay::reexports::calloop::EventLoop;
    let mut event_loop=EventLoop::<()>::try_new().unwrap();
    let signal=event_loop.get_signal();
    let wake=signal.clone();
    let worker=std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        wake.wakeup();
    });
    let start=std::time::Instant::now();
    event_loop.run(Some(Duration::from_secs(2)),&mut (),|_|signal.stop()).unwrap();
    worker.join().unwrap();
    assert!(start.elapsed()<Duration::from_secs(1),"notification wake must dispatch promptly");
}


#[test]
fn calloop_idle_timer_rearms_early_and_then_parks(){
    use smithay::reexports::calloop::{Dispatcher,EventLoop,timer::{Timer,TimeoutAction}};
    use std::time::Instant;
    let mut event_loop=EventLoop::<u32>::try_new().unwrap();
    let handle=event_loop.handle();
    let timer=Dispatcher::new(Timer::from_duration(Duration::from_secs(30)),|_,_,count:&mut u32|{*count+=1;TimeoutAction::ToDuration(Duration::from_millis(500))});
    let token=handle.register_dispatcher(timer.clone()).unwrap();
    let mut count=0;
    event_loop.dispatch(Some(Duration::from_millis(200)),&mut count).unwrap();assert_eq!(count,0);
    timer.as_source_mut().set_deadline(Instant::now()+Duration::from_millis(20));
    handle.update(&token).unwrap();
    event_loop.dispatch(Some(Duration::from_secs(1)),&mut count).unwrap();assert_eq!(count,1);
    timer.as_source_mut().set_deadline(Instant::now()+Duration::from_secs(30));
    handle.update(&token).unwrap();
    event_loop.dispatch(Some(Duration::from_millis(550)),&mut count).unwrap();assert_eq!(count,1);
}

#[cfg(test)]
mod space_refresh_tests {
    use smithay::{
        desktop::{Space, space::SpaceElement},
        output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
        utils::{IsAlive, Logical, Point, Rectangle, Transform},
    };
    use std::{cell::Cell, rc::Rc};

    #[derive(Default)]
    struct Counters {
        entered: Cell<usize>,
        left: Cell<usize>,
        refreshed: Cell<usize>,
        last_overlap: Cell<Option<Rectangle<i32, Logical>>>,
    }
    #[derive(Clone)]
    struct Element(Rc<Counters>);
    impl PartialEq for Element {
        fn eq(&self, other: &Self) -> bool { Rc::ptr_eq(&self.0, &other.0) }
    }
    impl IsAlive for Element {
        fn alive(&self) -> bool { true }
    }
    impl SpaceElement for Element {
        fn bbox(&self) -> Rectangle<i32, Logical> {
            Rectangle::new((0, 0).into(), (80, 80).into())
        }
        fn is_in_input_region(&self, _: &Point<f64, Logical>) -> bool { true }
        fn set_activate(&self, _: bool) {}
        fn output_enter(&self, _: &Output, overlap: Rectangle<i32, Logical>) {
            self.0.entered.set(self.0.entered.get() + 1);
            self.0.last_overlap.set(Some(overlap));
        }
        fn output_leave(&self, _: &Output) {
            self.0.left.set(self.0.left.get() + 1);
        }
        fn refresh(&self) { self.0.refreshed.set(self.0.refreshed.get() + 1); }
    }
    fn test_output(index: usize) -> Output {
        let output = Output::new(format!("refresh-test-{index}"), PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "test".into(),
            model: "test".into(),
        });
        output.change_current_state(
            Some(Mode { size: (100, 100).into(), refresh: 60_000 }),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
        output
    }

    #[test]
    fn stable_space_refresh_has_no_output_scratch_allocations() {
        let mut space = Space::<Element>::default();
        let output = test_output(0);
        space.map_output(&output, (0, 0));
        let windows: Vec<_> = (0..8).map(|_| Element(Rc::new(Counters::default()))).collect();
        for window in &windows {
            space.map_element(window.clone(), (0, 0), false);
        }
        space.refresh();
        let counts = crate::render::cache_tests::count_allocations(|| {
            for _ in 0..100 { space.refresh(); }
        });
        eprintln!("stable Space::refresh 100 iterations, alloc/realloc/free: {counts:?}");
        if std::env::var_os("MYWM_EXPECT_REFRESH_BASELINE").is_some() {
            assert!(counts[0] >= 100 && counts[2] >= 100, "{counts:?}");
        } else {
            assert_eq!(counts, [0, 0, 0]);
        }
        for window in &windows {
            assert_eq!(window.0.entered.get(), 1);
            assert_eq!(window.0.left.get(), 0);
            assert_eq!(window.0.refreshed.get(), 101);
        }
    }

    #[test]
    fn refresh_preserves_overlap_change_leave_remap_and_many_outputs() {
        let mut space = Space::<Element>::default();
        let output = test_output(0);
        let window = Element(Rc::new(Counters::default()));
        space.map_output(&output, (0, 0));
        space.map_element(window.clone(), (0, 0), false);
        space.refresh();
        assert_eq!(window.0.entered.get(), 1);
        let size = window.0.last_overlap.get().unwrap().size;
        assert_eq!((size.w, size.h), (80, 80));

        space.map_element(window.clone(), (40, 0), false);
        space.refresh();
        assert_eq!(window.0.entered.get(), 2);
        let size = window.0.last_overlap.get().unwrap().size;
        assert_eq!((size.w, size.h), (60, 80));

        space.map_element(window.clone(), (120, 0), false);
        space.refresh();
        assert_eq!(window.0.left.get(), 1);
        space.map_element(window.clone(), (0, 0), false);
        space.refresh();
        assert_eq!(window.0.entered.get(), 3);
        space.unmap_output(&output);
        space.refresh();
        assert_eq!(window.0.left.get(), 2);

        // Inline capacity is an optimization, not a monitor-count cap.
        let outputs: Vec<_> = (1..=6).map(test_output).collect();
        for output in &outputs { space.map_output(output, (0, 0)); }
        space.refresh();
        assert_eq!(window.0.entered.get(), 9);
        space.refresh();
        assert_eq!(window.0.entered.get(), 9);
        for output in &outputs { space.unmap_output(output); }
        space.refresh();
        assert_eq!(window.0.left.get(), 8);
    }
}
