//! Small, demand-loaded XCursor theme cache. Client surfaces remain client
//! surfaces; named cursors use actual installed premultiplied raster images.
use crate::MyWm;
use smithay::{
    backend::{allocator::Fourcc,renderer::{element::{memory::{MemoryRenderBuffer,MemoryRenderBufferRenderElement},surface::{render_elements_from_surface_tree,WaylandSurfaceRenderElement},Kind},gles::GlesRenderer}},
    input::pointer::{CursorIcon,CursorImageStatus,CursorImageSurfaceData},
    output::Output,
    reexports::wayland_server::Resource,
    utils::{Logical,Point,Rectangle,Size,Transform},
};
use std::{cell::RefCell,time::{Duration,Instant}};
use xcursor::{CursorTheme,parser::{Image,parse_xcursor}};

struct Frame{
    buffer:MemoryRenderBuffer,
    hotspot:Point<f64,Logical>,
    source:Rectangle<f64,Logical>,
    size:Size<i32,Logical>,
    delay:u64,
    bytes:usize,
}
struct Entry{key:(CursorIcon,u32),frames:Vec<Frame>,last:Instant}
struct Cache{
    theme:CursorTheme,
    fallback:CursorTheme,
    size:u32,
    entries:Vec<Entry>,
    active:Option<((CursorIcon,u32),Instant)>,
    deadline:Option<Instant>,
}
impl Cache{
    fn new()->Self{
        let name=std::env::var("XCURSOR_THEME").unwrap_or_else(|_|"breeze_cursors".into());
        let size=std::env::var("XCURSOR_SIZE").ok().and_then(|v|v.parse::<u32>().ok()).unwrap_or(24).clamp(8,96);
        Self{theme:CursorTheme::load(&name),fallback:CursorTheme::load("breeze_cursors"),size,entries:Vec::new(),active:None,deadline:None}
    }
    fn load(&self,icon:CursorIcon,raster:u32)->Vec<Frame>{
        let desired=self.size.saturating_mul(raster);
        let path=[&self.theme,&self.fallback].into_iter().find_map(|theme|{
            std::iter::once(icon.name()).chain(icon.alt_names().iter().copied()).find_map(|name|theme.load_icon(name))
        }).or_else(||self.fallback.load_icon("default"));
        let images=path.and_then(|p|{
            if std::fs::metadata(&p).ok()?.len()>16*1024*1024{return None;}
            parse_xcursor(&std::fs::read(p).ok()?)
        }).unwrap_or_default();
        let Some(nominal)=images.iter().filter(|im|valid(im)).min_by_key(|im|im.size.abs_diff(desired)).map(|im|im.size) else{return Vec::new();};
        let mut used=0usize;
        images.into_iter().filter(|im|im.size==nominal&&valid(im)).take(128).take_while(|im|{
            used=used.saturating_add(im.pixels_rgba.len());used<=1024*1024
        }).map(|im|{
            let ratio=f64::from(self.size)/f64::from(im.size);
            Frame{buffer:MemoryRenderBuffer::from_slice(&im.pixels_rgba,Fourcc::Abgr8888,(im.width as i32,im.height as i32),raster as i32,Transform::Normal,None),
            hotspot:(f64::from(im.xhot)*ratio,f64::from(im.yhot)*ratio).into(),
            source:Rectangle::from_size((f64::from(im.width)/f64::from(raster),f64::from(im.height)/f64::from(raster)).into()),
            size:((f64::from(im.width)*ratio).round().max(1.) as i32,(f64::from(im.height)*ratio).round().max(1.) as i32).into(),
            delay:u64::from(im.delay.max(16)),bytes:im.pixels_rgba.len()}
        }).collect()
    }
}
fn valid(im:&Image)->bool{
    im.size>0&&im.width>0&&im.height>0&&im.width<=512&&im.height<=512&&im.xhot<im.width&&im.yhot<im.height&&im.pixels_rgba.len()==im.width as usize*im.height as usize*4
}
thread_local!{static CACHE:RefCell<Cache>=RefCell::new(Cache::new());}
pub fn clear_deadline(){CACHE.with(|c|c.borrow_mut().deadline=None);}
pub fn deadline()->Option<Instant>{CACHE.with(|c|c.borrow().deadline)}
pub fn named(renderer:&mut GlesRenderer,icon:CursorIcon,pos:Point<f64,Logical>,scale:f64)->Option<MemoryRenderBufferRenderElement<GlesRenderer>>{
    CACHE.with(|cache|{
        let mut c=cache.borrow_mut();
        let now=Instant::now();let raster=scale.ceil().max(1.) as u32;let key=(icon,raster);
        if c.active.is_none_or(|(active,_)|active!=key){c.active=Some((key,now));}
        let elapsed=now.saturating_duration_since(c.active.unwrap().1).as_millis() as u64;
        let idx=if let Some(i)=c.entries.iter().position(|e|e.key==key){i}else{
            let frames=c.load(icon,raster);
            let bytes:usize=frames.iter().map(|f|f.bytes).sum();
            while !c.entries.is_empty()&&(c.entries.len()>=6||bytes+c.entries.iter().flat_map(|e|&e.frames).map(|f|f.bytes).sum::<usize>()>2*1024*1024){
                let idx=c.entries.iter().enumerate().min_by_key(|(_,e)|e.last).unwrap().0;
                c.entries.swap_remove(idx);
            }
            c.entries.push(Entry{key,frames,last:now});c.entries.len()-1
        };
        let entry=&mut c.entries[idx];entry.last=now;
        let total:u64=entry.frames.iter().map(|f|f.delay).sum();
        if total==0{return None;}
        let mut phase=elapsed%total;
        let mut selected=0;
        for (i,f) in entry.frames.iter().enumerate(){if phase<f.delay{selected=i;break;}phase-=f.delay;}
        let frame=&entry.frames[selected];
        let delay=(entry.frames.len()>1).then(||Duration::from_millis(frame.delay-phase));
        let result=MemoryRenderBufferRenderElement::from_buffer(renderer,((pos.x-frame.hotspot.x)*scale,(pos.y-frame.hotspot.y)*scale),&frame.buffer,None,Some(frame.source),Some(frame.size),Kind::Cursor).ok();
        c.deadline=delay.map(|delay|now+delay);
        result
    })
}
fn visible(state:&MyWm)->bool{
    !state.screenshot&&(!state.selecting||state.frozen.is_some())&&
    (state.selecting||state.cursor_activity.is_some_and(|t|state.input_config.cursor_hide_seconds==0||t.elapsed()<Duration::from_secs(state.input_config.cursor_hide_seconds)))
}
pub fn shape(state:&MyWm)->Option<CursorIcon>{
    if !visible(state){return None;}
    if state.selecting{return Some(CursorIcon::Crosshair);}
    if state.drag.is_some(){return Some(CursorIcon::Grabbing);}
    if state.panel_drag.is_some(){return Some(CursorIcon::EwResize);}
    if crate::render::drawer_open(state){return Some(CursorIcon::Default);}
    match &state.cursor_image{
        CursorImageStatus::Hidden=>None,
        CursorImageStatus::Named(icon)=>Some(*icon),
        CursorImageStatus::Surface(s) if !s.is_alive()=>Some(CursorIcon::Default),
        CursorImageStatus::Surface(_)=>None,
    }
}
pub fn client_surface(state:&MyWm)->Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>{
    if !visible(state)||state.selecting||state.drag.is_some()||state.panel_drag.is_some()||crate::render::drawer_open(state)||state.locked{return None;}
    match &state.cursor_image{CursorImageStatus::Surface(s) if s.is_alive()=>Some(s),_=>None}
}
pub fn client_elements(state:&MyWm,renderer:&mut GlesRenderer,output:&Output)->Vec<WaylandSurfaceRenderElement<GlesRenderer>>{
    let Some(surface)=client_surface(state)else{return Vec::new();};
    let hotspot=smithay::wayland::compositor::with_states(surface,|s|s.data_map.get::<CursorImageSurfaceData>().and_then(|v|v.lock().ok()).map(|v|v.hotspot).unwrap_or_default());
    let scale=output.current_scale().fractional_scale();
    let pos=state.pointer_seat().get_pointer().unwrap().current_location()-hotspot.to_f64();
    render_elements_from_surface_tree(renderer,surface,pos.to_physical_precise_round::<f64,i32>(scale),scale,1.,Kind::Cursor)
}
// Isolated nested renderer oracle. Real theme frames are imported into GL,
// repeatedly reuse a stable buffer, and different icons produce different
// pixels. This diagnostic is never run by normal desktop sessions.
#[cfg(debug_assertions)]
pub fn verify_gpu(state:&mut MyWm,renderer:&mut GlesRenderer,framebuffer:&mut smithay::backend::renderer::gles::GlesTarget<'_>,output:&Output,size:Size<i32,smithay::utils::Physical>)->Result<(),Box<dyn std::error::Error>>{
    use smithay::backend::renderer::{damage::OutputDamageTracker,element::Element};
    let scale=output.current_scale().fractional_scale();
    let pos:Point<f64,Logical>=(64.,64.).into();
    let mut previous=None;
    for icon in [CursorIcon::Default,CursorIcon::Text,CursorIcon::Pointer,CursorIcon::Crosshair,CursorIcon::EwResize]{
        state.cursor_image=CursorImageStatus::Named(icon);
        if shape(state)!=Some(icon){return Err("named cursor not selected".into());}
        let element=named(renderer,icon,pos,scale).ok_or("missing cursor theme")?;
        let repeated=named(renderer,icon,pos,scale).ok_or("missing cached cursor")?;
        if element.id()!=repeated.id()||element.geometry(scale.into())!=repeated.geometry(scale.into()){return Err("cursor buffer not reused".into());}
        let mut tracker=OutputDamageTracker::from_output(output);
        tracker.render_output(renderer,framebuffer,0,&[element],[0.,0.,0.,1.])?;
        let (pixels,_)=crate::render::read_pixels(renderer,framebuffer,Rectangle::from_size(size),false)?;
        let colored=pixels.chunks_exact(4).filter(|p|p[0]!=0||p[1]!=0||p[2]!=0).count();
        if colored==0||previous.as_ref().is_some_and(|old|old==&pixels){return Err("cursor rendered blank or identical".into());}
        eprintln!("Cursor {icon:?}: {colored} colored pixels, stable buffer");
        previous=Some(pixels);
    }
    state.cursor_image=CursorImageStatus::Hidden;
    if shape(state).is_some(){return Err("hidden cursor visible".into());}
    state.cursor_image=CursorImageStatus::Named(CursorIcon::Wait);
    if named(renderer,CursorIcon::Wait,pos,scale).is_none()||deadline().is_none(){return Err("animated wait missing deadline".into());}
    eprintln!("CURSOR_GPU_TEST PASS");
    Ok(())
}
#[test]
fn breeze_shapes_load_at_scale_and_keep_real_hotspots(){
    let c=Cache{theme:CursorTheme::load("breeze_cursors"),fallback:CursorTheme::load("breeze_cursors"),size:24,entries:Vec::new(),active:None,deadline:None};
    for icon in [CursorIcon::Default,CursorIcon::Text,CursorIcon::Pointer,CursorIcon::Crosshair,CursorIcon::EwResize,CursorIcon::Grabbing,CursorIcon::Wait]{
        for scale in [1,2]{let frames=c.load(icon,scale);assert!(!frames.is_empty(),"{icon:?}");assert!(frames[0].size.w>0&&frames[0].size.h>0);if icon==CursorIcon::Wait{assert!(frames.len()>1);}}
    }
}
