//! Isolated software-EGL regression for the actual pinned Smithay ExportMem methods.
use smithay::{
    backend::{
        allocator::Fourcc,
        egl::{ffi::egl, native::EGLSurfacelessDisplay, EGLContext, EGLDisplay},
        renderer::{
            gles::{ffi, GlesError, GlesMapping, GlesRenderer, GlesTexture, Capability, UniformName, UniformType},
            Bind, DebugFlags, ExportMem, Frame, Offscreen, Renderer,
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
            b"glCreateProgram" => return create_program as *const c_void as EglProcReturn,
            b"glEnable" => return enable as *const c_void as EglProcReturn,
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
#[derive(Clone, Copy, Debug, Default)]
struct ProfileCalls { programs: u32, debug_output: u32, synchronous_debug: u32 }
thread_local! {
    static TRACE: Cell<Trace> = const { Cell::new(Trace::empty(Mode::Ok, false)) };
    static PROFILE_CALLS: Cell<ProfileCalls> = const { Cell::new(ProfileCalls { programs: 0, debug_output: 0, synchronous_debug: 0 }) };
}
fn take_profile_calls() -> ProfileCalls {
    PROFILE_CALLS.with(|state| state.replace(ProfileCalls::default()))
}
unsafe extern "system" fn create_program() -> GLuint {
    let real: unsafe extern "system" fn() -> GLuint = unsafe { transmute(real_address(c"glCreateProgram")) };
    let program = unsafe { real() };
    if program != 0 {
        PROFILE_CALLS.with(|state| { let mut calls=state.get(); calls.programs+=1; state.set(calls); });
    }
    program
}
unsafe extern "system" fn enable(cap: GLenum) {
    let real: unsafe extern "system" fn(GLenum) = unsafe { transmute(real_address(c"glEnable")) };
    unsafe { real(cap); }
    PROFILE_CALLS.with(|state| {
        let mut calls=state.get();
        if cap==ffi::DEBUG_OUTPUT { calls.debug_output+=1; }
        if cap==ffi::DEBUG_OUTPUT_SYNCHRONOUS { calls.synchronous_debug+=1; }
        state.set(calls);
    });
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
    for name in [c"glGenBuffers", c"glReadPixels", c"glGetIntegerv", c"glGetBufferParameteriv", c"glGetString", c"glCreateProgram", c"glEnable"] {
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
    let calls = take_profile_calls();
    assert_eq!(calls.programs, if cfg!(debug_assertions) { 7 } else { 4 }, "built-in program count {calls:?}");
    // Mesa llvmpipe supports KHR_debug: prove actual driver enable paths and
    // state, not merely the absence of a log message.
    renderer.with_context(|gl| {
        let extensions = unsafe { gl.GetString(ffi::EXTENSIONS) };
        assert!(!extensions.is_null());
        let extensions = unsafe { CStr::from_ptr(extensions.cast()) }.to_string_lossy();
        assert!(extensions.split_whitespace().any(|ext| ext=="GL_KHR_debug"), "test requires real KHR_debug dispatch");
        let expected = if cfg!(debug_assertions) { ffi::TRUE } else { ffi::FALSE };
        assert_eq!(unsafe { gl.IsEnabled(ffi::DEBUG_OUTPUT) }, expected);
        assert_eq!(unsafe { gl.IsEnabled(ffi::DEBUG_OUTPUT_SYNCHRONOUS) }, expected);
    })?;
    assert_eq!(calls.debug_output, u32::from(cfg!(debug_assertions)));
    assert_eq!(calls.synchronous_debug, u32::from(cfg!(debug_assertions)));
    assert_eq!(unsafe { GlesRenderer::supported_capabilities(renderer.egl_context()) }?.contains(&Capability::Debug), cfg!(debug_assertions));
    // EGL debug registration precedes the GLES hook. Ask the real EGL client
    // extension for its callback pointer rather than inferring from logs.
    let egl_extensions = unsafe { egl::QueryString(egl::NO_DISPLAY, egl::EXTENSIONS as i32) };
    assert!(!egl_extensions.is_null());
    let egl_extensions = unsafe { CStr::from_ptr(egl_extensions.cast()) }.to_string_lossy();
    assert!(egl_extensions.split_whitespace().any(|ext| ext=="EGL_KHR_debug"), "test requires real EGL_KHR_debug");
    let query = real_address(c"eglQueryDebugKHR");
    assert!(!query.is_null());
    let query_debug: unsafe extern "system" fn(i32, *mut isize) -> u32 = unsafe { transmute(query) };
    let mut callback = 0isize;
    assert_eq!(unsafe { query_debug(0x33b8, &mut callback) }, egl::TRUE);
    assert_eq!(callback != 0, cfg!(debug_assertions), "EGL debug callback admission");
    eprintln!("RENDER_PROFILE_CONTEXT_PASS debug={} programs={} debug_output={} synchronous={} egl_callback={}", cfg!(debug_assertions),calls.programs,calls.debug_output,calls.synchronous_debug,callback!=0);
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
    // Real production texture shader construction: exactly three formats,
    // with a second tint variant only in the debug build.
    let custom_texture=renderer.compile_custom_texture_shader(include_str!("../backdrop_horizontal.frag"),
        &[UniformName::new("step_uv",UniformType::_2f)])?;
    let texture_calls=take_profile_calls();
    assert_eq!(texture_calls.programs,if cfg!(debug_assertions){6}else{3},"custom texture program count {texture_calls:?}");
    let pixel=renderer.compile_custom_pixel_shader(r#"
precision mediump float;
uniform float alpha;
#ifdef DEBUG_FLAGS
uniform float tint;
#endif
void main() {
    vec4 color=vec4(0.2,0.4,0.6,1.0);
#ifdef DEBUG_FLAGS
    if (tint>0.5) color=vec4(1.0,0.0,0.0,1.0);
#endif
    gl_FragColor=color*alpha;
}
"#, &[])?;
    let pixel_calls=take_profile_calls();
    assert_eq!(pixel_calls.programs,if cfg!(debug_assertions){2}else{1},"custom pixel program count {pixel_calls:?}");
    let mut texture = renderer.create_buffer(Fourcc::Abgr8888, (8, 8).into())?;
    for request in [DebugFlags::empty(),DebugFlags::TINT] {
        renderer.set_debug_flags(request);
        let active=if cfg!(debug_assertions){request}else{DebugFlags::empty()};
        assert_eq!(renderer.debug_flags(),active);
        {
            let mut target=renderer.bind(&mut texture)?;
            let mut frame=renderer.render(&mut target,(8,8).into(),Transform::Normal)?;
            frame.clear([0.,0.,0.,1.].into(),&[Rectangle::from_size((8,8).into())])?;
            frame.render_pixel_shader_to(&pixel,Rectangle::from_size((8.,8.).into()),
                Rectangle::from_size((8,8).into()),(8,8).into(),None,1.,&[])?;
            frame.finish()?.wait()?;
        }
        let mapping=renderer.copy_texture(&texture,Rectangle::from_size((8,8).into()),Fourcc::Abgr8888)?;
        let data=renderer.map_texture(&mapping)?;
        let expected=if active.contains(DebugFlags::TINT){[255,0,0,255]}else{[51,102,153,255]};
        assert_eq!(data.len(),256);
        assert!(data.chunks_exact(4).all(|p|p==expected),"pixel shader profile/tint mismatch {active:?}");
        drop(mapping);
    }
    renderer.set_debug_flags(DebugFlags::empty());
    drop(pixel);drop(custom_texture);renderer.cleanup_texture_cache()?;
    eprintln!("RENDER_PROFILE_SHADER_PASS debug={} custom_texture={} custom_pixel={}",cfg!(debug_assertions),texture_calls.programs,pixel_calls.programs);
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
