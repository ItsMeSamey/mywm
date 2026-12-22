use super::*;
use smithay::backend::renderer::{ImportMem, Offscreen};
use smithay::utils::Rectangle;

const BASELINE: &str = r#"#version 100
//_DEFINES_
#ifdef EXTERNAL
#extension GL_OES_EGL_image_external : require
#endif
precision highp float;
#ifdef EXTERNAL
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform vec2 step_uv;
uniform float alpha;

varying vec2 v_coords;
#ifdef DEBUG_FLAGS
uniform float tint;
#endif

void main() {
    // Each bilinear tap spans a pair of source texels. Mirror the offsets
    // around the output center and clamp inside the outermost texel centers.
    vec2 edge = step_uv * 0.5;
    vec3 sum = vec3(0.0);
    float total = 0.0;
    for (int y = -9; y <= 9; y += 2) {
        for (int x = -9; x <= 9; x += 2) {
            vec2 offset = vec2(float(x),float(y));
            float weight = exp(-dot(offset,offset) / 32.0);
            vec2 uv = clamp(v_coords + offset * step_uv, edge, 1.0 - edge);
            sum += texture2D(tex,uv).rgb * weight;
            total += weight;
        }
    }
    vec3 color = sum / total;
#ifdef DEBUG_FLAGS
    color = mix(color, vec3(0.0,0.2,0.0), tint * 0.2);
#endif
    gl_FragColor = vec4(color,1.0) * alpha;
}
"#;

fn bytes(renderer: &mut GlesRenderer, texture: &mut GlesTexture) -> Vec<u8> {
    let size = texture.size();
    let target = renderer.bind(texture).unwrap();
    crate::render::read_pixels(
        renderer,
        &target,
        Rectangle::from_size((size.w, size.h).into()),
        true,
    )
    .unwrap()
    .0
}
#[test]
#[ignore = "requires MYWM_TEST_RENDER_NODE"]
fn blur_gpu_matches_baseline() -> Result<(), Box<dyn std::error::Error>> {
    let fd: std::os::fd::OwnedFd = std::fs::File::options()
        .read(true)
        .write(true)
        .open(std::env::var("MYWM_TEST_RENDER_NODE")?)?
        .into();
    let device = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(fd)))?;
    let display = unsafe { EGLDisplay::new(device.clone())? };
    let mut renderer = unsafe { GlesRenderer::new(EGLContext::new(&display)?)? };
    let baseline = renderer.compile_custom_texture_shader(
        BASELINE,
        &[UniformName::new("step_uv", UniformType::_2f)],
    )?;
    let mut blur = Blur::new(&mut renderer)?;
    let horizontal = renderer.compile_custom_texture_shader(
        include_str!("../backdrop_horizontal.frag"),
        &[UniformName::new("step_uv", UniformType::_2f)],
    )?;
    let vertical = renderer.compile_custom_texture_shader(
        include_str!("../backdrop_vertical.frag"),
        &[UniformName::new("step_uv", UniformType::_2f)],
    )?;

    for (w, h) in [(3, 3), (40, 23), (80, 45), (120, 68)] {
        let mut data = Vec::new();
        let mut random = 12u32;
        for y in 0..2 * h {
            for x in 0..2 * w {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                data.extend_from_slice(&[
                    (if x < w { 35 } else { 220 }) + (random % 30) as u8,
                    (if y < h { 25 } else { 200 }) + (random % 50) as u8,
                    if (x / 13 + y / 11) % 2 == 0 { 15 } else { 240 },
                    255,
                ]);
            }
        }
        let source =
            renderer.import_memory(&data, Fourcc::Abgr8888, (w * 2, h * 2).into(), false)?;
        let mut reference: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, (w, h).into())?;
        let mut result: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, (w, h).into())?;
        let mut intermediate: GlesTexture =
            renderer.create_buffer(Fourcc::Abgr8888, (w, h + 1).into())?;
        Blur::pass(&mut renderer, &source, &mut reference, &baseline)?;
        let expected = bytes(&mut renderer, &mut reference);
        Blur::pass(&mut renderer, &source, &mut result, &blur.direct)?;
        let check = |name: &str, actual: Vec<u8>, limit| {
            let max = actual
                .iter()
                .zip(&expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            let rms = (actual
                .iter()
                .zip(&expected)
                .map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2))
                .sum::<f64>()
                / actual.len() as f64)
                .sqrt();
            eprintln!("{w}x{h} {name} max {max} rms {rms:.3}");
            assert!(max <= limit, "{name}: max error {max}");
        };
        check("direct88", bytes(&mut renderer, &mut result), 2);

        Blur::pass(&mut renderer, &source, &mut intermediate, &horizontal)?;
        Blur::pass(&mut renderer, &intermediate, &mut result, &vertical)?;
        check("paired", bytes(&mut renderer, &mut result), 2);
        let using_compute = blur.compute.is_some();
        let mut selected = blur.filter(&mut renderer, &source)?;
        check("selected", bytes(&mut renderer, &mut selected), 2);
        assert_eq!(
            using_compute,
            blur.compute.is_some(),
            "compute fallback during test"
        );
        let old_id = selected.tex_id();
        let another = blur.filter(&mut renderer, &source)?;
        assert_ne!(old_id, another.tex_id(), "still displayed");
        let id = another.tex_id();
        drop(another);
        let reused = blur.filter(&mut renderer, &source)?;
        assert_eq!(id, reused.tex_id(), "recycled output");
        drop(reused);
        drop(selected);
        // Recycle only storage that no longer belongs to a displayed backdrop.
        let old = blur_texture(&mut renderer, &mut blur.scratch.result, w, h)?;
        let another = blur_texture(&mut renderer, &mut blur.scratch.result, w, h)?;
        assert_ne!(old.tex_id(), another.tex_id());
        let id = another.tex_id();
        drop(another);
        let reused = blur_texture(&mut renderer, &mut blur.scratch.result, w, h)?;
        assert_eq!(id, reused.tex_id());
        drop(reused);
        if w == 3 {
            continue;
        }
        let mut times: [Vec<f64>; 5] = Default::default();
        for round in 0..5 {
            for offset in 0..5 {
                let variant = (round + offset) % 5;
                if variant == 3 && !using_compute {
                    continue;
                }
                renderer.with_context(|g| unsafe { g.Finish() })?;
                let start = std::time::Instant::now();
                for _ in 0..300 {
                    match variant {
                        0 => {
                            let mut target: GlesTexture =
                                renderer.create_buffer(Fourcc::Abgr8888, (w, h).into())?;
                            Blur::pass(&mut renderer, &source, &mut target, &baseline)?;
                        }
                        1 => Blur::pass(&mut renderer, &source, &mut result, &blur.direct)?,
                        2 => {
                            Blur::pass(&mut renderer, &source, &mut intermediate, &horizontal)?;
                            Blur::pass(&mut renderer, &intermediate, &mut result, &vertical)?;
                        }
                        3 => {
                            blur.filter(&mut renderer, &source)?;
                        }
                        _ => Blur::pass(&mut renderer, &source, &mut reference, &baseline)?,
                    }
                }
                renderer.with_context(|g| unsafe { g.Finish() })?;
                times[variant].push(start.elapsed().as_secs_f64() * 1e6 / 300.);
            }
        }
        for (name, values) in [
            "baseline_alloc",
            "direct88_reused",
            "paired_reused",
            "compute_reused",
            "baseline_reused",
        ]
        .iter()
        .zip(times.iter_mut())
        {
            values.sort_by(f64::total_cmp);
            if !values.is_empty() {
                eprintln!("SMITHAY {w}x{h} {name}: {:.3} us", values[values.len() / 2]);
            }
        }
    }
    Ok(())
}
