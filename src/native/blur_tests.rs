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
const GAUSS:[f64;10]=[0.0160549133,0.0436417791,0.0923896470,0.1523247763,0.1955888843,0.1955888843,0.1523247763,0.0923896470,0.0436417791,0.0160549133];
fn shader_points()->Vec<(f64,f64)>{
    let points:Vec<_>=include_str!("../backdrop_downsample.frag").lines().filter_map(|line|{
        let tup=line.trim().strip_prefix("sum += sample_texel(vec2(")?.split_once("),phase)")?.0;
        let (a,b)=tup.split_once(',')?;Some((a.parse().ok()?,b.parse().ok()?))
    }).collect();
    assert_eq!(points.len(),9);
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
            let shift=(frame as f64*0.5,frame as f64*0.75);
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
                baseline[i]=sample(sx as f64+SOURCE_STEP as f64*0.5-0.5,sy as f64+SOURCE_STEP as f64*0.5-0.5);
                let (px,py)=(x as f64,y as f64);
                let phase=(frac(px*0.754877666+py*0.569840296),frac(px*0.438579+py*0.321979));
                for &(u,v) in &points{
                    let sx=sx as f64+SOURCE_STEP as f64*frac(u+phase.0)-0.5;
                    let sy=sy as f64+SOURCE_STEP as f64*frac(v+phase.1)-0.5;
                    let value=sample(sx.clamp(0.,(CW*SOURCE_STEP-1)as f64),sy.clamp(0.,(CH*SOURCE_STEP-1)as f64));
                    for n in 0..3{aa[i][n]+=value[n]/points.len()as f64;}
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
        eprintln!("SPATIAL_BLUR_MODEL pattern={kind} rms {old:0.3}->{new:0.3}, max {max_aa:0.3}");
        assert!(new < old*0.2 && new<4.0 && max_aa<12.0,"kind {kind}: {old}->{new}, max {max_aa}");
    }
}

fn draw_spatial_scene(
    renderer:&mut GlesRenderer, source:&GlesTexture,target:&mut GlesTexture,
    crop:Rectangle<f64,smithay::utils::Buffer>,transform:Transform,
    sampling:Option<&GlesTexProgram>,
)->Result<(),smithay::backend::renderer::gles::GlesError>{
    use smithay::backend::renderer::{Frame,Renderer};
    let size=target.size();
    let dst=Rectangle::from_size((size.w,size.h).into());
    let mut target=renderer.bind(target)?;
    let mut frame=renderer.render(&mut target,(size.w,size.h).into(),Transform::Normal)?;
    frame.clear([0.045,0.055,0.08,1.].into(),&[dst])?;
    if let Some(program)=sampling{
        frame.override_default_region_sampling_program(program.clone());
    }
    frame.render_texture_from_to(source,crop,dst,&[dst],&[],transform,1.,None,&[])?;
    let _=frame.finish()?;
    Ok(())
}
fn finish_spatial(
    renderer:&mut GlesRenderer,source:&GlesTexture,target:&mut GlesTexture,
    finish:&GlesTexProgram,lock_mode:f32,
)->Result<(),smithay::backend::renderer::gles::GlesError>{
    use smithay::backend::renderer::{Frame,Renderer};
    let size=target.size();let src=source.size();
    let dst=Rectangle::from_size((size.w,size.h).into());
    let crop=Rectangle::new((0.5,0.5).into(),((src.w-1)as f64,(src.h-1)as f64).into());
    let mut target=renderer.bind(target)?;
    let mut frame=renderer.render(&mut target,(size.w,size.h).into(),Transform::Normal)?;
    frame.render_texture_from_to(source,crop,dst,&[dst],&[dst],Transform::Normal,1.,
        Some(finish),&[Uniform::new("lock_mode",lock_mode),
            Uniform::new("theme_surface",[32./255.,35./255.,38./255.])])?;
    let _=frame.finish()?;
    Ok(())
}
fn rgba_error(expected:&[u8],actual:&[u8])->(f64,u8){
    assert_eq!(expected.len(),actual.len());
    let mut sum=0.;let mut max=0;let mut n=0;
    for (a,b) in expected.chunks_exact(4).zip(actual.chunks_exact(4)){
        assert_eq!(a[3],b[3]);
        for c in 0..3{let e=a[c].abs_diff(b[c]);sum+=f64::from(e).powi(2);max=max.max(e);n+=1;}
    }
    ((sum/n as f64).sqrt(),max)
}

#[test]
#[ignore = "requires private idle-safe MYWM_TEST_RENDER_NODE; no live KMS or desktop"]
#[cfg(debug_assertions)]
fn spatial_blur_gpu_roi_and_cost()->Result<(),Box<dyn std::error::Error>>{
    // This costly fixture must use only an explicitly supplied Intel render
    // node. Never open a modesetting card or the user's NVIDIA decode GPU.
    let node=std::fs::canonicalize(std::env::var("MYWM_TEST_RENDER_NODE")?)?;
    let name=node.file_name().and_then(|n|n.to_str()).ok_or("invalid render node")?;
    if node.parent()!=Some(std::path::Path::new("/dev/dri"))
        || !name.strip_prefix("renderD").is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()))
        || std::fs::read_to_string(format!("/sys/class/drm/{name}/device/vendor"))?.trim()!="0x8086"{
        return Err("spatial fixture requires private Intel render node, not a KMS card or NVIDIA GPU".into());
    }
    let fd:std::os::fd::OwnedFd=std::fs::File::options().read(true).write(true)
        .open(node)?.into();
    let device=GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(fd)))?;
    let display=unsafe{EGLDisplay::new(device.clone())?};
    let mut renderer=unsafe{GlesRenderer::new(EGLContext::new(&display)?)?};
    let sampling=Blur::compile_scene_antialias(&mut renderer).ok_or("spatial shader unsupported")?;
    let mut blur=Blur::new(&mut renderer)?;
    let finish=renderer.compile_custom_texture_shader(include_str!("../lock_finish.frag"),
        &[UniformName::new("lock_mode",UniformType::_1f),UniformName::new("theme_surface",UniformType::_3f)])?;

    // Poison crop exterior. A valid filter must never expose neighboring
    // atlas texels, nor change the existing premultiplied compositing rules.
    let (sw,sh)=(96,120);let (cx,cy,cw,ch)=(24,24,48,72);
    let mut data=vec![0u8;sw*sh*4];
    for y in 0..sh{for x in 0..sw{
        let px=if (cx..cx+cw).contains(&x)&&(cy..cy+ch).contains(&y){[40,60,80,128]}else{[255,0,255,255]};
        data[(y*sw+x)*4..(y*sw+x+1)*4].copy_from_slice(&px);
    }}
    let source=renderer.import_memory(&data,Fourcc::Abgr8888,(sw as i32,sh as i32).into(),false)?;
    let crop=Rectangle::new((cx as f64,cy as f64).into(),(cw as f64,ch as f64).into());
    for ratio in [1,4,24]{for transform in [Transform::Normal,Transform::_90,Transform::Flipped]{
        let size=if transform==Transform::_90{(ch/ratio,cw/ratio)}else{(cw/ratio,ch/ratio)};
        let mut dest:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,(size.0 as i32,size.1 as i32).into())?;
        draw_spatial_scene(&mut renderer,&source,&mut dest,crop,transform,Some(&sampling))?;
        let actual=bytes(&mut renderer,&mut dest);
        // RGB premultiplied source + background*(1-alpha), alpha remains opaque.
        let expected=[46u8,67,90,255];
        for px in actual.chunks_exact(4){
            assert!(px.iter().zip(expected).all(|(a,b)|a.abs_diff(b)<=2),
                "crop/alpha/transform bleed {ratio} {transform:?}: {px:?}");
        }
    }}
    drop(source);
    eprintln!("SPATIAL_GPU_CROP_ALPHA_ROTATION_PASS");

    // Four distinguishable quadrants with an aligned crop: at exact 4:1
    // the old center fetch and true 2x2 bilinear box agree inside each
    // region. Rotated/mirrored culling must preserve those actual pixels.
    let mut oriented=vec![0u8;96*120*4];
    for y in 0..120{for x in 0..96{
        let color=if (24..72).contains(&x)&&(24..96).contains(&y){
            match (x<48,y<60){(true,true)=>[25,40,230,255],(false,true)=>[220,40,25,255],
                (true,false)=>[25,220,40,255],_=>[220,200,25,255]}
        }else{[255,0,255,255]};
        oriented[(y*96+x)*4..(y*96+x+1)*4].copy_from_slice(&color);
    }}
    let source=renderer.import_memory(&oriented,Fourcc::Abgr8888,(96,120).into(),false)?;
    for transform in [Transform::Normal,Transform::_90,Transform::_180,Transform::Flipped270]{
        let size=if matches!(transform,Transform::_90|Transform::Flipped270){(18,12)}else{(12,18)};
        let mut target:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,size.into())?;
        draw_spatial_scene(&mut renderer,&source,&mut target,crop,transform,None)?;
        let expected=bytes(&mut renderer,&mut target);
        draw_spatial_scene(&mut renderer,&source,&mut target,crop,transform,Some(&sampling))?;
        let actual=bytes(&mut renderer,&mut target);
        let (rms,max)=rgba_error(&expected,&actual);
        assert!(max<=2,"oriented crop {transform:?}: RMS {rms}, max {max}");
        let unique:std::collections::HashSet<_>=actual.chunks_exact(4).collect();
        assert!(unique.len()>=4,"orientation fixture did not exercise four colors");
    }
    drop(source);
    eprintln!("SPATIAL_GPU_ORIENTED_CROP_PIXEL_PARITY_PASS");

    // Exact per-footprint box reduction, followed by the production Gaussian
    // and finish/dither shaders, is the reference for moving source content.
    let (w,h)=(CW,CH);
    let (sw,sh)=(w*SOURCE_STEP+48,h*SOURCE_STEP+48);
    let crop=Rectangle::new((24.,24.).into(),((w*SOURCE_STEP)as f64,(h*SOURCE_STEP)as f64).into());
    let mut scene:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,(w as i32,h as i32).into())?;
    let mut output:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,((w*4)as i32,(h*4)as i32).into())?;
    for kind in 0..5{
        let mut old_sum=0.;let mut new_sum=0.;let mut max_new=0u8;
        for phase in 0..5{
            let shift=(phase as f64*0.5,phase as f64*0.75);
            let mut rgba=vec![0u8;sw*sh*4];
            let mut area=vec![0u32;w*h*3];
            for y in 0..sh{for x in 0..sw{
                let inside=(24..sw-24).contains(&x)&&(24..sh-24).contains(&y);
                let pixel=if inside{
                    let color=shifted_pattern(kind,(x-24)as f64,(y-24)as f64,shift);
                    let color=color.map(|v|(v*255.).round()as u8);
                    let i=((y-24)/SOURCE_STEP*w+(x-24)/SOURCE_STEP)*3;
                    for n in 0..3{area[i+n]+=u32::from(color[n]);}
                    [color[0],color[1],color[2],255]
                }else{[255,0,255,255]};
                rgba[(y*sw+x)*4..(y*sw+x+1)*4].copy_from_slice(&pixel);
            }}
            let denom=(SOURCE_STEP*SOURCE_STEP)as u32;let mut exact=Vec::with_capacity(w*h*4);
            for c in area.chunks_exact(3){exact.extend(c.iter().map(|v|((v+denom/2)/denom)as u8));exact.push(255);}
            let source=renderer.import_memory(&rgba,Fourcc::Abgr8888,(sw as i32,sh as i32).into(),false)?;
            let reference=renderer.import_memory(&exact,Fourcc::Abgr8888,(w as i32,h as i32).into(),false)?;
            let filtered=blur.filter(&mut renderer,&reference)?;
            finish_spatial(&mut renderer,&filtered,&mut output,&finish,0.)?;
            let expected=bytes(&mut renderer,&mut output);drop(filtered);drop(reference);
            let mut results=[(0.,0);2];
            for (variant,shader) in [None,Some(&sampling)].into_iter().enumerate(){
                draw_spatial_scene(&mut renderer,&source,&mut scene,crop,Transform::Normal,shader)?;
                let filtered=blur.filter(&mut renderer,&scene)?;
                finish_spatial(&mut renderer,&filtered,&mut output,&finish,0.)?;
                results[variant]=rgba_error(&expected,&bytes(&mut renderer,&mut output));
            }
            old_sum+=results[0].0;new_sum+=results[1].0;max_new=max_new.max(results[1].1);
        }
        let old=old_sum/5.;let new=new_sum/5.;
        eprintln!("SPATIAL_GPU_MOVING pattern={kind} final rgba RMS {old:.3}->{new:.3}, max {max_new}");
        assert!(new<old*0.3+0.5&&new<3.0,"pattern {kind}: {old}->{new}");
    }
    drop(scene);drop(output);

    // Fully offscreen 4K frame composite, same buffers and finish pass on both
    // variants, alternating sample order; no KMS modeset or user session.
    let (ow,oh)=(3840,2160);let extra=24;
    let mut pixels=vec![0u8;(ow+extra)*oh*4];
    for y in 0..oh{for x in 0..ow+extra{
        let c=pattern(4,x as i32,y as i32);
        pixels[(y*(ow+extra)+x)*4..(y*(ow+extra)+x+1)*4]
            .copy_from_slice(&[(c[0]*255.)as u8,(c[1]*255.)as u8,(c[2]*255.)as u8,255]);
    }}
    let source=renderer.import_memory(&pixels,Fourcc::Abgr8888,((ow+extra)as i32,oh as i32).into(),false)?;
    drop(pixels);
    let (bw,bh)=backdrop_size(ow as i32,oh as i32);
    let mut small:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,(bw*2,bh*2).into())?;
    let mut target:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,(ow as i32,oh as i32).into())?;
    let mut times:[Vec<f64>;2]=Default::default();let mut coarse:[Vec<f64>;2]=Default::default();
    let mut filter_id=None;
    let memory=||{
        let classes=smithay::backend::resource_stats::snapshot();
        (classes.iter().map(|r|r.bytes).sum::<u64>(),classes.iter().map(|r|r.live).sum::<u64>(),
         classes.iter().map(|r|r.allocations).sum::<u64>())
    };
    let mut stable_memory=None;
    for full in [false,true]{
        let frames=if full{128}else{72};
        for frame in 0..frames{
            for variant in [frame%2,1-frame%2]{
                let crop=Rectangle::new(((frame%extra)as f64,0.).into(),(ow as f64,oh as f64).into());
                renderer.with_context(|g|unsafe{g.Finish()})?;
                let start=std::time::Instant::now();
                draw_spatial_scene(&mut renderer,&source,&mut small,crop,Transform::Normal,
                    (variant==1).then_some(&sampling))?;
                let filtered=blur.filter(&mut renderer,&small)?;
                if let Some(id)=filter_id{assert_eq!(filtered.tex_id(),id,"output texture failed reuse");}
                filter_id=Some(filtered.tex_id());
                if full{finish_spatial(&mut renderer,&filtered,&mut target,&finish,0.)?;}
                renderer.with_context(|g|unsafe{g.Finish()})?;
                let elapsed=start.elapsed().as_secs_f64()*1000.;
                drop(filtered);
                if frame>=8{
                    let value=memory();
                    if let Some(before)=stable_memory {
                        // No allocations or capacity growth in either path
                        // once the same production-sized targets are warm.
                        assert_eq!(value,before,"variant {variant} added texture storage/churn");
                    }else{stable_memory=Some(value);}
                    if full{times[variant].push(elapsed);}else{coarse[variant].push(elapsed);}
                }
            }
        }
    }
    let percentile=|v:&mut Vec<f64>,p:usize|{v.sort_by(f64::total_cmp);v[(v.len()-1)*p/100]};
    for variant in 0..2{
        eprintln!("SPATIAL_GPU_4K synchronized wall variant={variant} coarse p95/p99 {:.3}/{:.3}ms full composite p95/p99 {:.3}/{:.3}ms",
            percentile(&mut coarse[variant],95),percentile(&mut coarse[variant],99),
            percentile(&mut times[variant],95),percentile(&mut times[variant],99));
    }
    let (bytes,handles,allocations)=stable_memory.unwrap();
    eprintln!("SPATIAL_GPU_LOGICAL_STORAGE stable both variants bytes={bytes} handles={handles} allocations={allocations} coarse={}x{} result={}x{} (driver physical VRAM separate)",
        bw*2,bh*2,bw,bh);
    Ok(())
}
/// Real EGL imports of two client-owned private Intel GBM buffers. This
/// advances only the renderer's explicit deadline argument, not host time.
#[test]
#[ignore = "requires explicitly granted private Intel render node; no KMS"]
#[cfg(debug_assertions)]
fn claimed_idle_import_retirement_preserves_live_owner_and_pixels()->Result<(),Box<dyn std::error::Error>>{
    use smithay::backend::{allocator::{Allocator,dmabuf::AsDmabuf,Modifier,gbm::{GbmAllocator,GbmBufferFlags}},renderer::{Frame,ImportDma,Renderer}};
    let node=std::fs::canonicalize(std::env::var("MYWM_TEST_RENDER_NODE")?)?;
    let name=node.file_name().and_then(|n|n.to_str()).ok_or("invalid render node")?;
    if node.parent()!=Some(std::path::Path::new("/dev/dri"))
        || !name.strip_prefix("renderD").is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()))
        || std::fs::read_to_string(format!("/sys/class/drm/{name}/device/vendor"))?.trim()!="0x8086"{
        return Err("private Intel render node required, never a KMS card or NVIDIA GPU".into());
    }
    let fd:std::os::fd::OwnedFd=std::fs::File::options().read(true).write(true).open(node)?.into();
    let device=GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(fd)))?;
    let display=unsafe{EGLDisplay::new(device.clone())?};
    let mut renderer=unsafe{GlesRenderer::new(EGLContext::new(&display)?)?};
    let mut alloc=GbmAllocator::new(device,GbmBufferFlags::RENDERING|GbmBufferFlags::LINEAR);
    let a_bo=alloc.create_buffer(64,64,Fourcc::Xrgb8888,&[Modifier::Linear])?;
    let b_bo=alloc.create_buffer(64,64,Fourcc::Xrgb8888,&[Modifier::Linear])?;
    let mut a=a_bo.export()?;let b=b_bo.export()?;
    let dst=Rectangle::from_size((64,64).into());
    {
        let mut target=renderer.bind(&mut a)?;
        let mut frame=renderer.render(&mut target,(64,64).into(),Transform::Normal)?;
        frame.clear([0.2,0.4,0.6,1.].into(),&[dst])?;
        let _=frame.finish()?;
    }
    renderer.with_context(|gl|unsafe{gl.Finish()})?;
    let first=renderer.import_dmabuf(&a,None)?;
    let live=renderer.import_dmabuf(&b,None)?;
    let live_id=live.tex_id();
    let mut out:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,(64,64).into())?;
    let draw=|renderer:&mut GlesRenderer,texture:&GlesTexture,out:&mut GlesTexture| -> Result<(),smithay::backend::renderer::gles::GlesError> {
        let mut target=renderer.bind(out)?;
        let mut frame=renderer.render(&mut target,(64,64).into(),Transform::Normal)?;
        frame.render_texture_from_to(texture,Rectangle::from_size((64.,64.).into()),dst,&[dst],&[dst],Transform::Normal,1.,None,&[])?;
        let _=frame.finish()?;Ok(())
    };
    draw(&mut renderer,&first,&mut out)?;
    let expected=bytes(&mut renderer,&mut out);
    assert!(expected.chunks_exact(4).all(|p|p==[51,102,153,255]||p==[153,102,51,255]));
    renderer.cleanup_texture_cache()?;
    assert_eq!(renderer.idle_import_stats().0,0);
    // Simulate a capture owner surviving successful display clear. It
    // must prevent the lease even when no more frames will be rendered.
    let capture=first.clone();let first_id=first.tex_id();
    drop(first);
    let mut cleanup=super::display_cleanup::DisplayCleanup::default();
    cleanup.request();
    assert!(cleanup.drain(||renderer.cleanup_texture_cache())?);
    assert!(renderer.validation_deadline().is_none());
    // Model the actual production output-off owner-release event: no
    // subsequent render frame is needed to observe cache-only ownership.
    drop(capture);
    let mut retired=true;
    cleanup.observe_retired(&mut retired);assert!(!retired);
    assert!(cleanup.drain(||->Result<(),&str>{Err("context inactive")}).is_err());
    assert!(renderer.validation_deadline().is_none());
    assert!(cleanup.drain(||renderer.cleanup_texture_cache())?);
    assert!(!cleanup.drain(||->Result<(),&str>{panic!("periodic cleanup")})?);
    assert_eq!(renderer.idle_import_stats().0,1);
    assert_eq!(renderer.diagnostic_cache_counts().0,2);
    let first_due=renderer.validation_deadline().ok_or("cache-only deadline not armed")?;
    // Reacquisition before the deadline is a warm reuse, not a miss.
    let warm=renderer.import_dmabuf(&a,None)?;
    assert_eq!(warm.tex_id(),first_id);assert_eq!(renderer.idle_import_stats().2,0);
    assert_eq!(renderer.validation_deadline(),None);
    renderer.expire_validation_imports(first_due)?;
    assert_eq!(renderer.diagnostic_cache_counts().0,2);
    drop(warm);retired=true;cleanup.observe_retired(&mut retired);
    assert!(cleanup.drain(||renderer.cleanup_texture_cache())?);
    let due=renderer.validation_deadline().ok_or("second owner release did not arm")?;
    let mut wake=super::WakePlan::new(std::time::Instant::now());
    wake.import_deadline(renderer.validation_deadline());
    assert_eq!(wake.next,due);
    renderer.expire_validation_imports(due-std::time::Duration::from_nanos(1))?;
    assert_eq!(renderer.diagnostic_cache_counts().0,2);
    renderer.expire_validation_imports(due)?;
    assert_eq!(renderer.diagnostic_cache_counts().0,1);
    assert_eq!(renderer.idle_import_stats().1,1);
    assert_eq!(renderer.validation_deadline(),None);
    let mut parked=super::WakePlan::new(due);
    let original=parked.next;parked.import_deadline(renderer.validation_deadline());
    assert_eq!(parked.next,original);
    assert_eq!(renderer.import_dmabuf(&b,None)?.tex_id(),live_id);
    let restored=renderer.import_dmabuf(&a,None)?;
    draw(&mut renderer,&restored,&mut out)?;
    assert_eq!(bytes(&mut renderer,&mut out),expected);
    assert_eq!(renderer.idle_import_stats().2,1);
    eprintln!("CLAIMED_IMPORT_GPU_PASS logical cache entries 2 -> 1 -> 2; live reuse, exact restored pixels, adaptive miss");
    drop((restored,live,a,b,a_bo,b_bo));
    Ok(())
}

/// Synthetic drawer and backdrop only. Never acquire a display or modeset.
#[test]
#[ignore = "requires an explicit render node or software EGL"]
fn drawer_textures_retire() -> Result<(), Box<dyn std::error::Error>> {
    let display = if std::env::var_os("MYWM_TEST_SOFTWARE_EGL").is_some() {
        assert_eq!(std::env::var("LIBGL_ALWAYS_SOFTWARE")?, "1");
        unsafe { EGLDisplay::new(smithay::backend::egl::native::EGLSurfacelessDisplay)? }
    } else {
        let path = std::env::var("MYWM_TEST_RENDER_NODE")?;
        assert!(path.starts_with("/dev/dri/renderD") && path[16..].parse::<u32>().is_ok());
        let fd: std::os::fd::OwnedFd = std::fs::File::options()
            .read(true)
            .write(true)
            .open(path)?
            .into();
        let device = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(fd)))?;
        unsafe { EGLDisplay::new(device)? }
    };
    let mut renderer = unsafe { GlesRenderer::new(EGLContext::new(&display)?)? };
    let mut blur = Blur::new(&mut renderer)?;
    let font = mywm::ui::font().unwrap();
    let radios = [(false, String::new()), (false, String::new())];
    let sample = |phase| {
        eprintln!("DRAWER_SAMPLE {phase} pid={}", std::process::id());
        if std::env::var_os("MYWM_TEST_SAMPLE_PAUSE").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    };
    sample("cold");
    for cycle in 0..=10 {
        let scale = 2;
        let mut textures = Vec::new();
        let mut upload = |p: tiny_skia::Pixmap| -> Result<(), Box<dyn std::error::Error>> {
            textures.push(renderer.import_memory(
                p.data(),
                Fourcc::Abgr8888,
                (p.width() as i32, p.height() as i32).into(),
                false,
            )?);
            Ok(())
        };
        upload(mywm::ui::quick_panel(
            &crate::panel::ROWS,
            "75% Charging",
            &radios,
            false,
            (0, 0),
            [Some(50); 3],
            Some(false),
            Some(false),
            None,
            0,
            &font,
            scale,
            None,
        ))?;
        upload(mywm::ui::app_search("", 20, false, &font, scale))?;
        for i in 0..20 {
            upload(mywm::ui::app_cell("Test", None, i == cycle, &font, scale))?;
        }
        let scene = renderer.import_memory(
            &vec![128; 160 * 90 * 4],
            Fourcc::Abgr8888,
            (160, 90).into(),
            false,
        )?;
        textures.push(blur.filter(&mut renderer, &scene)?);
        blur.scratch.scene = Some(scene);
        let mut ids: Vec<_> = textures.iter().map(|t: &GlesTexture| t.tex_id()).collect();
        ids.push(blur.scratch.scene.as_ref().unwrap().tex_id());
        renderer.with_context(|gl| unsafe {
            gl.Finish();
            assert!(ids.iter().all(|&id| gl.IsTexture(id) != 0));
        })?;
        if cycle == 1 {
            sample("open");
        }
        drop(textures);
        assert!(blur.scratch.retire());
        assert!(!blur.scratch.retire());
        Native::cleanup_retired_cache(&mut renderer)?;
        renderer.with_context(|gl| unsafe {
            gl.Finish();
            assert!(ids.iter().all(|&id| gl.IsTexture(id) == 0));
        })?;
        if cycle == 0 {
            sample("warm_idle");
        }
    }
    sample("closed");
    Ok(())
}
