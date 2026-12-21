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
        let _ = (
            app_name,
            replaces_id,
            app_icon,
            actions,
            hints,
            expire_timeout,
        );
        let mut state = self
            .state
            .lock()
            .map_err(|_| fdo::Error::Failed("history unavailable".into()))?;
        let mut next = state.clone();
        let id = u32::try_from(next.push(summary, body))
            .map_err(|_| fdo::Error::Failed("ID exhausted".into()))?;
        storage::save(&self.path, &next).map_err(|e| fdo::Error::Failed(e.to_string()))?;
        *state = next;
        Ok(id)
    }
    fn close_notification(&self, id: u32) {
        let _ = id;
    }
}
