use crate::{policy::Notifications, storage};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use zbus::{blocking::Connection, fdo, zvariant::OwnedValue};

#[derive(Clone)]
pub struct NotificationService {
    state: Arc<Mutex<Notifications>>,
    path: PathBuf,
}
impl NotificationService {
    pub fn new(path: PathBuf) -> std::io::Result<Self> {
        let mut state: Notifications = storage::load(&path)?;
        state.prune();
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
            path,
        })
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
            .map(|(n, a)| {
                (
                    n.id,
                    n.title.chars().take(120).collect(),
                    n.body.chars().take(160).collect(),
                    a,
                )
            })
            .collect();
        (total, rows)
    }
    pub fn post(&self, title: &str, body: &str) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = state.clone();
        next.push(title.into(), body.into());
        crate::storage::save(&self.path, &next)?;
        *state = next;
        Ok(())
    }
    pub fn active_count(&self) -> usize {
        self.state.try_lock().map_or(0, |s| s.active.len())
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
        let mut state = self
            .state
            .lock()
            .map_err(|_| std::io::Error::other("history unavailable"))?;
        let mut next = state.clone();
        if !next.dismiss(id) {
            return Ok(false);
        }
        storage::save(&self.path, &next)?;
        *state = next;
        Ok(true)
    }
    pub fn serve(self) -> zbus::Result<Connection> {
        zbus::blocking::connection::Builder::session()?
            .name("org.freedesktop.Notifications")?
            .serve_at("/org/freedesktop/Notifications", self)?
            .build()
    }
}
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationService {
    fn get_capabilities(&self) -> Vec<&str> {
        vec!["body", "persistence"]
    }
    fn get_server_information(&self) -> (&str, &str, &str, &str) {
        ("my-wm", "my-wm", env!("CARGO_PKG_VERSION"), "1.2")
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
    ) -> fdo::Result<u32> {
        let _ = (replaces_id, app_icon, actions, hints, expire_timeout);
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
        let id = if let Some(n) = next
            .active
            .iter_mut()
            .find(|n| n.id == u64::from(replaces_id) && n.app == app)
        {
            n.title = summary;
            n.body = body;
            replaces_id
        } else {
            let id = u32::try_from(next.push(summary, body))
                .map_err(|_| fdo::Error::Failed("ID exhausted".into()))?;
            if let Some(n) = next.active.last_mut().filter(|n| n.id == u64::from(id)) {
                n.app = app;
            }
            id
        };
        next.prune();
        storage::save(&self.path, &next).map_err(|e| fdo::Error::Failed(e.to_string()))?;
        *state = next;
        Ok(id)
    }
    fn close_notification(&self, id: u32) {
        let _ = self.dismiss(id.into());
    }
}

#[test]
fn lock_senders_exclude_contents_and_closed_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notifications.json");
    let service = NotificationService::new(path.clone()).unwrap();
    let post = |id| {
        service
            .notify(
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
    assert_eq!(NotificationService::new(path).unwrap().senders(), ["Mail"]);
    service.close_notification(id);
    assert!(service.senders().is_empty());
}
