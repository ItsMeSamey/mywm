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

// Pure source footprint model: use exactly the shader's R2 sample constants
// and the current compute filter's two-texel phase and Gaussian weights.
const SOURCE_STEP:usize=24;
const CW:usize=24;
const CH:usize=20;
const GAUSS:[f64;10]=[.0160549133,.0436417791,.0923896470,.1523247763,.1955888843,.1955888843,.1523247763,.0923896470,.0436417791,.0160549133];
fn shader_points()->Vec<(f64,f64)>{
    let points:Vec<_>=include_str!("../backdrop_downsample.frag").lines().filter_map(|line|{
        let tup=line.trim().strip_prefix("sum += sample_texel(vec2(")?.split_once("),phase)")?.0;
        let (a,b)=tup.split_once(',')?;Some((a.parse().ok()?,b.parse().ok()?))
    }).collect();
    assert_eq!(points.len(),16);
    points
}
// Combinations of sharp text-like glyphs, neutral and chromatic screens.
fn pattern(kind:usize,x:i32,y:i32)->[f64;3]{
    let x=x+12000;let y=y+12000;
    let line_x=(x%6==0)as u8 as f64;
    let line_y=(y%8==0)as u8 as f64;
    let checker=(((x/3+y/3)%2)==0)as u8 as f64;
    let diag=(((x-y+60000)%6)==0)as u8 as f64;
    let (xx,yy)=(x%9,y%18);
    let c=(x/9*7+y/18*3)%5;
    let glyph=(yy>=2&&yy<14&&((xx==1||xx==6&&c!=2)
        ||(yy==3||yy==8&&c!=1||yy==13&&c!=3)&&xx>=1&&xx<7
        ||c==4&&xx==3&&yy>8))as u8 as f64;
    match kind {
        0=>[glyph;3],
        1=>[line_x.max(line_y);3],
        2=>[checker;3],
        3=>[diag;3],
        4=>[line_x,checker,glyph],
        _=>unreachable!(),
    }
}
fn shifted_pattern(kind:usize,x:f64,y:f64,shift:(f64,f64))->[f64;3]{
    let x=x-shift.0;let y=y-shift.1;
    let i=x.floor()as i32;let j=y.floor()as i32;
    let u=x-x.floor();let v=y-y.floor();
    let a=pattern(kind,i,j);let b=pattern(kind,i+1,j);let c=pattern(kind,i,j+1);let d=pattern(kind,i+1,j+1);
    std::array::from_fn(|n|(a[n]*(1.-u)+b[n]*u)*(1.-v)+(c[n]*(1.-u)+d[n]*u)*v)
}
fn gauss_coarse(scene:&[[f64;3]])->Vec<[f64;3]>{
    let (w,h)=(CW/2,CH/2);
    let mut horizontal=vec![[0.;3];w*CH];let mut result=vec![[0.;3];w*h];
    let clamp=|n:i32,max:usize|n.clamp(0,max as i32-1)as usize;
    for y in 0..CH{for x in 0..w{for (k,weight) in GAUSS.iter().enumerate(){
        let p=2*(x as i32+k as i32-4);
        let a=scene[y*CW+clamp(p-1,CW)];let b=scene[y*CW+clamp(p,CW)];
        for n in 0..3{horizontal[y*w+x][n]+=(a[n]+b[n])*0.5*weight;}
    }}}
    for y in 0..h{for x in 0..w{for (k,weight) in GAUSS.iter().enumerate(){
        let p=2*(y as i32+k as i32-4);
        let a=horizontal[clamp(p-1,CH)*w+x];let b=horizontal[clamp(p,CH)*w+x];
        for n in 0..3{result[y*w+x][n]+=(a[n]+b[n])*0.5*weight;}
    }}}
    result
}
#[test]
fn spatial_r2_reduces_scrolling_text_grid_and_chroma_alias(){
    let points=shader_points();
    let frac=|x:f64|x-x.floor();
    let (rw,rh)=(CW*SOURCE_STEP+2,CH*SOURCE_STEP+2);
    for kind in 0..5{
        let mut baseline_error=0.;let mut aa_error=0.;let mut max_aa=0f64;let mut samples=0;
        for frame in 0..9{
            let shift=(frame as f64*.5,frame as f64*.75);
            // Rasterize the source first, so both shader models receive the
            // same actual pixels, including subpixel-translated glyph edges.
            let raster:Vec<_>=(0..rh).flat_map(|y|(0..rw).map(move|x|
                shifted_pattern(kind,x as f64-1.,y as f64-1.,shift))).collect();
            let sample=|x:f64,y:f64|{
                let x=x+1.;let y=y+1.;let i=x.floor()as usize;let j=y.floor()as usize;
                let u=x-x.floor();let v=y-y.floor();
                let (a,b,c,d)=(raster[j*rw+i],raster[j*rw+i+1],raster[(j+1)*rw+i],raster[(j+1)*rw+i+1]);
                std::array::from_fn::<f64,3,_>(|n|(a[n]*(1.-u)+b[n]*u)*(1.-v)+(c[n]*(1.-u)+d[n]*u)*v)
            };
            let mut exact=vec![[0.;3];CW*CH];let mut baseline=exact.clone();let mut aa=exact.clone();
            for y in 0..CH{for x in 0..CW{
                let (sx,sy)=(x*SOURCE_STEP,y*SOURCE_STEP);let i=y*CW+x;
                let denom=(SOURCE_STEP*SOURCE_STEP)as f64;
                for py in 0..SOURCE_STEP{for px in 0..SOURCE_STEP{
                    let v=raster[(sy+py+1)*rw+sx+px+1];for n in 0..3{exact[i][n]+=v[n]/denom;}
                }}
                baseline[i]=sample(sx as f64+SOURCE_STEP as f64*.5-.5,sy as f64+SOURCE_STEP as f64*.5-.5);
                let (px,py)=(x as f64,y as f64);
                let phase=(frac(px*.754877666+py*.569840296),frac(px*.438579+py*.321979));
                for &(u,v) in &points{
                    let sx=sx as f64+SOURCE_STEP as f64*frac(u+phase.0)-.5;
                    let sy=sy as f64+SOURCE_STEP as f64*frac(v+phase.1)-.5;
                    let value=sample(sx.clamp(0.,(CW*SOURCE_STEP-1)as f64),sy.clamp(0.,(CH*SOURCE_STEP-1)as f64));
                    for n in 0..3{aa[i][n]+=value[n]/16.;}
                }
            }}
            let (exact,baseline,aa)=(gauss_coarse(&exact),gauss_coarse(&baseline),gauss_coarse(&aa));
            // Interior includes a complete set of moving glyph/grid phases;
            // edges are covered separately by the per-crop shader test.
            for y in 2..CH/2-2{for x in 2..CW/2-2{
                let i=y*(CW/2)+x;
                for n in 0..3{
                    let old=(exact[i][n]-baseline[i][n])*255.;
                    let new=(exact[i][n]-aa[i][n])*255.;
                    baseline_error+=old*old;aa_error+=new*new;max_aa=max_aa.max(new.abs());samples+=1;
                }
            }}
        }
        let old=(baseline_error/samples as f64).sqrt();let new=(aa_error/samples as f64).sqrt();
        eprintln!("SPATIAL_BLUR_MODEL pattern={kind} rms {old:.3}->{new:.3}, max {max_aa:.3}");
        assert!(new < old*0.2 && new<4.0 && max_aa<12.0,"kind {kind}: {old}->{new}, max {max_aa}");
    }
}
