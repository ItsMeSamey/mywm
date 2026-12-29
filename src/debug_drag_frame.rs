//! Debug-only, explicitly private fixture readback of the actual nested
//! compositor's normal render target. No ordinary screenshot mode, no
//! arbitrary output path, no alternate draw, no native/GPU device access.
use crate::{foreground_qos::Peer, MyWm};
use smithay::{
    backend::renderer::gles::{GlesRenderer,GlesTarget},
    utils::{Physical,Rectangle,Size},
};
use std::{
    io::{Read,Write},
    os::{fd::{AsRawFd,FromRawFd},unix::{fs::{FileTypeExt,MetadataExt,PermissionsExt},net::UnixStream}},
    path::Path,
    sync::Arc,time::Duration,
};
const REQUEST_BYTES:usize=17;
const MAX_PIXELS:i32=524_288; // one read_pixels strip; bounded synthetic ROI
const MAX_SAMPLES:u32=16;
pub(crate) struct Request {
    active:bool,
    area:Rectangle<i32,Physical>,
}
pub(crate) struct Probe {
    stream:UnixStream,
    parent:Arc<Peer>,
    input:[u8;REQUEST_BYTES],
    used:usize,
    samples:u32,
    ended:bool,
}

pub(crate) fn private_environment()->Result<(),Box<dyn std::error::Error>>{
    if unsafe{libc::getuid()}==0{return Err("private fixture must be non-root".into());}
    let runtime=std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("missing private runtime")?);
    let meta=std::fs::symlink_metadata(&runtime)?;
    if !runtime.starts_with("/work")||runtime==Path::new("/work")||runtime.canonicalize()?!=runtime
        ||!meta.is_dir()||meta.uid()!=unsafe{libc::getuid()}||meta.permissions().mode()&0o777!=0o700{
        return Err("private fixture requires owned synthetic /work runtime".into());
    }
    for key in ["HOME","XDG_CONFIG_HOME","XDG_DATA_HOME","XDG_CACHE_HOME","XDG_STATE_HOME"]{
        let path=std::path::PathBuf::from(std::env::var_os(key).ok_or("missing private fixture directory")?);
        let stat=std::fs::symlink_metadata(&path)?;
        if !path.starts_with("/work")||path==Path::new("/work")||path.canonicalize()?!=path
            ||!stat.is_dir()||stat.uid()!=unsafe{libc::getuid()}||stat.permissions().mode()&0o777!=0o700{
            return Err("fixture directory is not private".into());
        }
    }
    if std::env::var_os("WAYLAND_SOCKET").is_some()||std::env::var_os("DISPLAY").is_some(){
        return Err("fixture may not use inherited or X11 display routes".into());
    }
    let display=std::env::var_os("WAYLAND_DISPLAY").ok_or("missing private parent display")?;
    let display=Path::new(&display);
    if display.components().count()!=1||display.file_name()!=Some(display.as_os_str()){
        return Err("fixture parent display must be a local socket name".into());
    }
    let socket=std::fs::symlink_metadata(runtime.join(display))?;
    if !socket.file_type().is_socket()||socket.uid()!=unsafe{libc::getuid()}{
        return Err("fixture parent display socket not owned".into());
    }
    if let Some(bus)=std::env::var_os("DBUS_SESSION_BUS_ADDRESS"){
        let bus=bus.to_str().ok_or("invalid fixture bus")?;
        let bus=Path::new(bus.strip_prefix("unix:path=").ok_or("fixture session bus is not private")?);
        if bus.parent()!=Some(runtime.as_path())||bus.file_name().is_none(){
            return Err("fixture session bus is not private".into());
        }
        let stat=std::fs::symlink_metadata(bus)?;
        if !stat.file_type().is_socket()||stat.uid()!=unsafe{libc::getuid()}{
            return Err("fixture session bus socket not owned".into());
        }
    }
    if std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").as_deref()!=Some(std::ffi::OsStr::new("unix:path=/run/no-system")){
        return Err("fixture must disable system bus".into());
    }
    let network=std::fs::read_to_string("/proc/net/dev")?;
    let interfaces:Vec<_>=network.lines().skip(2).filter_map(|l|l.split_once(':').map(|(name,_)|name.trim())).collect();
    if interfaces!=["lo"]{return Err("fixture network is not private".into());}
    for name in ["/home","/run/user","/dev/dri","/dev/nvidiactl","/dev/snd","/dev/bus/usb","/dev/fuse"]{
        if Path::new(name).exists(){return Err("private fixture exposes host resource".into());}
    }
    let status=std::fs::read_to_string("/proc/self/status")?;
    for name in ["CapEff:","CapPrm:"]{
        let field=status.lines().find_map(|l|l.strip_prefix(name)).ok_or("missing private capability state")?.trim();
        if field.is_empty()||!field.bytes().all(|b|b==b'0'){return Err("private fixture retained capabilities".into());}
    }
    if status.lines().find_map(|l|l.strip_prefix("NoNewPrivs:")).map(str::trim)!=Some("1"){
        return Err("private fixture requires no new privileges".into());
    }
    for (var,path) in [("MYWM_TEST_PARENT_MNT_NS","/proc/self/ns/mnt"),("MYWM_TEST_PARENT_PID_NS","/proc/self/ns/pid")]{
        let parent=std::env::var_os(var).ok_or("missing parent namespace receipt")?;
        if parent.is_empty()||std::fs::read_link(path)?.as_os_str()==parent.as_os_str(){
            return Err("private fixture must be in distinct namespaces".into());
        }
    }
    Ok(())
}
impl Probe {
    pub(crate) fn admit_if_requested()->Result<Option<Self>,Box<dyn std::error::Error>>{
        if !std::env::args().any(|arg|arg=="--test-drag-frame"){return Ok(None);}
        private_environment()?;
        let fd=std::env::var("MYWM_TEST_DRAG_FRAME_FD")?.parse::<i32>()?;
        if fd<3{return Err("invalid inherited fixture socket".into());}
        let mut kind=0i32;let mut len=std::mem::size_of::<i32>() as libc::socklen_t;
        if unsafe{libc::getsockopt(fd,libc::SOL_SOCKET,libc::SO_TYPE,(&mut kind as *mut i32).cast(),&mut len)}!=0
            ||len as usize!=std::mem::size_of::<i32>()||kind!=libc::SOCK_STREAM{
            return Err("fixture requires inherited stream socket".into());
        }
        // The explicit debug fixture is the only fd owner; adopt once,
        // reject any socket not carrying actual original same-UID peer.
        let stream=unsafe{UnixStream::from_raw_fd(fd)};
        stream.peer_addr()?;
        let parent=Peer::from_socket(&stream).filter(|p|p.pid_if_alive().is_some()).ok_or("fixture parent missing")?;
        if unsafe{libc::fcntl(stream.as_raw_fd(),libc::F_SETFD,libc::FD_CLOEXEC)}<0{
            return Err("cannot pin fixture socket lifetime".into());
        }
        stream.set_nonblocking(true)?;
        Ok(Some(Self{stream,parent,input:[0;REQUEST_BYTES],used:0,samples:0,ended:false}))
    }

    pub(crate) fn next_request(&mut self)->Result<Option<Request>,Box<dyn std::error::Error>>{
        if self.ended{return Ok(None);}
        if self.parent.pid_if_alive().is_none(){return Err("fixture parent retired".into());}
        while self.used<REQUEST_BYTES{
            match self.stream.read(&mut self.input[self.used..]){
                Ok(0)=>{
                    if self.used!=0{return Err("partial fixture request".into());}
                    self.ended=true;return Ok(None);
                }
                Ok(n)=>self.used+=n,
                Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>return Ok(None),
                Err(e)=>return Err(e.into()),
            }
        }
        self.used=0;
        if self.samples>=MAX_SAMPLES{return Err("fixture sample budget exhausted".into());}
        let active=match self.input[0]{0=>false,1=>true,_=>return Err("invalid fixture phase".into())};
        let field=|i:usize|i32::from_le_bytes(self.input[i..i+4].try_into().unwrap());
        let (x,y,w,h)=(field(1),field(5),field(9),field(13));
        if x<0||y<0||w<=0||h<=0||w.checked_mul(h).is_none_or(|n|n>MAX_PIXELS){
            return Err("invalid bounded fixture region".into());
        }
        Ok(Some(Request{active,area:Rectangle::new((x,y).into(),(w,h).into())}))
    }

    pub(crate) fn reply(&mut self,request:Request,state:&MyWm,real_drag_elements:usize,
        renderer:&mut GlesRenderer,framebuffer:&GlesTarget<'_>,size:Size<i32,Physical>)->Result<(),Box<dyn std::error::Error>>{
        let area=request.area;
        if state.locked||state.selecting||state.screenshot||state.frozen.is_some()
            ||state.screen_off_due()||state.drag.is_some()
            ||request.active!=state.dnd.is_some()
            ||request.active!=(real_drag_elements>0)
            ||self.parent.pid_if_alive().is_none(){
            return Err("unexpected normal composed drag phase".into());
        }
        if area.loc.x.checked_add(area.size.w).is_none_or(|x|x>size.w)
            ||area.loc.y.checked_add(area.size.h).is_none_or(|y|y>size.h){
            return Err("fixture region outside actual framebuffer".into());
        }
        // The nested target uses OpenGL bottom-origin read coordinates;
        // match the existing render::capture nested crop conversion.
        let gl_area=Rectangle::new((area.loc.x,size.h-area.loc.y-area.size.h).into(),area.size);
        let (mut rgba,flipped)=crate::render::read_pixels(renderer,framebuffer,gl_area,false)?;
        if rgba.len()!=usize::try_from(area.size.w*area.size.h*4)?{return Err("unexpected fixture readback length".into());}
        if flipped{mywm::capture::flip_rgba(&mut rgba,area.size.w as u32,area.size.h as u32)?;}
        if self.parent.pid_if_alive().is_none(){return Err("fixture parent retired".into());}
        // Single fixed frame reply; no output file names or ordinary IPC
        // requests. The original parent reads concurrently with this bounded
        // private render-thread write, never a normal session.
        let mut header=b"DGF1".to_vec();header.push(u8::from(request.active));
        for field in [area.loc.x,area.loc.y,area.size.w,area.size.h,i32::try_from(real_drag_elements)?]{
            header.extend_from_slice(&field.to_le_bytes());
        }
        self.stream.set_nonblocking(false)?;
        self.stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        self.stream.write_all(&header)?;self.stream.write_all(&rgba)?;
        self.stream.set_nonblocking(true)?;
        self.samples+=1;
        Ok(())
    }
}
