// Shared-memory separable Gaussian for all GLES 3.1 targets.
use smithay::backend::renderer::{
    gles::{ffi as gl, GlesRenderer, GlesTexture},
    Texture,
};

pub struct ComputeBlur(u32);

impl ComputeBlur {
    pub fn new(renderer: &mut GlesRenderer) -> Option<Self> {
        renderer
            .with_context(|g| unsafe {
                let version = g.GetString(gl::VERSION);
                if version.is_null() {
                    return None;
                }
                let version = std::ffi::CStr::from_ptr(version.cast()).to_string_lossy();
                let version = version
                    .strip_prefix("OpenGL ES ")?
                    .split_whitespace()
                    .next()?;
                let (major, minor) = version.split_once('.')?;
                if (major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?) < (3, 1) {
                    return None;
                }
                let shader = g.CreateShader(gl::COMPUTE_SHADER);
                let source = include_str!("backdrop.comp");
                g.ShaderSource(shader, 1, &source.as_ptr().cast(), &(source.len() as i32));
                g.CompileShader(shader);
                let mut ok = 0;
                g.GetShaderiv(shader, gl::COMPILE_STATUS, &mut ok);
                if ok == 0 {
                    g.DeleteShader(shader);
                    return None;
                }
                let program = g.CreateProgram();
                g.AttachShader(program, shader);
                g.LinkProgram(program);
                g.DeleteShader(shader);
                g.GetProgramiv(program, gl::LINK_STATUS, &mut ok);
                if ok == 0 {
                    g.DeleteProgram(program);
                    return None;
                }
                Some(Self(program))
            })
            .ok()
            .flatten()
    }

    pub fn filter(
        &self,
        renderer: &mut GlesRenderer,
        source: &GlesTexture,
        slot: &mut Option<GlesTexture>,
    ) -> Option<GlesTexture> {
        let size = source.size();
        let (w, h) = (size.w / 2, size.h / 2);
        let reused = match slot.as_mut() {
            Some(t) if t.size() == (w, h).into() => t.is_unique_reference().then(|| t.clone()),
            _ => None,
        };
        // Both textures belong solely to this renderer. Restore the GL bindings
        // before handing control back to Smithay.
        let id = renderer
            .with_context(|g| unsafe {
                let (mut active, mut previous, mut texture, mut sampler) = (0, 0, 0, 0);
                g.GetIntegerv(gl::ACTIVE_TEXTURE, &mut active);
                g.ActiveTexture(gl::TEXTURE0);
                g.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut texture);
                g.GetIntegerv(gl::SAMPLER_BINDING, &mut sampler);
                g.GetIntegerv(gl::CURRENT_PROGRAM, &mut previous);
                g.BindSampler(0, 0);
                let id = if let Some(t) = &reused {
                    t.tex_id()
                } else {
                    let mut id = 0;
                    g.GenTextures(1, &mut id);
                    g.BindTexture(gl::TEXTURE_2D, id);
                    g.TexStorage2D(gl::TEXTURE_2D, 1, gl::RGBA8, w, h);
                    id
                };
                g.BindTexture(gl::TEXTURE_2D, source.tex_id());
                g.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as i32);
                g.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR as i32);
                g.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as i32);
                g.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as i32);
                g.UseProgram(self.0);
                g.BindImageTexture(0, id, 0, gl::FALSE, 0, gl::WRITE_ONLY, gl::RGBA8);
                g.DispatchCompute((w as u32).div_ceil(16), (h as u32).div_ceil(16), 1);
                g.MemoryBarrier(
                    gl::TEXTURE_FETCH_BARRIER_BIT
                        | gl::FRAMEBUFFER_BARRIER_BIT
                        | gl::SHADER_IMAGE_ACCESS_BARRIER_BIT,
                );
                g.BindImageTexture(0, 0, 0, gl::FALSE, 0, gl::WRITE_ONLY, gl::RGBA8);
                g.UseProgram(previous as u32);
                g.BindTexture(gl::TEXTURE_2D, texture as u32);
                g.BindSampler(0, sampler as u32);
                g.ActiveTexture(active as u32);
                if g.GetError() != gl::NO_ERROR {
                    if reused.is_none() {
                        g.DeleteTextures(1, &id);
                    }
                    None
                } else {
                    Some(id)
                }
            })
            .ok()
            .flatten()?;
        let texture = reused.unwrap_or_else(|| unsafe {
            GlesTexture::from_raw(renderer, Some(gl::RGBA8), false, id, (w, h).into())
        });
        *slot = Some(texture.clone());
        Some(texture)
    }
}
