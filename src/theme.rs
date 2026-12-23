//! Read the desktop's effective color roles once, refresh only on a
//! configuration event. Rendering never opens settings files or polls.
use crate::policy::Theme;
use std::{
    path::{Path,PathBuf},
    sync::{OnceLock,RwLock,atomic::{AtomicU64,Ordering}},
    cell::Cell,
};

pub type Color = [u8;4];
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SystemTheme {
    pub mode: Theme,
    pub window: Color,
    pub view: Color,
    pub button: Color,
    pub alternate: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub selected_text: Color,
    pub positive: Color,
    pub negative: Color,
    pub neutral: Color,
}
const fn rgb(r:u8,g:u8,b:u8)->Color {[r,g,b,255]}
impl SystemTheme {
    // Neutral fallback if neither desktop settings nor an installed scheme
    // exposes these roles. Configured values always take precedence.
    pub const fn fallback(mode:Theme)->Self {
        match mode {
            Theme::Dark=>Self{mode,window:rgb(32,35,38),view:rgb(20,22,24),button:rgb(41,44,48),
                alternate:rgb(41,44,48),text:rgb(252,252,252),muted:rgb(161,169,177),
                accent:rgb(61,174,233),selected_text:rgb(252,252,252),
                positive:rgb(39,174,96),negative:rgb(218,68,83),neutral:rgb(246,116,0)},
            Theme::Light=>Self{mode,window:rgb(239,240,241),view:rgb(255,255,255),button:rgb(252,252,252),
                alternate:rgb(227,229,231),text:rgb(35,38,41),muted:rgb(112,125,138),
                accent:rgb(61,174,233),selected_text:rgb(255,255,255),
                positive:rgb(39,174,96),negative:rgb(218,68,83),neutral:rgb(194,104,0)},
        }
    }
    pub fn background(self)->[f32;4] { self.window.map(|v|f32::from(v)/255.) }
    pub fn tinted(self,color:Color,alpha:u8)->Color {[color[0],color[1],color[2],alpha]}
    pub fn mix(self,first:Color,second:Color,amount:u8)->Color {
        std::array::from_fn(|i|((u16::from(first[i])*(255-u16::from(amount))+u16::from(second[i])*u16::from(amount)+127)/255)as u8)
    }
    pub fn edge(self)->Color {self.mix(self.button,self.text,38)}
    pub fn selected(self)->Color {self.mix(self.window,self.accent,180)}
}
fn mode_for(c:Color)->Theme {
    // Integer luminance classification; only used to pick missing-role fallbacks.
    let y=54*u16::from(c[0])+183*u16::from(c[1])+19*u16::from(c[2]);
    if y<128*256 {Theme::Dark}else{Theme::Light}
}
fn value<'a>(ini:&'a str,section:&str,key:&str)->Option<&'a str>{
    let mut group=false;
    let mut found=None;
    for line in ini.lines().map(str::trim) {
        if line.starts_with('[') {
            group=line.strip_prefix('[').and_then(|l|l.strip_suffix(']'))==Some(section);
        } else if group && !line.starts_with('#') && !line.starts_with(';') {
            if let Some((k,v))=line.split_once('=') {
                if k.trim()==key {found=Some(v.trim())}
            }
        }
    }
    found
}
fn parse_color(raw:&str)->Option<Color>{
    let mut rgb=[0;4];
    let mut parts=raw.split(',');
    for out in &mut rgb[..3] {*out=parts.next()?.trim().parse().ok()?;}
    rgb[3]=255;
    // KDE color roles may contain alpha; compositor surface opacity is an
    // independent presentation policy, so retain only the effective RGB.
    if let Some(alpha)=parts.next(){let _:u8=alpha.trim().parse().ok()?;}
    if parts.next().is_some(){return None}
    Some(rgb)
}
fn read_role(kde:&str,scheme:&str,group:&str,key:&str)->Option<Color>{
    value(kde,group,key).and_then(parse_color)
        .or_else(||value(scheme,group,key).and_then(parse_color))
}
fn effective(kde:&str,scheme:&str,gtk:&str)->SystemTheme{
    let role=|group,key|read_role(kde,scheme,group,key);
    let dark=value(gtk,"Settings","gtk-application-prefer-dark-theme").is_some_and(|s|s=="1"||s.eq_ignore_ascii_case("true"))
        || value(gtk,"Settings","gtk-theme-name").is_some_and(|s|s.to_ascii_lowercase().contains("dark"))
        || value(kde,"General","ColorScheme").is_some_and(|s|s.to_ascii_lowercase().contains("dark"));
    let mode=role("Colors:Window","BackgroundNormal").map(mode_for).unwrap_or(if dark{Theme::Dark}else{Theme::Light});
    let mut result=SystemTheme::fallback(mode);
    macro_rules! set {($field:ident,$group:literal,$key:literal)=>{
        if let Some(c)=role($group,$key){result.$field=c;}
    }}
    set!(window,"Colors:Window","BackgroundNormal");
    set!(view,"Colors:View","BackgroundNormal");
    set!(button,"Colors:Button","BackgroundNormal");
    set!(alternate,"Colors:View","BackgroundAlternate");
    set!(text,"Colors:Window","ForegroundNormal");
    set!(muted,"Colors:Window","ForegroundInactive");
    set!(accent,"Colors:Selection","BackgroundNormal");
    set!(selected_text,"Colors:Selection","ForegroundNormal");
    set!(positive,"Colors:Window","ForegroundPositive");
    set!(negative,"Colors:Window","ForegroundNegative");
    set!(neutral,"Colors:Window","ForegroundNeutral");
    if let Some(accent)=role("General","AccentColor"){result.accent=accent;}
    result
}
fn config_dir()->Option<PathBuf>{
    std::env::var_os("XDG_CONFIG_HOME").filter(|p|!p.is_empty()).map(PathBuf::from)
        .or_else(||std::env::var_os("HOME").map(|p|PathBuf::from(p).join(".config")))
}
fn data_dirs()->Vec<PathBuf>{
    let mut dirs=Vec::new();
    if let Some(p)=std::env::var_os("XDG_DATA_HOME").filter(|p|!p.is_empty()).map(PathBuf::from)
        .or_else(||std::env::var_os("HOME").map(|p|PathBuf::from(p).join(".local/share"))){dirs.push(p);}
    let roots=std::env::var_os("XDG_DATA_DIRS").filter(|p|!p.is_empty()).unwrap_or_else(||"/usr/local/share:/usr/share".into());
    dirs.extend(std::env::split_paths(&roots));dirs
}
// Desktop configuration should be small. Refuse pathological/truncated
// settings rather than pinning arbitrary file sizes in the compositor.
fn read_theme_file(path:&Path)->Option<String>{
    use std::{io::Read,os::unix::fs::OpenOptionsExt};
    const LIMIT:usize=1024*1024;
    let file=std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK|libc::O_CLOEXEC).open(path).ok()?;
    let meta=file.metadata().ok()?;
    if !meta.is_file()||meta.len()>LIMIT as u64{return None}
    let mut text=String::new();
    file.take((LIMIT+1)as u64).read_to_string(&mut text).ok()?;
    (text.len()<=LIMIT).then_some(text)
}
fn load(dir:Option<&Path>,roots:&[PathBuf])->SystemTheme{
    let read=|name:&str|dir.and_then(|d|read_theme_file(&d.join(name))).unwrap_or_default();
    let kde=read("kdeglobals");
    let gtk4=read("gtk-4.0/settings.ini");
    let gtk3=read("gtk-3.0/settings.ini");
    let gtk=if gtk4.is_empty(){&gtk3}else{&gtk4};
    let name=value(&kde,"General","ColorScheme").filter(|s|!s.is_empty()&&s.len()<=128&&s.chars().all(|c|c.is_alphanumeric()||matches!(c,'_'|'-'|' ')));
    let default_scheme=if value(gtk,"Settings","gtk-application-prefer-dark-theme").is_some_and(|s|s=="1"||s.eq_ignore_ascii_case("true"))
        || value(gtk,"Settings","gtk-theme-name").is_some_and(|s|s.to_ascii_lowercase().contains("dark"))
        { "BreezeDark" }else{"BreezeLight"};
    let scheme_name=name.unwrap_or(default_scheme);
    let scheme=roots.iter().find_map(|root|read_theme_file(&root.join("color-schemes").join(format!("{scheme_name}.colors")))).unwrap_or_default();
    effective(&kde,&scheme,gtk)
}
struct ThemeStore {value:RwLock<SystemTheme>,revision:AtomicU64}
impl ThemeStore {
    fn new(value:SystemTheme)->Self{Self{value:RwLock::new(value),revision:AtomicU64::new(1)}}
    fn update(&self,value:SystemTheme)->bool{
        let mut previous=self.value.write().unwrap_or_else(|e|e.into_inner());
        if *previous==value{return false}
        *previous=value;self.revision.fetch_add(1,Ordering::Release);true
    }
}
static STORE:OnceLock<ThemeStore>=OnceLock::new();
fn store()->&'static ThemeStore { STORE.get_or_init(||ThemeStore::new(load(config_dir().as_deref(),&data_dirs()))) }
thread_local!{static LOCAL:Cell<Option<(u64,SystemTheme)>>=const{Cell::new(None)};}
pub fn revision()->u64{store().revision.load(Ordering::Acquire)}
pub fn snapshot()->SystemTheme{
    let store=store();let rev=store.revision.load(Ordering::Acquire);
    LOCAL.with(|local|{
        if let Some((old,value))=local.get(){if old==rev{return value}}
        let value=*store.value.read().unwrap_or_else(|e|e.into_inner());
        local.set(Some((rev,value)));value
    })
}
pub fn refresh()->bool {store().update(load(config_dir().as_deref(),&data_dirs()))}
pub fn system_theme()->Theme{snapshot().mode}
pub fn for_mode(mode:Theme)->SystemTheme{
    let current=snapshot();if current.mode==mode{current}else{SystemTheme::fallback(mode)}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_roles_win_and_invalid_values_fall_back(){
        let kde="[General]\nColorScheme=Custom\nAccentColor=41,42,43\n[Colors:Window]\nBackgroundNormal=11,22,33\nForegroundNormal=250,249,248\nForegroundInactive=bad\n[Colors:Selection]\nBackgroundNormal=3,4,5\n";
        let scheme="[Colors:Window]\nBackgroundNormal=220,220,220\nForegroundInactive=101,102,103\nForegroundPositive=4,8,12\n[Colors:View]\nBackgroundNormal=77,88,99\n";
        let t=effective(kde,scheme,"");
        assert_eq!(t.mode,Theme::Dark);
        assert_eq!(t.window,rgb(11,22,33));assert_eq!(t.view,rgb(77,88,99));
        assert_eq!(t.text,rgb(250,249,248));assert_eq!(t.muted,rgb(101,102,103));
        assert_eq!(t.accent,rgb(41,42,43));assert_eq!(t.positive,rgb(4,8,12));
        assert!(parse_color("256,0,0").is_none());assert!(parse_color("0,0").is_none());
    }
    #[test]
    fn malformed_or_oversized_theme_is_not_retained(){
        let root=tempfile::tempdir().unwrap();
        let path=root.path().join("theme");
        std::fs::write(&path,[0xff,0xfe]).unwrap();
        assert!(read_theme_file(&path).is_none());
        std::fs::File::create(&path).unwrap().set_len(1024*1024+1).unwrap();
        assert!(read_theme_file(&path).is_none());
    }
    #[test]
    fn scheme_file_and_gtk_fallback_and_noop_revision(){
        let root=tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("color-schemes")).unwrap();
        std::fs::write(root.path().join("kdeglobals"),"[General]\nColorScheme=Custom\n").unwrap();
        std::fs::write(root.path().join("color-schemes/Custom.colors"),"[Colors:Window]\nBackgroundNormal=220,221,222\n").unwrap();
        let t=load(Some(root.path()),&[root.path().into()]);
        assert_eq!(t.mode,Theme::Light);assert_eq!(t.window,rgb(220,221,222));
        assert_eq!(effective("","","[Settings]\ngtk-application-prefer-dark-theme=true\n").mode,Theme::Dark);
        let store=ThemeStore::new(t);assert!(!store.update(t));assert_eq!(store.revision.load(Ordering::Acquire),1);
        assert!(store.update(SystemTheme::fallback(Theme::Dark)));assert_eq!(store.revision.load(Ordering::Acquire),2);
    }
}

// Directory watches survive the atomic rename pattern used by desktop
// settings editors. No timer, background thread, or per-frame stat calls.
use std::os::{fd::{AsFd,AsRawFd,BorrowedFd,FromRawFd,OwnedFd},unix::ffi::OsStrExt};
#[derive(Clone,Copy,Debug)]
enum WatchArea{Config,Gtk,Data,Scheme}
pub struct ThemeWatch{
    fd:OwnedFd,
    config:Option<PathBuf>,
    data:Vec<PathBuf>,
    watches:std::collections::HashMap<i32,WatchArea>,
}
impl AsFd for ThemeWatch{fn as_fd(&self)->BorrowedFd<'_>{self.fd.as_fd()}}
impl ThemeWatch{
    pub fn new()->std::io::Result<Self>{Self::with_paths(config_dir(),data_dirs())}
    fn with_paths(config:Option<PathBuf>,data:Vec<PathBuf>)->std::io::Result<Self>{
        // The fd is uniquely owned and closed when the event source is removed.
        let fd=unsafe{libc::inotify_init1(libc::IN_CLOEXEC|libc::IN_NONBLOCK)};
        if fd<0{return Err(std::io::Error::last_os_error())}
        let mut watch=Self{fd:unsafe{OwnedFd::from_raw_fd(fd)},config,data,watches:Default::default()};
        watch.attach();Ok(watch)
    }
    fn attach(&mut self){
        const MASK:u32=libc::IN_CLOSE_WRITE|libc::IN_MOVED_TO|libc::IN_MOVED_FROM|libc::IN_CREATE|
            libc::IN_DELETE|libc::IN_DELETE_SELF|libc::IN_MOVE_SELF|libc::IN_ATTRIB|libc::IN_ONLYDIR;
        let fd=self.fd.as_raw_fd();
        let mut add=|path:&Path,area|{
            let Ok(name)=std::ffi::CString::new(path.as_os_str().as_bytes())else{return};
            let wd=unsafe{libc::inotify_add_watch(fd,name.as_ptr(),MASK)};
            if wd>=0{self.watches.insert(wd,area);}
        };
        if let Some(dir)=&self.config{
            add(dir,WatchArea::Config);
            add(&dir.join("gtk-3.0"),WatchArea::Gtk);
            add(&dir.join("gtk-4.0"),WatchArea::Gtk);
        }
        for dir in &self.data{
            add(dir,WatchArea::Data);
            add(&dir.join("color-schemes"),WatchArea::Scheme);
        }
    }
    fn drain(&mut self)->std::io::Result<bool>{
        let mut relevant=false;
        let mut bytes=[0u8;8192];
        let header=std::mem::size_of::<libc::inotify_event>();
        loop{
            let n=unsafe{libc::read(self.fd.as_raw_fd(),bytes.as_mut_ptr().cast(),bytes.len())};
            if n<0 {
                let err=std::io::Error::last_os_error();
                if err.kind()==std::io::ErrorKind::WouldBlock{break}
                if err.kind()==std::io::ErrorKind::Interrupted{continue}
                return Err(err)
            }
            if n==0{break}
            let n=n as usize;
            let mut offset=0;
            while offset+header<=n{
                let event=unsafe{std::ptr::read_unaligned(bytes.as_ptr().add(offset).cast::<libc::inotify_event>())};
                let end=offset+header+event.len as usize;
                if end>n{break}
                let raw=&bytes[offset+header..end];
                let name=&raw[..raw.iter().position(|&b|b==0).unwrap_or(raw.len())];
                if event.mask&(libc::IN_Q_OVERFLOW|libc::IN_DELETE_SELF|libc::IN_MOVE_SELF|libc::IN_IGNORED)!=0 {
                    relevant=true;
                    if event.mask&libc::IN_IGNORED!=0{self.watches.remove(&event.wd);}
                    else if event.mask&libc::IN_MOVE_SELF!=0{
                        // The renamed directory may remain alive elsewhere;
                        // stop watching that old inode before attaching the new path.
                        self.watches.remove(&event.wd);
                        unsafe{libc::inotify_rm_watch(self.fd.as_raw_fd(),event.wd);}
                    }
                }else if let Some(area)=self.watches.get(&event.wd){
                    relevant|=match area{
                        WatchArea::Config=>matches!(name,b"kdeglobals"|b"gtk-3.0"|b"gtk-4.0"),
                        WatchArea::Gtk=>name==b"settings.ini",
                        WatchArea::Data=>name==b"color-schemes",
                        WatchArea::Scheme=>name.ends_with(b".colors"),
                    };
                }
                offset=end;
            }
        }
        if relevant{self.attach()}
        Ok(relevant)
    }
    pub fn refresh(&mut self)->std::io::Result<bool>{
        if !self.drain()?{return Ok(false)}
        Ok(store().update(load(self.config.as_deref(),&self.data)))
    }
}

#[test]
fn watcher_ignores_unrelated_writes_and_sees_atomic_replacement(){
    let root=tempfile::tempdir().unwrap();
    let config=root.path().join("config");std::fs::create_dir(&config).unwrap();
    let file=config.join("kdeglobals");
    std::fs::write(&file,"[Colors:Window]\nBackgroundNormal=11,22,33\n").unwrap();
    let mut watch=ThemeWatch::with_paths(Some(config.clone()),vec![]).unwrap();
    assert!(!watch.drain().unwrap());
    std::fs::write(config.join("unrelated"),"other settings").unwrap();
    assert!(!watch.drain().unwrap());
    let replacement=config.join("new");std::fs::write(&replacement,"[Colors:Window]\nBackgroundNormal=220,221,222\n").unwrap();
    std::fs::rename(&replacement,&file).unwrap();
    assert!(watch.drain().unwrap());
    assert_eq!(load(Some(&config),&[]).window,rgb(220,221,222));
    assert!(!watch.drain().unwrap());
    std::fs::create_dir(config.join("gtk-3.0")).unwrap();
    assert!(watch.drain().unwrap());
    std::fs::write(config.join("gtk-3.0/settings.ini"),"[Settings]\ngtk-theme-name=BreezeDark\n").unwrap();
    assert!(watch.drain().unwrap());
}
