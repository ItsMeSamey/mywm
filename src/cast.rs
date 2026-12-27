//! Monitor and single-window portal. Only the desktop portal can request a source.
//! Normal unambiguous requests may start automatically; new Special-bank
//! requests always need an explicit compositor picker selection.
use mywm::policy::WorkspaceBank;
use smithay::utils::{Physical, Size};
use std::{
    collections::HashMap,
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use zbus::{
    Connection,
    message::Header,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

type Options = HashMap<String, OwnedValue>;
type Reply = (u32, Options);
type Path = OwnedObjectPath;
type Answer = Option<(u32, i32, i32, u32)>;
#[derive(Clone, Default)]
pub struct Portal(
    Arc<Mutex<Option<Prompt>>>,
    Arc<CloseWake>,
    Arc<AtomicU32>,
);
fn bank_slot(bank: WorkspaceBank) -> usize {
    match bank {
        WorkspaceBank::Normal => 0,
        WorkspaceBank::Special => 1,
    }
}
fn capture_admitted(
    current: Option<WorkspaceBank>,
    pixel_bank: Option<WorkspaceBank>,
    source: WorkspaceBank,
    blocked: bool,
    waiting: bool,
    closed: bool,
) -> bool {
    !blocked && !waiting && !closed && current == Some(source) && pixel_bank == Some(source)
}
#[derive(Clone,Copy,PartialEq,Eq)]
enum StartIntent { Automatic, Picker }
/// The portal authenticates the broker, not a particular caller window's
/// workspace. Never treat its optional parent string or app ID as bank
/// provenance. A new Special request needs a locally selected source even
/// if only one monitor or window is available.
fn start_waiting(bank:Option<WorkspaceBank>, intent:StartIntent, choices:usize)->Option<bool>{
    if choices==0{return None;}
    match (bank?,intent){
        (WorkspaceBank::Special,StartIntent::Automatic)=>None,
        (WorkspaceBank::Special,StartIntent::Picker)=>Some(false),
        (WorkspaceBank::Normal,_)=>Some(choices>1),
    }
}
fn switch_slots<T>(
    active: &mut Option<T>,
    parked: &mut [Option<T>; 2],
    old: Option<WorkspaceBank>,
    new: Option<WorkspaceBank>,
    can_park: impl Fn(&T, WorkspaceBank) -> bool,
    mut retire: impl FnMut(T),
) {
    if let Some(value) = active.take() {
        if let Some(bank) = old.filter(|bank| new.is_some() && can_park(&value, *bank)) {
            if let Some(displaced) = parked[bank_slot(bank)].replace(value) {
                retire(displaced);
            }
        } else {
            retire(value);
        }
    }
    if let Some(bank) = new {
        *active = parked[bank_slot(bank)].take();
    } else {
        for slot in parked {
            if let Some(value) = slot.take() {
                retire(value);
            }
        }
    }
}

// The close flag belongs to one broker session. Publish its terminal state
// before waking the event loop, and coalesce repeated Close calls. The
// compositor-side dirty bit lets ordinary frames avoid the queue mutex.
#[derive(Default)]
struct CloseWake {
    signal: std::sync::OnceLock<smithay::reexports::calloop::LoopSignal>,
    pending: AtomicBool,
}
fn close_once(closed: &AtomicBool, notify: impl FnOnce()) -> bool {
    if closed.swap(true, Ordering::AcqRel) {
        return false;
    }
    notify();
    true
}
impl CloseWake {
    fn wake(&self) {
        if let Some(signal) = self.signal.get() {
            signal.wakeup();
        }
    }
    fn close(&self, closed: &AtomicBool) {
        close_once(closed, || {
            self.pending.store(true, Ordering::Release);
            self.wake();
        });
    }
    fn take_pending(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
}
fn take_matching<T>(slot: &mut Option<T>, matches: impl FnOnce(&T) -> bool) -> Option<T> {
    if slot.as_ref().is_some_and(matches) {
        slot.take()
    } else {
        None
    }
}
fn take_window_owners<T>(
    active: &mut Option<T>,
    parked: &mut [Option<T>; 2],
    owns_window: impl Fn(&T) -> bool,
) -> (Option<T>, [Option<T>; 2]) {
    (
        take_matching(active, &owns_window),
        std::array::from_fn(|bank| take_matching(&mut parked[bank], &owns_window)),
    )
}

impl Portal {
    fn bank(&self) -> Option<WorkspaceBank> {
        match self.2.load(Ordering::Acquire) {
            0 => Some(WorkspaceBank::Normal),
            1 => Some(WorkspaceBank::Special),
            _ => None,
        }
    }
    fn bind_bank(&self, bank: Option<WorkspaceBank>) {
        self.2.store(
            bank.map_or(u32::MAX, |b| bank_slot(b) as u32),
            Ordering::Release,
        );
    }
    pub fn set_wakeup(&self, signal: smithay::reexports::calloop::LoopSignal) {
        let _ = self.1.signal.set(signal);
    }
    pub fn has_pending(&self) -> bool {
        self.0.try_lock().map_or(true, |p| p.is_some())
    }
    fn wake(&self) {
        self.1.wake();
    }
}
struct Prompt {
    bank: WorkspaceBank,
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
    bank: WorkspaceBank,
    app: String,
    owner: String,
    path: Path,
    closed: Arc<AtomicBool>,
    close_wake: Arc<CloseWake>,
    selected: AtomicU32,
    started: AtomicBool,
}
struct Request {
    closed: Arc<AtomicBool>,
    close_wake: Arc<CloseWake>,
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
            self.close_wake.close(&self.closed);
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
            self.close_wake.close(&self.closed);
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
        let Some(request_bank) = self.bank() else {
            return (2, Options::new());
        };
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
        if self.bank() != Some(request_bank) {
            return (2, Options::new());
        }
        let s = Session {
            bank: request_bank,
            app,
            owner: name.to_string(),
            path: session.clone(),
            closed: Default::default(),
            close_wake: self.1.clone(),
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
            || Some(s.bank) != self.bank()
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
        let (closed, owner, types, bank) = {
            let s = iface.get().await;
            if !owns(&h, &s.owner)
                || s.app != app
                || Some(s.bank) != self.bank()
                || s.selected.load(Ordering::Acquire) == 0
                || s.started.swap(true, Ordering::AcqRel)
            {
                return (2, Options::new());
            }
            (
                s.closed.clone(),
                s.owner.clone(),
                s.selected.load(Ordering::Acquire),
                s.bank,
            )
        };
        if !bus
            .object_server()
            .at(
                handle.clone(),
                Request {
                    closed: closed.clone(),
                    close_wake: self.1.clone(),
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
            // Close may have been serviced before this Start could enqueue.
            // Never publish a closed request after its terminal wake ran.
            if q.is_none() && self.bank() == Some(bank) && !closed.load(Ordering::Acquire) {
                *q = Some(Prompt {
                    bank,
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
        let close_wake = self.1.clone();
        mywm::worker::spawn(move || {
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
                    close_wake.close(&guard);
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
    bank: WorkspaceBank,
    blocked: bool,
    source: Source,
    stream: Stream,
    size: Size<i32, Physical>,
    prompt: Prompt,
    started: Instant,
    ready: bool,
    last: Instant,
    dirty: bool,
}
pub struct Share {
    pub portal: Portal,
    active: Option<Active>,
    bank: Option<WorkspaceBank>,
    admitted: bool,
    fresh_needed: bool,
    next_parked_check: Option<Instant>,
    parked: [Option<Active>; 2],
    pub pressed: bool,
    choices: Vec<(String, Option<Window>)>,
    index: usize,
    request: Option<Instant>,
    pub texture: Option<smithay::backend::renderer::gles::GlesTexture>,
}
impl Default for Share {
    fn default() -> Self {
        Self {
            portal: Portal::default(),
            active: None,
            bank: Some(WorkspaceBank::Normal),
            admitted: true,
            fresh_needed: false,
            next_parked_check: None,
            parked: [None, None],
            pressed: false,
            choices: Vec::new(),
            index: 0,
            request: None,
            texture: None,
        }
    }
}
impl Share {
    pub fn bank(&self) -> Option<WorkspaceBank> {
        self.bank
    }
    // Frozen streams leave their last delivered buffer with PipeWire/the
    // recipient, without holding workspace surfaces or an RGBA cache.
    pub fn captured_workspace(&self) -> Option<usize> {
        None
    }
    pub fn any_active(&self) -> bool {
        self.active.is_some() || self.parked.iter().any(Option::is_some)
    }
    pub fn has_parked(&self) -> bool {
        self.parked.iter().any(Option::is_some) || self.active.as_ref().is_some_and(|a| a.blocked)
    }
    pub fn parked_deadline(&self) -> Option<Instant> {
        self.has_parked()
            .then(|| self.next_parked_check.unwrap_or_else(Instant::now))
    }
    pub fn live_active(&self) -> bool {
        self.active.as_ref().is_some_and(|a| !a.blocked)
    }
    pub fn display_active(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| !a.blocked && matches!(a.source, Source::Display))
    }
    pub fn update_window_bank(&mut self, bank: Option<WorkspaceBank>) {
        if let Some(a) = self
            .active
            .as_mut()
            .filter(|a| matches!(a.source, Source::Window(_)))
        {
            let blocked = Some(a.bank) != bank;
            if a.blocked != blocked {
                a.blocked = blocked;
                a.dirty = true;
                self.next_parked_check = None;
                self.texture = None;
            }
        }
    }
    pub fn take_fresh_needed(&mut self) -> bool {
        std::mem::take(&mut self.fresh_needed)
    }
    pub fn suspend(&mut self) {
        self.admitted = false;
        self.portal.bind_bank(None);
        self.stop_all();
    }
    pub fn resume_admission(&mut self) {
        if !self.admitted {
            self.admitted = true;
            self.portal.bind_bank(self.bank);
        }
    }
    pub fn update_display_safe(&mut self, safe: bool) {
        if let Some(a) = self
            .active
            .as_mut()
            .filter(|a| matches!(a.source, Source::Display))
        {
            let blocked = !safe;
            if a.blocked != blocked {
                a.blocked = blocked;
                a.dirty = true;
                self.next_parked_check = None;
                if safe {
                    self.fresh_needed = true;
                }
            }
        }
    }
    pub fn set_bank(&mut self, bank: Option<WorkspaceBank>) {
        if self.bank == bank {
            return;
        }
        self.fresh_needed = true;
        self.next_parked_check = None;
        self.portal
            .bind_bank(if self.admitted { bank } else { None });
        {
            let mut q = self.portal.0.lock().unwrap();
            if q.as_ref().is_some_and(|p| Some(p.bank) != bank) {
                q.take().unwrap().cancel();
            }
        }
        self.choices.clear();
        self.request = None;
        self.index = 0;
        // A picker may have consumed a pointer press before this switch.
        // Preserve the release debt so it cannot leak to the destination bank.
        self.texture = None;
        switch_slots(
            &mut self.active,
            &mut self.parked,
            self.bank,
            bank,
            |a, old| a.bank == old && !matches!(a.source, Source::Waiting),
            Self::retire_active,
        );
        self.bank = bank;
        if let Some(a) = self.active.as_mut() {
            a.dirty = true;
        }
    }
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
        let Some(p) = q.as_ref().filter(|p| Some(p.bank) == self.bank) else {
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
                .push(("Current workspace bank display".into(), None));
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
            self.approve(size, scale,StartIntent::Automatic);
        }
    }
    pub fn cycle(&mut self, next: bool) {
        let pages = self.choices.len().div_ceil(5);
        if pages > 0 {
            self.index = ((self.index / 5 + if next { 1 } else { pages - 1 }) % pages) * 5;
        }
    }
    pub fn validate_choices(&mut self, allowed: impl Fn(&Window) -> bool) {
        if !self
            .choices
            .iter()
            .filter_map(|(_, w)| w.as_ref())
            .any(|w| !allowed(w))
        {
            return;
        }
        // Never shift stale rows underneath a user's pointer. Cancel only
        // the pending picker, not an already-established capture stream.
        if self.pending().is_some() {
            self.retire();
        }
        {
            let mut q = self.portal.0.lock().unwrap();
            if q.as_ref()
                .is_some_and(|p| Some(p.bank) == self.bank && Some(p.since) == self.request)
            {
                q.take().unwrap().cancel();
            }
        }
        self.choices.clear();
        self.request = None;
        self.index = 0;
    }
    pub fn pick(&mut self, row: usize, size: Size<i32, Physical>, scale: f64) {
        let index = self.index / 5 * 5 + row;
        if row < 5 && index < self.choices.len() {
            self.index = index;
            self.approve(size, scale,StartIntent::Picker);
        }
    }
    pub fn window(&self) -> Option<&Window> {
        if self.active.as_ref()?.blocked {
            return None;
        }
        self.source_window()
    }
    pub fn source_window(&self) -> Option<&Window> {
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
            .or_else(|| {
                q.as_ref()
                    .filter(|p| !self.active() && Some(p.bank) == self.bank)
            })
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
        {
            let mut q = self.portal.0.lock().unwrap();
            if q.as_ref().is_some_and(|p| Some(p.bank) == self.bank) {
                q.take().unwrap().cancel();
            }
        }
        self.retire();
    }
    fn clear_request_if_owned(&mut self, since: Instant) {
        if self.request == Some(since) {
            self.choices.clear();
            self.request = None;
            self.index = 0;
        }
    }
    /// Broker closure is non-render maintenance, even if KMS is stalled.
    /// Only an exact closed owner is removed; a newer queued Start remains
    /// intact. Return whether an optional capture texture owner was dropped,
    /// so ordinary renderer cleanup can retire it after safe scanout gates.
    pub fn retire_closed(&mut self) -> bool {
        if !self.portal.1.take_pending() {
            return false;
        }
        let pending = {
            let mut q = self.portal.0.lock().unwrap();
            take_matching(&mut *q, |p| p.closed.load(Ordering::Acquire))
        };
        if let Some(p) = pending {
            self.clear_request_if_owned(p.since);
            p.cancel();
        }
        let mut texture_retired = false;
        if let Some(a) = take_matching(&mut self.active, |a| a.prompt.closed.load(Ordering::Acquire)) {
            self.clear_request_if_owned(a.prompt.since);
            texture_retired = self.texture.take().is_some();
            Self::retire_active(a);
        }
        for slot in &mut self.parked {
            if let Some(a) = take_matching(slot, |a| a.prompt.closed.load(Ordering::Acquire)) {
                Self::retire_active(a);
            }
        }
        texture_retired
    }
    /// An XDG role destruction or null root attachment ends the exact
    /// window source independently of renderer progress. Workspace hiding
    /// alone must not terminate either bank's established stream.
    pub(crate) fn retire_window_source(&mut self, window: &Window) -> bool {
        let (active, parked) = take_window_owners(&mut self.active, &mut self.parked, |a| {
            matches!(&a.source, Source::Window(owner) if owner == window)
        });
        let had_texture = self.texture.is_some();
        if let Some(a) = active {
            self.clear_request_if_owned(a.prompt.since);
            self.texture = None;
            Self::retire_active(a);
        }
        for a in parked.into_iter().flatten() {
            Self::retire_active(a);
        }
        // Preserve the existing picker rule: a vanished row may not shift
        // another source under the pointer. Only its matching request is
        // canceled; a later queued request stays intact.
        self.validate_choices(|owner| owner != window);
        had_texture && self.texture.is_none()
    }
    pub fn stop_all(&mut self) {
        self.stop();
        if let Some(p) = self.portal.0.lock().unwrap().take() {
            p.cancel();
        }
        for parked in &mut self.parked {
            if let Some(a) = parked.take() {
                Self::retire_active(a);
            }
        }
    }
    fn retire(&mut self) {
        self.texture = None;
        if let Some(a) = self.active.take() {
            Self::retire_active(a);
        }
    }
    fn retire_active(a: Active) {
        let p = a.prompt;
        if !p.closed.swap(true, Ordering::AcqRel) {
            mywm::worker::spawn(move || {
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
    fn approve(&mut self, size: Size<i32, Physical>, scale: f64,intent:StartIntent) {
        // Automatic render-loop admission can never consume the Special
        // picker or select an existing waiting stream. A bank switch
        // retains established sessions and is not a new approval.
        if let Some(a) = &mut self.active {
            if intent!=StartIntent::Picker{return;}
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
        let Some(waiting)=start_waiting(self.bank,intent,self.choices.len()) else{return;};
        let prompt = {
            let mut q = self.portal.0.lock().unwrap();
            if !q.as_ref().is_some_and(|p| Some(p.bank) == self.bank) {
                return;
            }
            q.take().unwrap()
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
        // Normal multi-source auto-start keeps its existing blank preview
        // negotiation. On Special, explicit choice precedes stream creation
        // and determines the actual window/monitor canvas immediately.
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
            bank: prompt.bank,
            blocked: false,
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
                (Some(p.bank) == self.bank
                    && self.active()
                    && p.since.elapsed() > Duration::from_secs(2))
                    || p.closed.load(Ordering::Acquire)
                    || p.since.elapsed() > Duration::from_secs(45)
            }) {
                q.take().unwrap().cancel();
            }
        }
        let Some(a) = &mut self.active else {
            return false;
        };
        if a.blocked {
            return false;
        }
        if Some(a.bank) != self.bank
            || a.prompt.closed.load(Ordering::Acquire)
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
    pub fn send(&mut self, pixels: Vec<u8>, bank: Option<WorkspaceBank>) {
        if let Some(a) = &mut self.active {
            if capture_admitted(
                self.bank,
                bank,
                a.bank,
                a.blocked,
                matches!(a.source, Source::Waiting),
                a.prompt.closed.load(Ordering::Acquire),
            ) && pixels.len() == a.size.w as usize * a.size.h as usize * 4
            {
                unsafe { cast_push(a.stream.0.as_ptr(), pixels.as_ptr(), pixels.len()) }
            }
        }
    }
    // No renderer or output buffer is reachable from this loop. A hidden
    // bank submits no producer frames; the consumer holds its previous frame.
    pub fn tick_parked(&mut self) {
        if !self.has_parked() {
            self.next_parked_check = None;
            return;
        }
        let now = Instant::now();
        if self
            .next_parked_check
            .is_some_and(|deadline| deadline > now)
        {
            return;
        }
        self.next_parked_check = Some(now + Duration::from_secs(1));
        if self.active.as_ref().is_some_and(|a| a.blocked) {
            Self::tick_frozen(&mut self.active);
        }
        for parked in &mut self.parked {
            Self::tick_frozen(parked);
        }
    }
    fn tick_frozen(slot: &mut Option<Active>) {
        let Some(a) = slot.as_mut() else {
            return;
        };
        let mut node = u32::MAX;
        let status = unsafe { cast_status(a.stream.0.as_ptr(), &mut node) };
        let dead = match &a.source {
            Source::Window(w) => {
                w.toplevel().is_none_or(|t| !t.alive()) || w.geometry().size.is_empty()
            }
            _ => false,
        };
        let mut retire = dead
            || a.prompt.closed.load(Ordering::Acquire)
            || status < 0
            || (!a.ready && a.started.elapsed() > Duration::from_secs(5));
        if !retire && !a.ready && node != u32::MAX {
            a.ready = true;
            retire = a
                .prompt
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
                .is_err();
        }
        if retire {
            Self::retire_active(slot.take().unwrap());
            return;
        }
        // Do not dequeue/push a producer buffer from a hidden or blocked
        // bank. Consumers retain their last safe frame (or no frame before
        // the first capture). This also avoids a separate RGBA cache.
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
    fn new_special_monitor_or_window_needs_picker_before_first_frame() {
        use WorkspaceBank::{Normal,Special};
        use StartIntent::{Automatic,Picker};
        assert_eq!(start_waiting(Some(Normal),Automatic,1),Some(false));
        assert_eq!(start_waiting(Some(Normal),Automatic,3),Some(true));
        for choices in [1,2,20]{
            // Even a single monitor-only request may not have originated
            // from a window in this bank. No stream may be created yet.
            assert_eq!(start_waiting(Some(Special),Automatic,choices),None);
            assert_eq!(start_waiting(Some(Special),Picker,choices),Some(false));
        }
        assert_eq!(start_waiting(None,Picker,1),None);
        assert_eq!(start_waiting(Some(Special),Picker,0),None);
        // A parked, previously established Normal stream stays bound to
        // its bank independently of any fresh Special picker approval.
        assert!(!capture_admitted(Some(Special),Some(Special),Normal,false,false,false));
        assert!(capture_admitted(Some(Normal),Some(Normal),Normal,false,false,false));
    }
    #[test]
    fn exact_close_wakeup_once_and_preserve_newer_pending_owner() {
        use std::cell::Cell;
        let closed = AtomicBool::new(false);
        let notifications = Cell::new(0);
        assert!(close_once(&closed, || {
            assert!(closed.load(Ordering::Acquire));
            notifications.set(notifications.get() + 1);
        }));
        assert!(!close_once(&closed, || panic!("duplicate terminal wake")));
        assert_eq!(notifications.get(), 1);

        let wake = CloseWake::default();
        let active_flag = AtomicBool::new(false);
        let parked_flag = AtomicBool::new(false);
        wake.close(&active_flag);
        assert!(wake.take_pending());
        wake.close(&active_flag);
        assert!(!wake.take_pending());
        wake.close(&parked_flag);
        assert!(wake.take_pending());
        assert!(!wake.take_pending());

        let mut active = Some((1, &active_flag));
        let mut parked = [Some((2, &parked_flag)), None];
        let fresh = AtomicBool::new(false);
        let mut pending = Some((3, &fresh));
        assert_eq!(take_matching(&mut active, |x| x.1.load(Ordering::Acquire)).unwrap().0, 1);
        assert_eq!(take_matching(&mut parked[0], |x| x.1.load(Ordering::Acquire)).unwrap().0, 2);
        assert!(take_matching(&mut parked[1], |x| x.1.load(Ordering::Acquire)).is_none());
        assert!(take_matching(&mut pending, |x| x.1.load(Ordering::Acquire)).is_none());
        assert_eq!(pending.as_ref().unwrap().0, 3);
        wake.close(&fresh);
        assert!(wake.take_pending());
        assert_eq!(take_matching(&mut pending, |x| x.1.load(Ordering::Acquire)).unwrap().0, 3);

        let mut share = Share::default(); // no stream or broker allocation
        let old = Instant::now();
        let newer = old + Duration::from_millis(1);
        share.request = Some(newer);
        share.choices.push(("new picker".into(), None));
        share.clear_request_if_owned(old);
        assert_eq!(share.request, Some(newer));
        assert_eq!(share.choices.len(), 1);
        share.clear_request_if_owned(newer);
        assert_eq!(share.request, None);
        assert!(share.choices.is_empty());
    }
    #[test]
    fn window_source_retirement_matches_active_and_parked_without_cross_retirement() {
        #[derive(Debug, PartialEq, Eq)]
        enum TestSource { Window(u32), Display }
        use TestSource::*;
        // A window explicitly moved between banks could be the source of
        // two established sessions. Both exact owners end on protocol unmap.
        let mut active = Some(Window(7));
        let mut parked = [Some(Display), Some(Window(7))];
        let (ended_active, ended_parked) =
            take_window_owners(&mut active, &mut parked, |s| s == &Window(7));
        assert_eq!(ended_active, Some(Window(7)));
        assert_eq!(ended_parked, [None, Some(Window(7))]);
        assert_eq!(active, None);
        assert_eq!(parked, [Some(Display), None]);

        // Parked-only retirement cannot remove a different active source
        // (and the caller therefore retains that source's active texture).
        active = Some(Window(9));
        parked = [Some(Window(7)), Some(Display)];
        let (ended_active, ended_parked) =
            take_window_owners(&mut active, &mut parked, |s| s == &Window(7));
        assert_eq!(ended_active, None);
        assert_eq!(ended_parked, [Some(Window(7)), None]);
        assert_eq!(active, Some(Window(9)));
        assert_eq!(parked, [None, Some(Display)]);
        let (ended_active, ended_parked) =
            take_window_owners(&mut active, &mut parked, |s| s == &Window(7));
        assert_eq!(ended_active, None);
        assert_eq!(ended_parked, [None, None]);
    }
    #[test]
    fn retired_window_owner_cannot_clear_replacement_picker_or_resume_on_reattach() {
        let old = Instant::now();
        let newer = old + Duration::from_millis(1);
        let mut share = Share::default();
        share.request = Some(newer);
        share.choices.push(("replacement display".into(), None));

        let mut active = Some((7, old));
        let mut parked = [None, Some((8, newer))];
        let (ended_active, ended_parked) =
            take_window_owners(&mut active, &mut parked, |session| session.0 == 7);
        assert_eq!(ended_active, Some((7, old)));
        assert_eq!(ended_parked, [None, None]);
        if let Some((_, since)) = ended_active {
            share.clear_request_if_owned(since);
        }
        assert_eq!(share.request, Some(newer));
        assert_eq!(share.choices.len(), 1);
        assert_eq!(parked, [None, Some((8, newer))]);
        // Reuse of the same Window object on a later buffer attach cannot
        // resurrect an ended capture session.
        let (ended_active, ended_parked) =
            take_window_owners(&mut active, &mut parked, |session| session.0 == 7);
        assert_eq!(ended_active, None);
        assert_eq!(ended_parked, [None, None]);
        assert!(active.is_none());
        assert_eq!(share.request, Some(newer));
    }
    #[test]
    fn two_banks_keep_independent_sessions_and_fail_closed() {
        use WorkspaceBank::{Normal, Special};
        let mut active = Some((Normal, 11));
        let mut parked = [None, None];
        let mut retired = Vec::new();
        switch_slots(
            &mut active,
            &mut parked,
            Some(Normal),
            Some(Special),
            |v, b| v.0 == b,
            |v| retired.push(v),
        );
        assert_eq!(active, None);
        assert_eq!(parked[0], Some((Normal, 11)));
        active = Some((Special, 22));
        switch_slots(
            &mut active,
            &mut parked,
            Some(Special),
            Some(Normal),
            |v, b| v.0 == b,
            |v| retired.push(v),
        );
        assert_eq!(active, Some((Normal, 11)));
        assert_eq!(parked[1], Some((Special, 22)));
        switch_slots(
            &mut active,
            &mut parked,
            Some(Normal),
            Some(Special),
            |v, b| v.0 == b,
            |v| retired.push(v),
        );
        assert_eq!(active, Some((Special, 22)));
        assert!(retired.is_empty());
        switch_slots(
            &mut active,
            &mut parked,
            Some(Special),
            None,
            |v, b| v.0 == b,
            |v| retired.push(v),
        );
        assert_eq!(active, None);
        assert_eq!(parked, [None, None]);
        assert_eq!(retired.len(), 2);
    }
    #[test]
    fn no_cross_bank_or_overlay_frames() {
        use WorkspaceBank::{Normal, Special};
        assert!(capture_admitted(
            Some(Normal),
            Some(Normal),
            Normal,
            false,
            false,
            false
        ));
        assert!(!capture_admitted(
            Some(Special),
            Some(Special),
            Normal,
            false,
            false,
            false
        ));
        assert!(!capture_admitted(
            Some(Normal),
            Some(Special),
            Normal,
            false,
            false,
            false
        ));
        assert!(!capture_admitted(None, None, Normal, false, false, false));
        assert!(!capture_admitted(
            Some(Normal),
            Some(Normal),
            Normal,
            true,
            false,
            false
        ));
        assert!(!capture_admitted(
            Some(Normal),
            Some(Normal),
            Normal,
            false,
            true,
            false
        ));
        assert!(!capture_admitted(
            Some(Normal),
            Some(Normal),
            Normal,
            false,
            false,
            true
        ));
    }
    #[test]
    fn portal_bank_admission_follows_switch_and_lock() {
        use WorkspaceBank::{Normal, Special};
        let mut share = Share::default();
        let portal = share.portal.clone();
        assert_eq!(portal.bank(), Some(Normal));
        share.pressed = true;
        share.set_bank(Some(Special));
        assert!(
            share.pressed,
            "consumed pointer press must retain release debt"
        );
        assert_eq!(portal.bank(), Some(Special));
        assert!(share.take_fresh_needed());
        share.suspend();
        assert_eq!(portal.bank(), None);
        share.set_bank(Some(Normal));
        assert_eq!(portal.bank(), None);
        share.resume_admission();
        assert_eq!(portal.bank(), Some(Normal));
    }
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
        share.approve((3840, 2160).into(), 2.,StartIntent::Picker);
        assert!(!share.active());
        assert!(!share.tick((3840, 2160).into(), true));
        share.stop();
    }
}

#[cfg(test)]
#[path = "cast_acceptance_test.rs"]
mod acceptance;
