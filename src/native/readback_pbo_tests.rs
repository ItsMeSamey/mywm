//! Isolated software-EGL regression for the actual pinned Smithay ExportMem methods.
use smithay::{
    backend::{
        allocator::Fourcc,
        egl::{ffi::egl, native::EGLSurfacelessDisplay, EGLContext, EGLDisplay},
        renderer::{
            gles::{ffi, GlesError, GlesMapping, GlesRenderer, GlesTexture},
            Bind, ExportMem, Frame, Offscreen, Renderer,
        },
    },
    utils::{Rectangle, Transform},
};
use ffi::types::{GLenum, GLint, GLsizei, GLuint};
use std::{cell::Cell, ffi::{c_char, c_void, CStr, OsStr}, mem::transmute, path::Path, sync::OnceLock};

type EglProcReturn = egl::types::__eglMustCastToProperFunctionPointerType;
type EglProc = unsafe extern "system" fn(*const c_char) -> EglProcReturn;
static REAL_PROC: OnceLock<EglProc> = OnceLock::new();

fn real_address(name: &CStr) -> *const c_void {
    unsafe { REAL_PROC.get().expect("resolver initialized")(name.as_ptr()) as *const c_void }
}
// The generated EGL resolver has process-global storage. This ignored test
// runs alone in a dedicated, device-free process; replace it only while the
// renderer builds its own GLES function table and restore it on every exit.
unsafe extern "system" fn hooked_resolver(name: *const c_char) -> EglProcReturn {
    if !name.is_null() {
        match unsafe { CStr::from_ptr(name) }.to_bytes() {
            b"glGenBuffers" => return gen_buffers as *const c_void as EglProcReturn,
            b"glReadPixels" => return read_pixels as *const c_void as EglProcReturn,
            _ => {}
        }
    }
    unsafe { REAL_PROC.get().expect("resolver initialized")(name) }
}
struct RestoreResolver(EglProc);
impl Drop for RestoreResolver {
    fn drop(&mut self) {
        egl::GetProcAddress::load_with(|_| self.0 as *const c_void);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode { Ok, InvalidValue, InvalidEnum }
#[derive(Clone, Copy)]
struct Trace {
    armed: bool,
    mode: Mode,
    generated: i32,
    name: GLuint,
    bound: GLuint,
    bytes: GLint,
    reads: u32,
}
impl Trace {
    const fn empty(mode: Mode, armed: bool) -> Self {
        Self { armed, mode, generated: 0, name: 0, bound: 0, bytes: 0, reads: 0 }
    }
}
thread_local! {
    static TRACE: Cell<Trace> = const { Cell::new(Trace::empty(Mode::Ok, false)) };
}
fn arm(mode: Mode) {
    TRACE.with(|trace| trace.set(Trace::empty(mode, true)));
}
fn take_trace() -> Trace {
    TRACE.with(|trace| trace.replace(Trace::empty(Mode::Ok, false)))
}
unsafe extern "system" fn gen_buffers(n: GLsizei, names: *mut GLuint) {
    let real: unsafe extern "system" fn(GLsizei, *mut GLuint) =
        unsafe { transmute(real_address(c"glGenBuffers")) };
    unsafe { real(n, names); }
    TRACE.with(|state| {
        let mut trace = state.get();
        if trace.armed {
            trace.generated += n;
            if n > 0 { trace.name = unsafe { *names }; }
            state.set(trace);
        }
    });
}
unsafe extern "system" fn read_pixels(
    x: GLint, y: GLint, width: GLsizei, height: GLsizei,
    format: GLenum, layout: GLenum, destination: *mut c_void,
) {
    let real: unsafe extern "system" fn(GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *mut c_void) =
        unsafe { transmute(real_address(c"glReadPixels")) };
    let get_int: unsafe extern "system" fn(GLenum, *mut GLint) =
        unsafe { transmute(real_address(c"glGetIntegerv")) };
    let get_size: unsafe extern "system" fn(GLenum, GLenum, *mut GLint) =
        unsafe { transmute(real_address(c"glGetBufferParameteriv")) };
    let mode = TRACE.with(|state| {
        let mut trace = state.get();
        if !trace.armed { return Mode::Ok; }
        let mut bound = 0;
        unsafe {
            get_int(ffi::PIXEL_PACK_BUFFER_BINDING, &mut bound);
            if bound != 0 { get_size(ffi::PIXEL_PACK_BUFFER, ffi::BUFFER_SIZE, &mut trace.bytes); }
        }
        trace.bound = bound as GLuint;
        trace.reads += 1;
        state.set(trace);
        trace.mode
    });
    let width = if mode == Mode::InvalidValue { -1 } else { width };
    let format = if mode == Mode::InvalidEnum { u32::MAX } else { format };
    // This is a real GL call. Invalid arguments fail the actual driver call only
    // after the production code has allocated/bound valid PBO storage.
    unsafe { real(x, y, width, height, format, layout, destination); }
}
fn invoke(
    renderer: &mut GlesRenderer, source: &mut GlesTexture,
    copy_texture: bool, mode: Mode, format: Fourcc,
) -> Result<(Result<GlesMapping, GlesError>, Trace), GlesError> {
    let region = Rectangle::from_size((8, 8).into());
    if copy_texture {
        arm(mode);
        let result = renderer.copy_texture(source, region, format);
        Ok((result, take_trace()))
    } else {
        let target = renderer.bind(source)?;
        arm(mode);
        let result = renderer.copy_framebuffer(&target, region, format);
        Ok((result, take_trace()))
    }
}
#[test]
#[ignore = "explicitly isolated software EGL test; no hardware, display, session or user media"]
fn readback_pbo_error_paths_retire_real_gl_buffer() -> Result<(), Box<dyn std::error::Error>> {
    // Guard the generated process-global resolver even if someone bypasses
    // the dedicated runner: exactly this ignored test, one test thread.
    assert_eq!(std::env::args().skip(1).collect::<Vec<_>>(), [
        "native::readback_pbo_tests::readback_pbo_error_paths_retire_real_gl_buffer",
        "--exact", "--ignored", "--nocapture", "--test-threads=1",
    ]);
    assert_eq!(std::env::var_os("MYWM_TEST_SOFTWARE_EGL").as_deref(), Some(OsStr::new("1")));
    assert_eq!(std::env::var_os("LIBGL_ALWAYS_SOFTWARE").as_deref(), Some(OsStr::new("1")));
    assert!(std::env::var_os("DISPLAY").is_none());
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
    assert!(std::env::var_os("WAYLAND_SOCKET").is_none());
    assert!(!Path::new("/dev/dri").exists());
    assert!(!Path::new("/dev/nvidiactl").exists());
    let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay)? };
    let context = EGLContext::new(&display)?;
    // Validate real entrypoints while the native context is current *before*
    // the intercepted renderer constructor can invoke any function pointers.
    unsafe { context.make_current()?; }
    let real = unsafe { *egl::LIB.get::<EglProc>(b"eglGetProcAddress\0")? };
    assert!(REAL_PROC.set(real).is_ok());
    for name in [c"glGenBuffers", c"glReadPixels", c"glGetIntegerv", c"glGetBufferParameteriv", c"glGetString"] {
        assert!(!real_address(name).is_null());
    }
    let get_string: unsafe extern "system" fn(GLenum) -> *const u8 =
        unsafe { transmute(real_address(c"glGetString")) };
    let name = unsafe { get_string(ffi::RENDERER) };
    assert!(!name.is_null());
    let name = unsafe { CStr::from_ptr(name.cast()) }.to_string_lossy();
    assert!(name.contains("llvmpipe") || name.contains("softpipe"), "not software EGL: {name}");
    let restore = RestoreResolver(real);
    egl::GetProcAddress::load_with(|_| hooked_resolver as *const c_void);
    let result = unsafe { GlesRenderer::new(context) };
    drop(restore);
    let mut renderer = result?;
    renderer.with_context(|gl| {
        let name = unsafe { gl.GetString(ffi::RENDERER) };
        assert!(!name.is_null());
        let name = unsafe { CStr::from_ptr(name.cast()) }.to_string_lossy();
        assert!(name.contains("llvmpipe") || name.contains("softpipe"), "not software EGL: {name}");
        // Verify the global loader has already been restored. The renderer
        // retains its exclusively test-local GLES dispatch table.
        assert_eq!(unsafe { smithay::backend::egl::get_proc_address("glGenBuffers") }, real_address(c"glGenBuffers"));
        assert_eq!(unsafe { smithay::backend::egl::get_proc_address("glReadPixels") }, real_address(c"glReadPixels"));
    })?;
    let mut texture = renderer.create_buffer(Fourcc::Abgr8888, (8, 8).into())?;
    {
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, (8, 8).into(), Transform::Normal)?;
        frame.clear([0.2, 0.4, 0.6, 1.].into(), &[Rectangle::from_size((8, 8).into())])?;
        frame.finish()?.wait()?;
    }
    for copy_texture in [false, true] {
        // This format is intentionally unsupported by the pinned format table.
        // It must reject before creating any PBO.
        let (result, trace) = invoke(&mut renderer, &mut texture, copy_texture, Mode::Ok, Fourcc::Rgb565)?;
        assert!(matches!(result, Err(GlesError::UnknownPixelFormat)));
        assert_eq!(trace.generated, 0);
        assert_eq!(trace.reads, 0);
        eprintln!("PBO_PREALLOCATION_REJECTED copy_texture={copy_texture}");
        // Inject both error classes after real successful BufferData. Check the
        // actual known name, not a heuristic based on GPU usage or ID sequences.
        for mode in [Mode::InvalidValue, Mode::InvalidEnum] {
            for _ in 0..8 {
                let (result, trace) = invoke(&mut renderer, &mut texture, copy_texture, mode, Fourcc::Abgr8888)?;
                match mode {
                    Mode::InvalidValue => assert!(matches!(result, Err(GlesError::UnknownPixelFormat))),
                    Mode::InvalidEnum => assert!(matches!(result, Err(GlesError::UnsupportedPixelFormat(Fourcc::Abgr8888)))),
                    _ => unreachable!(),
                }
                assert_eq!(trace.generated, 1);
                assert_ne!(trace.name, 0);
                assert_eq!(trace.bound, trace.name);
                assert_eq!(trace.bytes, 256);
                assert_eq!(trace.reads, 1);
                // No mapping owner exists in this branch. The backport must delete
                // the known buffer itself, even before ordinary cache cleanup.
                assert_eq!(renderer.with_context(|gl| unsafe { gl.IsBuffer(trace.name) })?, ffi::FALSE);
            }
        }
        eprintln!("PBO_ACTUAL_GL_FAILURES_RETIRED copy_texture={copy_texture} count=16");
        let (result, trace) = invoke(&mut renderer, &mut texture, copy_texture, Mode::Ok, Fourcc::Abgr8888)?;
        let mapping = result?;
        assert_eq!(trace.generated, 1);
        assert_eq!(trace.bound, trace.name);
        assert_eq!(trace.bytes, 256);
        assert_eq!(trace.reads, 1);
        assert_eq!(renderer.with_context(|gl| unsafe { gl.IsBuffer(trace.name) })?, ffi::TRUE);
        let data = renderer.map_texture(&mapping)?;
        assert_eq!(data.len(), 256);
        assert!(data.chunks_exact(4).all(|p| p == [51, 102, 153, 255]));
        drop(mapping);
        renderer.cleanup_texture_cache()?;
        assert_eq!(renderer.with_context(|gl| unsafe { gl.IsBuffer(trace.name) })?, ffi::FALSE);
        eprintln!("PBO_SUCCESS_RAII_RETIRED copy_texture={copy_texture}");
    }
    Ok(())
}
