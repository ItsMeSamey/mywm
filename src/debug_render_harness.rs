//! Private debug-only render-node compositor. Real NVIDIA EGL/GBM imports
//! and linux-dmabuf v4 feedback, without a card node, DRM master, KMS output,
//! parent compositor window, or user-visible session. One offscreen target.
use crate::{CalloopData,MyWm};
use smithay::{backend::{allocator::{gbm::GbmDevice,Fourcc},
    egl::{EGLContext,EGLDisplay},renderer::{damage::OutputDamageTracker,gles::{GlesRenderer,GlesTexture},Bind,ImportDma,Offscreen}},
    output::{Output,Mode,PhysicalProperties,Subpixel,Scale},
    reexports::calloop::{EventLoop,timer::{Timer,TimeoutAction}},
    utils::{DeviceFd,Transform}};
use std::{os::unix::fs::{FileTypeExt,MetadataExt},time::{Duration,Instant}};

pub(crate) fn init(event_loop:&mut EventLoop<CalloopData>,data:&mut CalloopData)->Result<(),Box<dyn std::error::Error>>{
    let path=std::fs::canonicalize(std::env::var_os("MYWM_TEST_RENDER_NODE").ok_or("private render-node fixture requires MYWM_TEST_RENDER_NODE")?)?;
    let name=path.file_name().and_then(|n|n.to_str()).ok_or("invalid render node name")?;
    if path.parent()!=Some(std::path::Path::new("/dev/dri"))||!name.strip_prefix("renderD").is_some_and(|n|n.parse::<u32>().is_ok_and(|n|n>=128)){
        return Err("private render harness accepts DRM render nodes only, never a card node".into());
    }
    let metadata=std::fs::metadata(&path)?;
    if !metadata.file_type().is_char_device()||libc::major(metadata.rdev())!=226||libc::minor(metadata.rdev())<128{
        return Err("private render harness requires a real DRM render character device".into());
    }
    let vendor=std::fs::read_to_string(format!("/sys/class/drm/{name}/device/vendor"))?;
    if vendor.trim()!="0x10de" {return Err(format!("private NVIDIA render harness rejected vendor {}",vendor.trim()).into());}
    let file=std::fs::File::options().read(true).write(true).open(&path)?;
    let rdev=file.metadata()?.rdev();if rdev!=metadata.rdev(){return Err("render node changed before open".into());}
    // Plain DeviceFd: DrmDeviceFd::new attempts master acquisition even
    // when passed a render node. This fixture must issue no master ioctl.
    let fd=DeviceFd::from(std::os::fd::OwnedFd::from(file));
    let device=GbmDevice::new(fd)?;
    // SAFETY: this renderer owns its context on this event loop; the actual
    // render node GBM device is retained with the renderer until teardown.
    let display=unsafe{EGLDisplay::new(device.clone())?};
    let mut renderer=unsafe{GlesRenderer::new(EGLContext::new(&display)?)?};
    let gl_vendor=renderer.with_context(|gl|unsafe{
        let ptr=gl.GetString(smithay::backend::renderer::gles::ffi::VENDOR);
        if ptr.is_null(){String::new()}else{std::ffi::CStr::from_ptr(ptr.cast()).to_string_lossy().into_owned()}
    })?;
    if !gl_vendor.to_ascii_lowercase().contains("nvidia"){return Err(format!("actual EGL GLES vendor is {gl_vendor:?}, not NVIDIA").into());}
    let formats=renderer.dmabuf_formats();
    if formats.iter().next().is_none(){return Err("NVIDIA EGL reported no importable DMA-BUF formats".into());}
    let feedback=smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(rdev,formats.iter().copied()).build()?;
    data.state.initial_protocols_mut().dmabuf_state.create_global_with_default_feedback::<MyWm>(&data.display_handle,&feedback);
    let size=std::env::var("MYWM_TEST_RENDER_SIZE").ok().map(|s|{
        let (w,h)=s.split_once('x').ok_or("render size must be WIDTHxHEIGHT")?;
        let w=w.parse::<i32>().map_err(|_|"invalid render width")?;let h=h.parse::<i32>().map_err(|_|"invalid render height")?;
        if !(64..=4096).contains(&w)||!(64..=4096).contains(&h){return Err("private render size outside 64..4096");}Ok((w,h))
    }).transpose()?.unwrap_or((1280,720));
    let mut target:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,size.into())?;
    let output=Output::new("mywm-private-nvidia".into(),PhysicalProperties{size:(0,0).into(),subpixel:Subpixel::Unknown,make:"NVIDIA".into(),model:"Private render node".into()});
    let mode=Mode{size:size.into(),refresh:60000};output.change_current_state(Some(mode),Some(Transform::Normal),Some(Scale::Integer(1)),Some((0,0).into()));output.set_preferred(mode);
    output.create_global::<MyWm>(&data.display_handle);data.state.space.map_output(&output,(0,0));
    let mut tracker=OutputDamageTracker::from_output(&output);
    let interval=Duration::from_micros(16_667);let mut last=Instant::now()-interval;
    let mut age=0;let mut imports=0u64;let mut frames=0u64;let mut reported=false;
    eprintln!("MYWM_PRIVATE_NVIDIA_RENDER_READY node={} vendor={} dev={} dma_buf_formats={} size={}x{} feedback=v4+ one_target=true",path.display(),gl_vendor,rdev,formats.iter().count(),size.0,size.1);
    data.state.native_wakeup=Some(Box::new(move|data|{
        // Keep real GBM native display ownership for the entire context.
        let _keep_device=&device;
        let state=&mut data.state;
        for (buffer,notifier) in state.dmabuf_imports.drain(){
            if renderer.validate_dmabuf(&buffer).is_ok(){imports+=1;let _=notifier.successful::<MyWm>();}
            else{notifier.failed();}
        }
        if last.elapsed()<interval{return;}
        last=Instant::now();state.space.refresh();
        if state.space.elements().next().is_none(){return;}
        let result=(||->Result<(),Box<dyn std::error::Error>>{
            let elements=state.space.render_elements_for_output(&mut renderer,&output,1.)?;
            if elements.is_empty(){return Ok(());}
            let mut framebuffer=renderer.bind(&mut target)?;
            let result=tracker.render_output(&mut renderer,&mut framebuffer,age,&elements,[0.,0.,0.,1.])?;
            result.sync.wait()?;age=1;frames+=1;
            if state.ipc_capture.is_some()||state.screenshot||state.full_shots!=0{
                crate::render::capture(state,&mut renderer,&framebuffer,size.into(),1.,false);
            }
            for window in state.space.elements(){window.send_frame(&output,state.start_time.elapsed(),Some(Duration::ZERO),|_,_|Some(output.clone()));}
            if !reported&&imports>0&&frames>0{
                eprintln!("MYWM_PRIVATE_NVIDIA_RENDER_PRESENT imported_dma_bufs={} actual_frames={}",imports,frames);reported=true;
            }
            Ok(())
        })();
        if let Err(e)=result{eprintln!("private NVIDIA render harness: {e}");state.loop_signal.stop();}
    }));
    // Wake only for frame delivery; actual protocol requests and import
    // notifications still drive the event loop independently.
    event_loop.handle().insert_source(Timer::from_duration(interval),move|_,_,data|{
        TimeoutAction::ToDuration(if data.state.space.elements().next().is_some(){interval}else{Duration::from_millis(250)})
    })?;
    Ok(())
}
