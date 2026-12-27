use crate::{policy::Notifications, storage};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, mpsc, atomic::{AtomicU64, Ordering}},
    time::{Duration, SystemTime},
};
use zbus::{blocking::Connection, fdo, zvariant::OwnedValue};

// In-memory retention limits are not serialized. Track content generations
// separately from the UI revision so a limit-only change does not rewrite
// history, but a failed content save remains eligible for a later retry.
struct HistoryWriter {
    writer: storage::SnapshotWriter<(u64, Notifications)>,
    content: AtomicU64,
    saved: Arc<AtomicU64>,
}
impl HistoryWriter {
    fn start(pruned: bool, mut write: impl FnMut(&Notifications) -> std::io::Result<()> + Send + 'static) -> Self {
        let saved = Arc::new(AtomicU64::new(0));
        let durable = saved.clone();
        let writer = storage::SnapshotWriter::start(move || move |(generation, state): &(u64, Notifications)| {
            // The single worker may already have saved this generation
            // before a queued retry reaches it.
            if durable.load(Ordering::Acquire) != *generation {
                write(state)?;
                durable.store(*generation, Ordering::Release);
            }
            Ok(())
        });
        Self { writer, content: AtomicU64::new(u64::from(pruned)), saved }
    }
    // Every caller holds the state lock, so submitted generations and
    // their snapshots are strictly ordered, including expiry and DBus.
    fn submit(&self, state: &Notifications, changed: bool) {
        let generation = if changed {
            self.content.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            self.content.load(Ordering::Relaxed)
        };
        if generation != self.saved.load(Ordering::Acquire) {
            self.writer.submit_owned((generation, state.clone()));
        }
    }
}

#[derive(Clone)]
pub struct NotificationService {
    bus: Arc<std::sync::OnceLock<std::sync::Weak<Connection>>>,
    state: Arc<Mutex<Notifications>>,
    revision: Arc<std::sync::atomic::AtomicU64>,
    writer: Arc<HistoryWriter>,
    expiry_wake: Arc<OnceLock<mpsc::SyncSender<()>>>,
    compositor_wake: Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>,
}
impl NotificationService {
    pub fn new(path: PathBuf) -> std::io::Result<Self> {
        Self::load(path, None)
    }
    pub fn with_limit(path: PathBuf, limit: usize) -> std::io::Result<Self> {
        Self::load(path, Some(limit))
    }
    fn load(path: PathBuf, limit: Option<usize>) -> std::io::Result<Self> {
        let mut state: Notifications = storage::load(&path)?;
        // The configured limit is not part of the history file. Apply it
        // before pruning, so a larger configured history survives restart.
        state.limit = limit;
        let count = state.active.len() + state.history.len();
        state.prune();
        let pruned = state.active.len() + state.history.len() != count;
        let writer = Arc::new(HistoryWriter::start(pruned, move |n| storage::save(&path, n)));
        // Startup only needs to persist rows actually removed by the
        // configured limit or byte budget, not the in-memory limit itself.
        // Preserve the standalone constructor's existing lazy save behavior.
        if limit.is_some() && pruned {
            writer.submit(&state, false);
        }
        Ok(Self {
            bus: Default::default(),
            state: Arc::new(Mutex::new(state)),
            revision: Default::default(),
            expiry_wake: Default::default(),
            compositor_wake: Default::default(),
            writer,
        })
    }
    /// The callback only wakes the compositor; call it after publishing
    /// and releasing the notification state lock.
    pub fn set_wakeup(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.compositor_wake.set(Box::new(wake));
        if let Some(wake) = self.compositor_wake.get() { wake(); }
    }
    fn changed(&self, reschedule: bool) {
        if let Some(wake)=self.compositor_wake.get() { wake(); }
        if reschedule {
            if let Some(tx)=self.expiry_wake.get() {
                // A single pending wake is sufficient to observe every mutation.
                let _=tx.try_send(());
            }
        }
    }
    pub fn set_limit(&self, limit: usize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.limit == Some(limit) { return; }
        state.limit = Some(limit);
        let count = state.active.len() + state.history.len();
        state.prune();
        let pruned = state.active.len() + state.history.len() != count;
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.writer.submit(&state, pruned);
        drop(state);
        self.changed(true);
    }
    pub fn remove_history(&self, id: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let old_len=state.history.len();
        state.history.retain(|n| n.id != id);
        if state.history.len()==old_len { return; }
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.writer.submit(&state, true);
        drop(state);
        self.changed(true);
    }
    pub fn visible(
        &self,
        offset: usize,
        limit: usize,
        history: bool,
    ) -> (usize, Vec<(u64, String, String, bool)>) {
        self.search_visible(offset, limit, history, "")
    }
    pub fn search_visible(
        &self,
        offset: usize,
        limit: usize,
        history: bool,
        query: &str,
    ) -> (usize, Vec<(u64, String, String, bool)>) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let q = query.to_lowercase();
        let matches = |n: &crate::policy::Notice| {
            q.is_empty()
                || n.title.to_lowercase().contains(&q)
                || n.body.to_lowercase().contains(&q)
        };
        let total = state.active.iter().filter(|n| matches(n)).count()
            + if history {
                state.history.iter().filter(|n| matches(n)).count()
            } else {
                0
            };
        let rows = state
            .active
            .iter()
            .map(|n| (n, true))
            .chain(
                state
                    .history
                    .iter()
                    .rev()
                    .filter(|_| history)
                    .map(|n| (n, false)),
            )
            .filter(|(n, _)| matches(n))
            .skip(offset)
            .take(limit)
            .map(|(n, a)| (n.id, n.title.clone(), n.body.clone(), a))
            .collect();
        (total, rows)
    }
    pub fn post(&self, title: &str, body: &str) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = state.clone();
        next.push(title.into(), body.into());
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.writer.submit(&next, true);
        *state = next;
        drop(state);
        self.changed(true);
        Ok(())
    }
    pub fn image(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        let s = self.state.try_lock().ok()?;
        s.active
            .iter()
            .chain(&s.history)
            .find(|n| n.id == id)?
            .image
            .clone()
    }
    pub fn revision(&self) -> u64 {
        self.revision.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn active_count(&self) -> usize {
        self.try_active_count().unwrap_or(0)
    }
    pub fn try_active_count(&self)->Option<usize>{
        self.state.try_lock().ok().map(|s|s.active.len())
    }
    /// The render thread may outrank the notification worker. Never wait on
    /// its store mutex just to build optional active-popup presentation.
    pub fn try_active_rows(&self,limit:usize)->Option<(u64,Vec<(u64,String,String,Option<Arc<Vec<u8>>>)>)>{
        let state=self.state.try_lock().ok()?;
        Some((self.revision(),state.active.iter().take(limit).map(|n|(n.id,n.title.clone(),n.body.clone(),n.image.clone())).collect()))
    }
    pub fn visit_senders(&self,mut visit:impl FnMut(&str)){
        let Ok(state)=self.state.try_lock()else{return;};
        for n in &state.active{if !n.app.is_empty(){visit(&n.app);}}
    }
    pub fn senders(&self) -> Vec<String> {
        let Ok(state) = self.state.try_lock() else {
            return vec![];
        };
        state
            .active
            .iter()
            .filter(|n| !n.app.is_empty())
            .map(|n| n.app.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    pub fn snapshot(&self) -> Notifications {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn dismiss(&self, id: u64) -> std::io::Result<bool> {
        self.finish(id, false, 2, None, || None)
    }
    /// Only a live, explicitly clicked default action can obtain an activation capability.
    /// The compositor callback runs after the service state lock has been released.
    pub fn activate(&self, id: u64, activation: impl FnOnce() -> Option<String>) {
        let _ = self.finish(id, true, 2, None, activation);
    }
    fn signal(&self, id: u64, owner: Option<Arc<str>>, action: bool, token: Option<String>, reason: u32) {
        let (Some(bus), Some(owner)) = (self.bus.get().and_then(|b| b.upgrade()), owner) else {
            return;
        };
        crate::worker::spawn(move || {
            let path = "/org/freedesktop/Notifications";
            let iface = "org.freedesktop.Notifications";
            // Activation tokens are one-use transferable capabilities. Never broadcast them.
            // Preserve ordering on the same connection: token, action, then close.
            let destination = Some(owner.as_ref());
            if action {
                if let Some(token) = token {
                    let _ = bus.emit_signal(destination, path, iface, "ActivationToken", &(id as u32, token.as_str()));
                }
                let _ = bus.emit_signal(destination, path, iface, "ActionInvoked", &(id as u32, "default"));
            }
            let _ = bus.emit_signal(destination, path, iface, "NotificationClosed", &(id as u32, reason));
        });
    }
    fn finish(&self, id: u64, activate: bool, reason: u32, caller: Option<&str>,
              activation: impl FnOnce() -> Option<String>) -> std::io::Result<bool> {
        let mut state = self.state.lock().map_err(|_| std::io::Error::other("history unavailable"))?;
        let Some(notice) = state.active.iter().find(|n| n.id == id) else { return Ok(false) };
        let owner = notice.owner.clone();
        if caller.is_some_and(|sender| owner.as_deref() != Some(sender)) { return Ok(false) }
        let action = activate && notice.default_action && owner.is_some();
        if !state.dismiss(id) { return Ok(false) }
        self.revision.fetch_add(1, std::sync::atomic::Ordering::Release);
        self.writer.submit(&state, true);
        drop(state);
        self.changed(true);
        let token = if action { activation() } else { None };
        self.signal(id, owner, action, token, reason);
        Ok(true)
    }
    fn expire(&self, now: std::time::SystemTime) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<_> = state.active.iter()
            .filter(|n| n.expires.is_some_and(|t| t <= now))
            .map(|n| (n.id, n.owner.clone()))
            .collect();
        if !ids.is_empty() {
            for (id, owner) in ids {
                state.dismiss(id);
                self.signal(id, owner, false, None, 1);
            }
            self.revision.fetch_add(1, std::sync::atomic::Ordering::Release);
            self.writer.submit(&state, true);
            drop(state);
            self.changed(false);
        }
    }

    // Only explicit timeouts require a wake. Retain the old 250ms clock
    // recheck bound *while a timed notice exists* to handle wall-clock jumps,
    // but park indefinitely with only persistent notices or an empty store.
    fn next_expiry_wait(&self, now:SystemTime)->Option<Duration>{
        let state=self.state.lock().unwrap_or_else(|e|e.into_inner());
        state.active.iter().filter_map(|n|n.expires).min()
            .map(|t|t.duration_since(now).unwrap_or_default().min(Duration::from_millis(250)))
    }

    fn start_expiry_worker(&self)->std::io::Result<std::thread::JoinHandle<()>> {
        let (tx,rx)=mpsc::sync_channel(1);
        self.expiry_wake.set(tx).map_err(|_|std::io::Error::other("notification expiry worker already started"))?;
        let bus=self.bus.clone();
        let state=Arc::downgrade(&self.state);
        let writer=Arc::downgrade(&self.writer);
        let expiry=Arc::downgrade(&self.expiry_wake);
        let revision=self.revision.clone();
        let compositor_wake=self.compositor_wake.clone();
        crate::worker::spawn_named("mywm-notice-expiry", move || loop {
            let wait={
                let (Some(state),Some(writer),Some(expiry_wake))=(state.upgrade(),writer.upgrade(),expiry.upgrade()) else { break };
                let service=Self{bus:bus.clone(),state,writer,revision:revision.clone(),expiry_wake,compositor_wake:compositor_wake.clone()};
                service.expire(SystemTime::now());
                service.next_expiry_wait(SystemTime::now())
                // All strong state/writer/sender references drop before waiting.
            };
            match wait {
                Some(wait)=>match rx.recv_timeout(wait) {
                    Ok(())|Err(mpsc::RecvTimeoutError::Timeout)=>{},
                    Err(mpsc::RecvTimeoutError::Disconnected)=>break,
                },
                None=>if rx.recv().is_err(){break},
            }
        })
    }
    pub fn serve(self) -> zbus::Result<Arc<Connection>> {
        self.expire(std::time::SystemTime::now());
        let bus = self.bus.clone();
        self.start_expiry_worker()?;
        let connection = Arc::new(
            zbus::blocking::connection::Builder::session()?
                .name("org.freedesktop.Notifications")?
                .serve_at("/org/freedesktop/Notifications", self)?
                .build()?,
        );
        let _ = bus.set(Arc::downgrade(&connection));
        Ok(connection)
    }
    #[allow(clippy::too_many_arguments)]
    fn notify_owned(
        &self,
        owner: Arc<str>,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: std::collections::HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> fdo::Result<u32> {
        let image = notification_image(&app_icon, &hints)
            .or_else(|| {
                let desktop = hints
                    .get("desktop-entry")
                    .and_then(|v| <&str>::try_from(v).ok())
                    .unwrap_or(&app_name);
                if desktop.contains('/') || desktop.is_empty() {
                    return None;
                }
                notification_image(desktop, &Default::default())
                    .or_else(|| notification_image(&desktop.to_lowercase(), &Default::default()))
            })
            .map(Arc::new);
        let mut state = self
            .state
            .lock()
            .map_err(|_| fdo::Error::Failed("history unavailable".into()))?;
        let mut next = state.clone();
        let app = app_name
            .chars()
            .filter(|c| !c.is_control())
            .take(48)
            .collect();
        // New IDs always advance the persisted sequence. An owned
        // replacement keeps its ID and position, so only serialized
        // fields (not the live action or owner) can dirty its snapshot.
        let mut persisted_changed = true;
        let id = if let Some(n) = next
            .active
            .iter_mut()
            .find(|n| n.id == u64::from(replaces_id) && n.owner.as_deref() == Some(owner.as_ref()))
        {
            persisted_changed = n.app != app || n.image != image ||
                n.title != summary || n.body != body;
            n.app = app;
            n.image = image;
            n.title = summary;
            n.body = body;
            replaces_id
        } else {
            let id = u32::try_from(next.push(summary, body))
                .map_err(|_| fdo::Error::Failed("ID exhausted".into()))?;
            if let Some(n) = next.active.last_mut().filter(|n| n.id == u64::from(id)) {
                n.app = app;
                n.image = image;
            }
            id
        };
        if let Some(n) = next.active.iter_mut().find(|n| n.id == u64::from(id)) {
            n.owner = Some(owner);
            n.default_action = actions.chunks_exact(2).any(|pair| pair[0] == "default");
            // The default lifetime is until dismissal. Only explicit deadlines expire.
            let expires = (expire_timeout > 0).then(|| {
                std::time::SystemTime::now()
                    + std::time::Duration::from_millis(expire_timeout as u64)
            });
            persisted_changed |= n.expires != expires;
            n.expires = expires;
        }
        let count = next.active.len() + next.history.len();
        next.prune();
        persisted_changed |= next.active.len() + next.history.len() != count;
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.writer.submit(&next, persisted_changed);
        *state = next;
        drop(state);
        self.changed(true);
        Ok(id)
    }

}
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationService {
    fn get_capabilities(&self) -> Vec<&str> {
        vec!["actions", "body", "persistence", "icon-static"]
    }
    fn get_server_information(&self) -> (&str, &str, &str, &str) {
        ("mywm", "mywm", env!("CARGO_PKG_VERSION"), "1.2")
    }
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: std::collections::HashMap<String, OwnedValue>,
        expire_timeout: i32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<u32> {
        let owner = header.sender().ok_or_else(|| fdo::Error::AccessDenied("Missing notification sender".into()))?;
        self.notify_owned(Arc::from(owner.as_str()), app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout)
    }
    fn close_notification(&self, id: u32, #[zbus(header)] header: zbus::message::Header<'_>) {
        if let Some(owner) = header.sender() {
            let _ = self.finish(id.into(), false, 3, Some(owner.as_str()), || None);
        }
    }
    #[zbus(signal)]
    async fn activation_token(emitter: &zbus::object_server::SignalEmitter<'_>, id: u32, token: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn action_invoked(emitter: &zbus::object_server::SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn notification_closed(emitter: &zbus::object_server::SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

}

#[test]
fn notification_startup_only_persists_actual_pruning() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices");
    drop(NotificationService::with_limit(path.clone(), 10).unwrap());
    assert!(!path.exists(), "empty startup must not create a history file");

    // Model a saved history above the default count without repeatedly
    // pruning on construction. The persisted format is unchanged.
    let count = crate::policy::HISTORY_COUNT + 1;
    let rows: Vec<_> = (1..=count).map(|id| {
        serde_json::json!({"id":id,"title":"T","body":"B"})
    }).collect();
    storage::save(&path, &serde_json::json!({"next":count,"active":rows,"history":[]})).unwrap();
    let original = std::fs::File::open(&path).unwrap();
    let old_inode = original.metadata().unwrap().ino();
    let before = std::fs::read(&path).unwrap();

    let kept = NotificationService::with_limit(path.clone(), count).unwrap();
    assert_eq!(kept.snapshot().active.len(), count);
    drop(kept);
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), old_inode);
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let smaller = NotificationService::with_limit(path.clone(), count - 2).unwrap();
    assert_eq!(smaller.snapshot().active.first().unwrap().id, 3);
    drop(smaller); // The existing writer drains the actual changed snapshot.
    let saved: Notifications = storage::load(&path).unwrap();
    assert_eq!(saved.active.len(), count - 2);
    assert_eq!(saved.active.first().unwrap().id, 3);
    assert_ne!(std::fs::metadata(&path).unwrap().ino(), old_inode);
    // Keep the original open through the inode comparison to avoid reuse.
    drop(original);
}

#[test]
fn notification_limit_only_change_skips_clean_history_but_retries_failed_generation() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices");
    let mut original = Notifications::default();
    original.push("T".into(), "B".into());
    storage::save(&path, &original).unwrap();
    let before = std::fs::File::open(&path).unwrap();
    let old_inode = before.metadata().unwrap().ino();
    let bytes = std::fs::read(&path).unwrap();
    let service = NotificationService::with_limit(path.clone(), 10).unwrap();
    service.set_limit(20);
    service.set_limit(5);
    assert_eq!(service.snapshot().limit, Some(5));
    drop(service);
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), old_inode);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    drop(before);

    // A failed write is not considered durable. A subsequent limit-only
    // change retries it, while queued duplicate generations become no-ops.
    let (attempt, observed) = mpsc::channel();
    let (allow, gate) = mpsc::channel();
    let mut tries = 0;
    let writer = HistoryWriter::start(false, move |state| {
        tries += 1;
        attempt.send((tries, state.active.len())).unwrap();
        gate.recv_timeout(Duration::from_secs(2)).unwrap();
        if tries == 1 { Err(std::io::Error::other("fixture write failure")) } else { Ok(()) }
    });
    writer.submit(&original, false);
    assert!(observed.try_recv().is_err());
    writer.submit(&original, true);
    assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), (1, 1));
    allow.send(()).unwrap();
    writer.submit(&original, false);
    assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), (2, 1));
    writer.submit(&original, false);
    allow.send(()).unwrap();
    drop(writer);
    assert!(observed.try_recv().is_err(), "duplicate generation must not write after success");
}

#[test]
fn expiry_worker_parks_reschedules_and_wakes_after_publication(){
    let dir=tempfile::tempdir().unwrap();
    let service=NotificationService::new(dir.path().join("notices")).unwrap();
    let state=Arc::downgrade(&service.state);
    let (tx,rx)=mpsc::channel();
    service.set_wakeup(move||{
        let state=state.upgrade().unwrap();
        let count=state.lock().expect("wake after publication").active.len();
        let _=tx.send(count);
    });
    assert_eq!(rx.recv().unwrap(),0);
    let worker=service.start_expiry_worker().unwrap();
    assert_eq!(service.next_expiry_wait(SystemTime::now()),None);
    let post=|timeout:i32|service.notify_owned(Arc::from(":1.42"),"Test".into(),0,String::new(),"T".into(),"B".into(),vec![],Default::default(),timeout).unwrap();
    let persistent=post(0);
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(),1);
    assert_eq!(service.next_expiry_wait(SystemTime::now()),None);
    let later=post(10000);
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(),2);
    let soon=post(80);
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(),3);
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(),2);
    assert!(!service.snapshot().active.iter().any(|n|n.id==u64::from(soon)));
    assert!(service.dismiss(u64::from(later)).unwrap());
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(),1);
    assert_eq!(service.next_expiry_wait(SystemTime::now()),None);
    assert!(service.dismiss(u64::from(persistent)).unwrap());
    assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(),0);
    drop(service);
    let deadline=std::time::Instant::now()+Duration::from_secs(2);
    while !worker.is_finished() && std::time::Instant::now()<deadline {std::thread::sleep(Duration::from_millis(5));}
    assert!(worker.is_finished(),"last service drop must unblock worker");
    worker.join().unwrap();
}

#[test]
fn lock_senders_exclude_contents_and_closed_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notifications.json");
    let service = NotificationService::new(path.clone()).unwrap();
    let post = |id| {
        service
            .notify_owned(Arc::from(":1.42"),
                "Mail".into(),
                id,
                String::new(),
                "Private subject".into(),
                "Secret".into(),
                vec![],
                Default::default(),
                0,
            )
            .unwrap()
    };
    let id = post(0);
    assert_eq!(post(id), id);
    assert_eq!(service.active_count(), 1);
    drop(service);
    let service = NotificationService::new(path).unwrap();
    assert_eq!(service.senders(), ["Mail"]);
    assert!(service.dismiss(id.into()).unwrap());
    assert!(service.senders().is_empty());
}

type ImageData = (i32, i32, i32, bool, i32, i32, Vec<u8>);
fn inline_png((w, h, stride, alpha, bits, channels, data): ImageData) -> Option<Vec<u8>> {
    if !(1..=4096).contains(&w)
        || !(1..=4096).contains(&h)
        || bits != 8
        || channels != if alpha { 4 } else { 3 }
        || stride < w * channels
    {
        return None;
    }
    let row = (w * channels) as usize;
    let stride = stride as usize;
    if (h as usize - 1).checked_mul(stride)?.checked_add(row)? > data.len() {
        return None;
    }
    let mut bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bytes, w as u32, h as u32);
        enc.set_color(if alpha {
            png::ColorType::Rgba
        } else {
            png::ColorType::Rgb
        });
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().ok()?;
        let packed = data
            .chunks(stride)
            .take(h as usize)
            .flat_map(|r| r[..row].iter().copied())
            .collect::<Vec<_>>();
        writer.write_image_data(&packed).ok()?;
        writer.finish().ok()?;
    }
    Some(bytes)
}
fn notification_image(
    icon: &str,
    hints: &std::collections::HashMap<String, OwnedValue>,
) -> Option<Vec<u8>> {
    for name in ["image-data", "image_data", "icon_data"] {
        if let Some(data) = hints
            .get(name)
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| ImageData::try_from(v).ok())
        {
            if let Some(bytes) = inline_png(data) {
                return Some(bytes);
            }
        }
    }
    let name = ["image-path", "image_path"]
        .iter()
        .find_map(|k| hints.get(*k).and_then(|v| <&str>::try_from(v).ok()))
        .unwrap_or(icon);
    let name = name.strip_prefix("file://").unwrap_or(name);
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        let meta = std::fs::metadata(name).ok()?;
        if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
            return None;
        }
    }
    let pix = crate::launcher::cached_icon(name, 128)?;
    pix.encode_png().ok()
}
#[test]
fn notification_image_stride() {
    let png = inline_png((1, 2, 4, false, 8, 3, vec![255, 0, 0, 9, 0, 255, 0])).unwrap();
    let pix = tiny_skia::Pixmap::decode_png(&png).unwrap();
    assert_eq!(pix.data(), [255, 0, 0, 255, 0, 255, 0, 255]);
    assert!(inline_png((2, 2, 4, true, 8, 4, vec![0; 8])).is_none());
}

#[test]
fn active_popup_snapshot_never_waits_for_store_owner() {
    let dir=tempfile::tempdir().unwrap();
    let service=NotificationService::new(dir.path().join("notices")).unwrap();
    service.post("Title","Body").unwrap();
    let before=service.revision();
    let guard=service.state.lock().unwrap();
    // A blocking lock here would deadlock on this same-thread owner.
    assert!(service.try_active_rows(4).is_none());
    assert_eq!(service.revision(),before);
    drop(guard);
    let (revision,rows)=service.try_active_rows(4).unwrap();
    assert_eq!(revision,before);
    assert_eq!(rows.len(),1);
    assert_eq!((&rows[0].1[..],&rows[0].2[..]),("Title","Body"));
    assert!(service.dismiss(rows[0].0).unwrap());
    let (next_revision,next_rows)=service.try_active_rows(4).unwrap();
    assert_ne!(next_revision,before);
    assert!(next_rows.is_empty());
}

#[test]
fn timed_notice_moves_to_history() {
    let dir = tempfile::tempdir().unwrap();
    let n = NotificationService::new(dir.path().join("n")).unwrap();
    for timeout in [100, 0] {
        n.notify_owned(Arc::from(":1.42"),
            "Demo".into(),
            0,
            String::new(),
            "Title".into(),
            "Body".into(),
            vec![],
            Default::default(),
            timeout,
        )
        .unwrap();
    }
    n.expire(std::time::SystemTime::now() + std::time::Duration::from_secs(1));
    assert_eq!(n.active_count(), 1);
    assert_eq!(n.snapshot().history.len(), 1);
}

#[test]
fn restart_preserves_active_and_dismissed_notices() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices");
    let service = NotificationService::new(path.clone()).unwrap();
    let post = |timeout| {
        service
            .notify_owned(Arc::from(":1.42"),
                "Test".into(),
                0,
                String::new(),
                "Title".into(),
                "Body".into(),
                vec![],
                Default::default(),
                timeout,
            )
            .unwrap() as u64
    };
    let active = post(-1);
    let dismissed = post(0);
    assert!(service.dismiss(dismissed).unwrap());
    drop(service);
    let restored = NotificationService::new(path).unwrap();
    restored.expire(std::time::SystemTime::now() + std::time::Duration::from_secs(86400));
    let state = restored.snapshot();
    assert_eq!(state.active.len(), 1);
    assert_eq!(state.active[0].id, active);
    assert_eq!(state.history.len(), 1);
    assert_eq!(state.history[0].id, dismissed);
}


#[test]
fn unchanged_notice_replacement_preserves_durable_file_and_live_action() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices");
    let service = NotificationService::new(path.clone()).unwrap();
    // A slash-bearing synthetic app name skips desktop icon lookup; no
    // real account, notification bus, or user notification data is needed.
    let post = |id, actions| service.notify_owned(
        Arc::from(":1.42"), "Test/Fixture".into(), id, String::new(),
        "Title".into(), "Body".into(), actions, Default::default(), 0
    ).unwrap();
    let id = post(0, vec!["default".into(), "Open".into()]);
    wait_notice_durable(&service);
    let initial = std::fs::File::open(&path).unwrap();
    let inode = initial.metadata().unwrap().ino();
    let bytes = std::fs::read(&path).unwrap();
    let generation = service.writer.content.load(Ordering::Acquire);
    let revision = service.revision();
    let wakes = Arc::new(AtomicU64::new(0));
    let observed = wakes.clone();
    service.set_wakeup(move || { observed.fetch_add(1, Ordering::Relaxed); });
    assert_eq!(post(id, vec![]), id);
    assert!(!service.snapshot().active[0].default_action);
    assert_eq!(service.snapshot().active[0].owner.as_deref(), Some(":1.42"));
    assert_eq!(service.revision(), revision + 1);
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    let actual_generation = service.writer.content.load(Ordering::Acquire);
    // Drain the actual worker before checking inode/bytes, including on the
    // baseline so the test exposes the actual unnecessary durable rewrite.
    drop(service);
    let actual_inode = std::fs::metadata(&path).unwrap().ino();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!((actual_generation, actual_inode), (generation, inode),
        "unchanged replacement rewrote the durable snapshot");
    drop(initial);
}

#[cfg(test)]
fn wait_notice_durable(service: &NotificationService) {
    let generation = service.writer.content.load(Ordering::Acquire);
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while service.writer.saved.load(Ordering::Acquire) != generation {
        assert!(std::time::Instant::now() < until, "notice write did not complete");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn notice_replacement_persisted_fields_expiry_and_pruning_still_write() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices");
    let red_path = dir.path().join("red.png");
    let blue_path = dir.path().join("blue.png");
    let red_copy = dir.path().join("red-copy.png");
    let red = inline_png((1, 1, 3, false, 8, 3, vec![255,0,0])).unwrap();
    let blue = inline_png((1, 1, 3, false, 8, 3, vec![0,0,255])).unwrap();
    std::fs::write(&red_path, &red).unwrap();
    std::fs::write(&red_copy, &red).unwrap();
    std::fs::write(&blue_path, &blue).unwrap();
    let service = NotificationService::with_limit(path.clone(), 2).unwrap();
    let post = |sender: &str, id, app: &str, icon: &std::path::Path, title: &str, body: &str, timeout| {
        service.notify_owned(Arc::from(sender), app.into(), id,
            icon.to_str().unwrap().into(), title.into(), body.into(),
            vec![], Default::default(), timeout).unwrap()
    };
    let id = post(":1.42", 0, "Test/Fixture", &red_path, "T", "B", 0);
    wait_notice_durable(&service);
    let first = std::fs::File::open(&path).unwrap();
    let original_image = service.snapshot().active[0].image.clone().unwrap();
    let g = service.writer.content.load(Ordering::Acquire);
    // Different image path with equal encoded bytes is an unchanged
    // persisted image, even when its Arc identity differs.
    assert_eq!(post(":1.42", id, "Test/Fixture", &red_copy, "T", "B", 0), id);
    assert_eq!(service.writer.content.load(Ordering::Acquire), g);
    let same_image = service.snapshot().active[0].image.clone().unwrap();
    assert!(!Arc::ptr_eq(&original_image, &same_image));
    assert_eq!(original_image, same_image);
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), first.metadata().unwrap().ino());

    let mut generation = g;
    for (app, icon, title, body, timeout) in [
        ("Test/Fixture2", &red_path, "T", "B", 0), // app
        ("Test/Fixture2", &blue_path, "T", "B", 0), // image
        ("Test/Fixture2", &blue_path, "T2", "B", 0), // title
        ("Test/Fixture2", &blue_path, "T2", "B2", 0), // body
        ("Test/Fixture2", &blue_path, "T2", "B2", 10000), // new expiry
        ("Test/Fixture2", &blue_path, "T2", "B2", 20000), // refreshed expiry
        ("Test/Fixture2", &blue_path, "T2", "B2", 0), // cleared expiry
    ] {
        let previous = std::fs::File::open(&path).unwrap();
        assert_eq!(post(":1.42", id, app, icon, title, body, timeout), id);
        generation += 1;
        assert_eq!(service.writer.content.load(Ordering::Acquire), generation);
        wait_notice_durable(&service);
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), previous.metadata().unwrap().ino());
        // Live-only owner/action fields are skipped in the persistent schema.
        let durable: Notifications = storage::load(&path).unwrap();
        let live = service.snapshot();
        assert_eq!(durable.active.len(), 1);
        assert_eq!(serde_json::to_value(&durable).unwrap(), serde_json::to_value(&live).unwrap());
        drop(previous);
    }
    let second = post(":1.42", 0, "Test/Fixture2", &blue_path, "T2", "B2", 0);
    generation += 1;
    assert_ne!(second, id);
    wait_notice_durable(&service);
    assert_eq!(post(":1.42", id, "Test/Fixture2", &blue_path, "T2", "B2", 0), id);
    assert_eq!(service.writer.content.load(Ordering::Acquire), generation);
    assert_eq!(service.snapshot().active.iter().map(|n| n.id).collect::<Vec<_>>(), vec![id as u64, second as u64]);
    // A foreign sender cannot replace the original. Its new ID triggers
    // ordinary count retention, removing the oldest notice.
    let other = post(":1.43", id, "Test/Fixture2", &blue_path, "T2", "B2", 0);
    assert_ne!(other, id);
    assert_ne!(other, second);
    generation += 1;
    assert_eq!(service.writer.content.load(Ordering::Acquire), generation);
    wait_notice_durable(&service);
    assert_eq!(service.snapshot().active.iter().map(|n| n.id).collect::<Vec<_>>(), vec![second as u64, other as u64]);
    drop(service);
    let durable: Notifications = storage::load(&path).unwrap();
    assert_eq!(durable.active.iter().map(|n| n.id).collect::<Vec<_>>(), vec![second as u64, other as u64]);
    assert!(durable.active.iter().all(|n| n.owner.is_none()));
    drop(first);
}

#[test]
fn unchanged_notice_replacement_retries_failed_content_generation() {
    let (tx, rx) = mpsc::channel();
    let mut attempts = 0;
    let service = NotificationService {
        bus: Default::default(),
        state: Arc::new(Mutex::new(Notifications::default())),
        revision: Default::default(),
        writer: Arc::new(HistoryWriter::start(false, move |state| {
            attempts += 1;
            tx.send((attempts, state.active[0].title.clone())).unwrap();
            if attempts == 1 { Err(std::io::Error::other("fixture failure")) } else { Ok(()) }
        })),
        expiry_wake: Default::default(),
        compositor_wake: Default::default(),
    };
    let post = |id| service.notify_owned(Arc::from(":1.42"), "Test/Fixture".into(), id,
        String::new(), "Title".into(), "Body".into(), vec![], Default::default(), 0).unwrap();
    let id = post(0);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), (1, "Title".into()));
    assert_eq!(service.writer.saved.load(Ordering::Acquire), 0);
    assert_eq!(post(id), id);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), (2, "Title".into()));
    wait_notice_durable(&service);
    assert_eq!(service.writer.content.load(Ordering::Acquire), 1);
    assert_eq!(post(id), id);
    drop(service);
    assert!(rx.try_recv().is_err(), "successful unchanged retry must not write again");
}

#[test]
fn replacing_a_notification_replaces_its_action() {
    let dir = tempfile::tempdir().unwrap();
    let service = NotificationService::new(dir.path().join("history")).unwrap();
    let post = |id, actions| {
        service
            .notify_owned(Arc::from(":1.42"),
                "Player".into(),
                id,
                String::new(),
                "Playing".into(),
                String::new(),
                actions,
                Default::default(),
                0,
            )
            .unwrap()
    };
    let id = post(0, vec!["default".into(), "Open".into()]);
    assert!(service.snapshot().active[0].default_action);
    assert_eq!(post(id, vec!["delete".into(), "Delete".into()]), id);
    assert!(!service.snapshot().active[0].default_action);
    service.activate(id.into(), || panic!("no default action"));
    assert_eq!(service.active_count(), 0);
    assert_eq!(service.snapshot().history.len(), 1);
}

#[test]
fn notice_owner_is_live_and_action_consumed_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices");
    let service = NotificationService::new(path.clone()).unwrap();
    let owner = |sender:&str, id, title:&str| service.notify_owned(
        Arc::from(sender), "App".into(), id, "".into(), title.into(), "body".into(),
        vec!["default".into(), "Open".into()], Default::default(), 0
    ).unwrap();
    let original = owner(":1.42", 0, "first");
    assert_eq!(owner(":1.42", original, "replace"), original);
    let other = owner(":1.43", original, "spoof");
    assert_ne!(other, original);
    assert!(!service.finish(original.into(), false, 3, Some(":1.43"), || None).unwrap());
    assert_eq!(service.snapshot().active[0].title, "replace");
    let mut minted=0;
    service.activate(original.into(), || { minted+=1; Some("token".into()) });
    service.activate(original.into(), || { minted+=1; Some("token".into()) });
    assert_eq!(minted,1);
    assert!(service.snapshot().history[0].owner.is_none());
    assert!(!service.snapshot().history[0].default_action);
    let encoded=serde_json::to_string(&service.snapshot()).unwrap();
    assert!(!encoded.contains(":1.43"));
    let restored:Notifications=serde_json::from_str(&encoded).unwrap();
    assert!(restored.active[0].owner.is_none());
    assert!(!restored.active[0].default_action);
    drop(service);
    let restored_service=NotificationService::new(path).unwrap();
    restored_service.activate(other.into(), || panic!("persisted row cannot mint"));
}

// Run only in a disposable dbus-run-session, never against the desktop bus.
// timeout 30s dbus-run-session -- env MYWM_TEST_PRIVATE_DBUS=1 cargo test --lib
//     notifications::notification_activation_private_dbus -- --ignored --exact
#[test]
#[ignore = "requires a private dbus-run-session"]
fn notification_activation_private_dbus() {
    assert_eq!(std::env::var("MYWM_TEST_PRIVATE_DBUS").as_deref(),Ok("1"));
    let dir=tempfile::tempdir().unwrap();
    let service=NotificationService::new(dir.path().join("notices")).unwrap();
    let _daemon=service.clone().serve().unwrap();
    let a=Connection::session().unwrap();
    let b=Connection::session().unwrap();
    let rule=zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.Notifications").unwrap().build();
    let mut asig=zbus::blocking::MessageIterator::for_match_rule(rule.clone(),&a,Some(8)).unwrap();
    let mut bsig=zbus::blocking::MessageIterator::for_match_rule(rule,&b,Some(8)).unwrap();
    let proxy=|c:&Connection| zbus::blocking::Proxy::new_owned(c.clone(),
        "org.freedesktop.Notifications","/org/freedesktop/Notifications",
        "org.freedesktop.Notifications").unwrap();
    let post=|p:&zbus::blocking::Proxy<'_>, replace, title:&str|->u32 {
        p.call("Notify",&("Same App",replace,"",title,"actual body",vec!["default","Open"],
            std::collections::HashMap::<String,OwnedValue>::new(),0i32)).unwrap()
    };
    let pa=proxy(&a); let pb=proxy(&b);
    let first=post(&pa,0,"Actual title");
    assert_eq!(post(&pa,first,"Same sender replacement"),first);
    let second=post(&pb,first,"Other sender");
    assert_ne!(first,second);
    let _:()=pb.call("CloseNotification",&(first,)).unwrap();
    assert_eq!(service.snapshot().active.len(),2);
    assert_eq!(service.snapshot().active[0].body,"actual body");
    service.activate(first.into(),||Some("first-capability".into()));
    let verify=|iter:&mut zbus::blocking::MessageIterator, connection:&Connection, id:u32, token:&str| {
        for name in ["ActivationToken","ActionInvoked","NotificationClosed"] {
            let msg=iter.next().unwrap().unwrap();
            let header=msg.header();
            assert_eq!(header.member().unwrap().as_str(),name);
            assert_eq!(header.destination().unwrap().as_str(),connection.unique_name().unwrap().as_str());
            if name=="NotificationClosed" {
                assert_eq!(msg.body().deserialize::<(u32,u32)>().unwrap(),(id,2));
            } else {
                let (received,value)=msg.body().deserialize::<(u32,String)>().unwrap();
                assert_eq!(received,id);
                assert_eq!(value,if name=="ActivationToken" {token} else {"default"});
            }
        }
    };
    verify(&mut asig,&a,first,"first-capability");
    service.activate(second.into(),||Some("second-capability".into()));
    // If the first capability leaked via broadcast, B's first message is wrong.
    verify(&mut bsig,&b,second,"second-capability");
    assert_eq!(service.snapshot().active.len(),0);
}
