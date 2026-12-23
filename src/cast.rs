//! Monitor and single-window portal. Only the desktop portal can request a source.
//! Automatically start unambiguous requests. Multiple sources need a selection.
use smithay::utils::{Physical, Size};
use std::{
    collections::HashMap,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use zbus::{
    message::Header,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
    Connection,
};

type Options = HashMap<String, OwnedValue>;
type Reply = (u32, Options);
type Path = OwnedObjectPath;
type Answer = Option<(u32, i32, i32, u32)>;
#[derive(Clone, Default)]
pub struct Portal(Arc<Mutex<Option<Prompt>>>,Arc<std::sync::OnceLock<smithay::reexports::calloop::LoopSignal>>);
impl Portal{
    pub fn set_wakeup(&self,signal:smithay::reexports::calloop::LoopSignal){let _=self.1.set(signal);}
    pub fn has_pending(&self)->bool{self.0.try_lock().map_or(true,|p|p.is_some())}
    fn wake(&self){if let Some(signal)=self.1.get(){signal.wakeup();}}
}
struct Prompt {
    types: u32,
    app: String,
    path: Path,
    bus: Connection,
    closed: Arc<AtomicBool>,
    answer: async_channel::Sender<Answer>,
    since: Instant,
}
impl Prompt {
    fn cancel(&self) {
        self.closed.store(true, Ordering::Release);
        let _ = self.answer.try_send(None);
    }
}
struct Session {
    app: String,
    owner: String,
    path: Path,
    closed: Arc<AtomicBool>,
    selected: AtomicU32,
    started: AtomicBool,
}
struct Request {
    closed: Arc<AtomicBool>,
    owner: String,
}

fn owns(header: &Header<'_>, owner: &str) -> bool {
    header.sender().is_some_and(|s| s.as_str() == owner)
}
#[zbus::interface(name = "org.freedesktop.impl.portal.Session")]
impl Session {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
    async fn close(
        &self,
        #[zbus(header)] h: Header<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) {
        if owns(&h, &self.owner) {
            self.closed.store(true, Ordering::Release);
            let _ = server.remove::<Session, _>(self.path.clone()).await;
        }
    }
}
#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
    fn close(&self, #[zbus(header)] h: Header<'_>) {
        if owns(&h, &self.owner) {
            self.closed.store(true, Ordering::Release);
        }
    }
}
#[zbus::interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl Portal {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        2
    }
    async fn create_session(
        &self,
        _handle: Path,
        session: Path,
        app: String,
        _options: Options,
        #[zbus(connection)] bus: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Reply {
        let Ok(dbus) = zbus::fdo::DBusProxy::new(bus).await else {
            return (2, Options::new());
        };
        let Ok(name) = dbus
            .get_name_owner("org.freedesktop.portal.Desktop".try_into().unwrap())
            .await
        else {
            return (2, Options::new());
        };
        if !owns(&h, name.as_str())
            || !session
                .as_str()
                .starts_with("/org/freedesktop/portal/desktop/session/")
        {
            return (2, Options::new());
        }
        let s = Session {
            app,
            owner: name.to_string(),
            path: session.clone(),
            closed: Default::default(),
            selected: 0.into(),
            started: false.into(),
        };
        let ok = bus.object_server().at(session, s).await.unwrap_or(false);
        (if ok { 0 } else { 2 }, Options::new())
    }
    async fn select_sources(
        &self,
        _handle: Path,
        session: Path,
        app: String,
        options: Options,
        #[zbus(connection)] bus: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Reply {
        let Ok(iface) = bus.object_server().interface::<_, Session>(session).await else {
            return (2, Options::new());
        };
        let s = iface.get().await;
        let types = options
            .get("types")
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(1);
        if !owns(&h, &s.owner)
            || s.app != app
            || types & 3 == 0
            || s.started.load(Ordering::Acquire)
        {
            return (2, Options::new());
        }
        s.selected.store(types, Ordering::Release);
        (0, Options::new())
    }
    async fn start(
        &self,
        handle: Path,
        session: Path,
        app: String,
        _parent: String,
        _options: Options,
        #[zbus(connection)] bus: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Reply {
        let Ok(iface) = bus
            .object_server()
            .interface::<_, Session>(session.clone())
            .await
        else {
            return (2, Options::new());
        };
        let (closed, owner, types) = {
            let s = iface.get().await;
            if !owns(&h, &s.owner)
                || s.app != app
                || s.selected.load(Ordering::Acquire) == 0
                || s.started.swap(true, Ordering::AcqRel)
            {
                return (2, Options::new());
            }
            (
                s.closed.clone(),
                s.owner.clone(),
                s.selected.load(Ordering::Acquire),
            )
        };
        if !bus
            .object_server()
            .at(
                handle.clone(),
                Request {
                    closed: closed.clone(),
                    owner: owner.clone(),
                },
            )
            .await
            .unwrap_or(false)
        {
            return (2, Options::new());
        }
        let (answer, rx) = async_channel::bounded(1);
        {
            let mut q = self.0.lock().unwrap();
            if q.as_ref().is_some_and(|p| p.closed.load(Ordering::Acquire)) {
                q.take().unwrap().cancel();
            }
            if q.is_none() {
                *q = Some(Prompt {
                    types,
                    app,
                    path: session,
                    bus: bus.clone(),
                    closed,
                    answer: answer.clone(),
                    since: Instant::now(),
                });
            }
        }
        self.wake(); // publish before waking the compositor; no lock held
        drop(answer);
        let result = rx.recv().await.ok().flatten();
        let _ = bus.object_server().remove::<Request, _>(handle).await;
        let Some((node, w, h, kind)) = result else {
            return (1, Options::new());
        };
        // If the portal itself vanishes, it cannot send Session.Close.
        let guard = iface.get().await.closed.clone();
        let connection = bus.clone();
        std::thread::spawn(move || {
            let connection = zbus::blocking::Connection::from(connection);
            while !guard.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_secs(1));
                if guard.load(Ordering::Acquire) {
                    break;
                }
                let alive = zbus::blocking::fdo::DBusProxy::new(&connection)
                    .ok()
                    .and_then(|p| {
                        p.get_name_owner("org.freedesktop.portal.Desktop".try_into().unwrap())
                            .ok()
                    })
                    .is_some_and(|n| n.as_str() == owner);
                if !alive {
                    guard.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let props = Options::from([
            (
                "size".into(),
                OwnedValue::try_from(Value::from((w, h))).unwrap(),
            ),
            (
                "position".into(),
                OwnedValue::try_from(Value::from((0i32, 0i32))).unwrap(),
            ),
            ("source_type".into(), kind.into()),
        ]);
        let streams = OwnedValue::try_from(Value::from(vec![(node, props)])).unwrap();
        (0, Options::from([("streams".into(), streams)]))
    }
}

type Raw = std::ffi::c_void;
unsafe extern "C" {
    fn cast_create(w: u32, h: u32) -> *mut Raw;
    fn cast_status(stream: *mut Raw, node: *mut u32) -> i32;
    fn cast_push(stream: *mut Raw, pixels: *const u8, len: usize);
    fn cast_destroy(stream: *mut Raw);
}
struct Stream(NonNull<Raw>);
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { cast_destroy(self.0.as_ptr()) }
    }
}
use smithay::desktop::Window;
enum Source {
    Waiting,
    Display,
    Window(Window),
}
impl Source {
    fn selected(window: Option<Window>) -> Self {
        window.map_or(Self::Display, Self::Window)
    }
}
struct Active {
    source: Source,
    stream: Stream,
    size: Size<i32, Physical>,
    prompt: Prompt,
    started: Instant,
    ready: bool,
    last: Instant,
    dirty: bool,
}
#[derive(Default)]
pub struct Share {
    pub portal: Portal,
    active: Option<Active>,
    pub pressed: bool,
    choices: Vec<(String, Option<Window>)>,
    index: usize,
    request: Option<Instant>,
    pub texture: Option<smithay::backend::renderer::gles::GlesTexture>,
}
impl Share {
    pub fn choose(&mut self, windows: impl Iterator<Item = Window>) {
        // Browsers can close a preview and start capture in the same dispatch.
        // Retiring the previous node must not cancel the next portal request.
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.prompt.closed.load(Ordering::Acquire))
        {
            self.retire();
        }
        if self.pending().is_some() {
            return;
        }
        let q = self.portal.0.lock().unwrap();
        let Some(p) = q.as_ref() else {
            self.choices.clear();
            self.request = None;
            return;
        };
        if self.request == Some(p.since) {
            return;
        }
        self.request = Some(p.since);
        self.choices.clear();
        self.index = 0;
        if p.types & 1 != 0 {
            self.choices
                .push(("Entire display including notifications".into(), None));
        }
        if p.types & 2 != 0 {
            for w in windows.filter(|w| !w.geometry().size.is_empty()) {
                let Some(t) = w.toplevel() else { continue };
                let name = smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
                    let a = s
                        .data_map
                        .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()?
                        .lock()
                        .ok()?;
                    a.title
                        .clone()
                        .filter(|n| !n.is_empty())
                        .or_else(|| a.app_id.clone())
                })
                .unwrap_or_else(|| "Untitled".into());
                self.choices.push((
                    format!("Window · {}", name.replace(['\n', '\r'], " ")),
                    Some(w),
                ));
            }
        }
    }
    pub fn auto_start(&mut self, size: Size<i32, Physical>, scale: f64) {
        if !self.choices.is_empty() && !self.active() {
            self.approve(size, scale);
        }
    }
    pub fn cycle(&mut self, next: bool) {
        let pages = self.choices.len().div_ceil(5);
        if pages > 0 {
            self.index = ((self.index / 5 + if next { 1 } else { pages - 1 }) % pages) * 5;
        }
    }
    pub fn pick(&mut self, row: usize, size: Size<i32, Physical>, scale: f64) {
        let index = self.index / 5 * 5 + row;
        if row < 5 && index < self.choices.len() {
            self.index = index;
            self.approve(size, scale);
        }
    }
    pub fn window(&self) -> Option<&Window> {
        match &self.active.as_ref()?.source {
            Source::Window(w) => Some(w),
            _ => None,
        }
    }
    fn pending(&self) -> Option<&Prompt> {
        let a = self.active.as_ref()?;
        matches!(a.source, Source::Waiting).then_some(&a.prompt)
    }
    pub fn size(&self) -> Option<Size<i32, Physical>> {
        self.active.as_ref().map(|a| a.size)
    }
    pub fn prompt(&self) -> Option<String> {
        let q = self.portal.0.lock().unwrap();
        self.pending()
            .or_else(|| q.as_ref().filter(|_| !self.active()))
            .map(|p| {
                let app = if p.app.is_empty() {
                    "A desktop application"
                } else {
                    p.app.as_str()
                };
                let mut lines = vec![
                    app.replace(['\n', '\r'], " "),
                    format!(
                        "{} / {}",
                        self.index / 5 + 1,
                        self.choices.len().div_ceil(5).max(1)
                    ),
                ];
                lines.extend(
                    self.choices
                        .iter()
                        .skip(self.index / 5 * 5)
                        .take(5)
                        .map(|v| v.0.clone()),
                );
                lines.join("\n")
            })
    }
    pub fn active(&self) -> bool {
        self.active.is_some()
    }
    pub fn stop(&mut self) {
        self.choices.clear();
        self.request = None;
        if let Some(p) = self.portal.0.lock().unwrap().take() {
            p.cancel();
        }
        self.retire();
    }
    fn retire(&mut self) {
        self.texture = None;
        if let Some(a) = self.active.take() {
            let p = a.prompt;
            if !p.closed.swap(true, Ordering::AcqRel) {
                std::thread::spawn(move || {
                    let bus = zbus::blocking::Connection::from(p.bus);
                    let _ = bus.emit_signal(
                        None::<&str>,
                        p.path.as_str(),
                        "org.freedesktop.impl.portal.Session",
                        "Closed",
                        &(),
                    );
                    let _ = bus.object_server().remove::<Session, _>(p.path);
                });
            }
        }
    }
    pub fn approve(&mut self, size: Size<i32, Physical>, scale: f64) {
        if let Some(a) = &mut self.active {
            if matches!(a.source, Source::Waiting)
                && self.request == Some(a.prompt.since)
                && a.prompt.since.elapsed() >= Duration::from_millis(350)
            {
                if let Some((_, window)) = self.choices.get(self.index) {
                    a.source = Source::selected(window.clone());
                    a.dirty = true;
                    self.choices.clear();
                }
            }
            return;
        }
        let Some(prompt) = self.portal.0.lock().unwrap().take() else {
            return;
        };
        let Some((_, window)) = self
            .choices
            .get(self.index)
            .cloned()
            .filter(|_| self.request == Some(prompt.since))
        else {
            prompt.cancel();
            return;
        };
        // PipeWire negotiates a fixed size before the user chooses. Window
        // capture already fits the surface into this canvas with letterboxing.
        let waiting = self.choices.len() > 1;
        let size = window
            .as_ref()
            .filter(|_| !waiting)
            .map(|w| w.geometry().size.to_physical_precise_round(scale))
            .unwrap_or(size);
        if size.is_empty()
            || size.w > 16384
            || size.h > 16384
            || size.w as i64 * size.h as i64 > 33554432
            || prompt.closed.load(Ordering::Acquire)
        {
            prompt.cancel();
            return;
        }
        let Some(ptr) = NonNull::new(unsafe { cast_create(size.w as u32, size.h as u32) }) else {
            prompt.cancel();
            return;
        };
        self.active = Some(Active {
            source: if waiting {
                Source::Waiting
            } else {
                Source::selected(window)
            },
            stream: Stream(ptr),
            size,
            prompt,
            started: Instant::now(),
            ready: false,
            last: Instant::now(),
            dirty: true,
        });
    }
    pub fn tick(&mut self, size: Size<i32, Physical>, changed: bool) -> bool {
        {
            let mut q = self.portal.0.lock().unwrap();
            if q.as_ref().is_some_and(|p| {
                (self.active() && p.since.elapsed() > Duration::from_secs(2))
                    || p.closed.load(Ordering::Acquire)
                    || p.since.elapsed() > Duration::from_secs(45)
            }) {
                q.take().unwrap().cancel();
            }
        }
        let Some(a) = &mut self.active else {
            return false;
        };
        if a.prompt.closed.load(Ordering::Acquire)
            || (!matches!(a.source, Source::Window(_)) && a.size != size)
        {
            self.retire();
            return false;
        }
        let mut node = u32::MAX;
        let status = unsafe { cast_status(a.stream.0.as_ptr(), &mut node) };
        if status < 0 || (!a.ready && a.started.elapsed() > Duration::from_secs(5)) {
            self.retire();
            return false;
        }
        if !a.ready && node != u32::MAX {
            a.ready = true;
            if a.prompt
                .answer
                .try_send(Some((
                    node,
                    a.size.w,
                    a.size.h,
                    if matches!(a.source, Source::Display) {
                        1
                    } else {
                        2
                    },
                )))
                .is_err()
            {
                self.retire();
                return false;
            }
        }
        if matches!(a.source, Source::Waiting) {
            // Keep browser previews alive without ever requesting a readback.
            if status == 1 && (a.dirty || a.last.elapsed() >= Duration::from_millis(250)) {
                unsafe {
                    cast_push(
                        a.stream.0.as_ptr(),
                        std::ptr::null(),
                        a.size.w as usize * a.size.h as usize * 4,
                    )
                };
                a.last = Instant::now();
                a.dirty = false;
            }
            return false;
        }
        a.dirty |= changed;
        let interval = if a.dirty {
            Duration::from_micros(33_333)
        } else {
            Duration::from_secs(1)
        };
        if status == 1 && a.last.elapsed() >= interval {
            a.dirty = false;
            a.last = Instant::now();
            true
        } else {
            false
        }
    }
    pub fn send(&self, pixels: &[u8]) {
        if let Some(a) = &self.active {
            if !matches!(a.source, Source::Waiting)
                && !a.prompt.closed.load(Ordering::Acquire)
                && pixels.len() == a.size.w as usize * a.size.h as usize * 4
            {
                unsafe { cast_push(a.stream.0.as_ptr(), pixels.as_ptr(), pixels.len()) }
            }
        }
    }
}

pub fn origin(size: Size<i32, smithay::utils::Logical>) -> (f64, f64) {
    (
        ((size.w - 400) / 2).max(0) as f64,
        ((size.h - 360) / 2).max(0) as f64,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prompt_uses_output_coordinates() {
        assert_eq!(origin((1920, 1080).into()), (760., 360.));
    }
    #[test]
    fn cycles_only_offered_sources() {
        let mut share = Share::default();
        share.cycle(false);
        assert_eq!(share.index, 0);
        share.choices = vec![
            ("Monitor".into(), None),
            ("A".into(), None),
            ("B".into(), None),
        ];
        share.choices.extend((0..4).map(|i| (i.to_string(), None)));
        share.cycle(false);
        assert_eq!(share.index, 5);
        share.cycle(true);
        assert_eq!(share.index, 0);
    }
    #[test]
    fn no_prompt_means_no_stream() {
        let mut share = Share::default();
        share.approve((3840, 2160).into(), 2.);
        assert!(!share.active());
        assert!(!share.tick((3840, 2160).into(), true));
        share.stop();
    }
}
