//! Desktop policy independent of the rendering backend.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Duration;

pub const HISTORY_COUNT: usize = 10_000;
pub const HISTORY_BYTES: usize = 100_000_000;
pub const WORKSPACES: usize = 10;
pub const IDLE_LOCK: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}
impl Theme {
    pub fn from_portal(preference: u32) -> Self {
        if preference == 1 {
            Self::Dark
        } else {
            Self::Light
        }
    }
    pub fn background(self) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    #[serde(skip)]
    pub default_action: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<std::time::SystemTime>,
    #[serde(default)]
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<std::sync::Arc<Vec<u8>>>,
    pub id: u64,
    pub title: String,
    pub body: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Notifications {
    next: u64,
    pub active: Vec<Notice>,
    pub history: Vec<Notice>,
    #[serde(skip)]
    pub limit: Option<usize>,
}
impl Notifications {
    pub fn push(&mut self, title: String, body: String) -> u64 {
        self.next = self.next.checked_add(1).expect("notification ID exhausted");
        self.active.push(Notice {
            default_action: false,
            expires: None,
            app: String::new(),
            image: None,
            id: self.next,
            title,
            body,
        });
        self.prune();
        self.next
    }
    pub fn prune(&mut self) {
        let mut bytes: usize = self
            .active
            .iter()
            .chain(&self.history)
            .map(|n| {
                n.title.len() + n.body.len() + n.app.len() + n.image.as_ref().map_or(0, |v| v.len())
            })
            .sum();
        while self.active.len() + self.history.len() > self.limit.unwrap_or(HISTORY_COUNT)
            || bytes > HISTORY_BYTES
        {
            let n = if !self.history.is_empty() {
                self.history.remove(0)
            } else {
                self.active.remove(0)
            };
            bytes -= n.title.len()
                + n.body.len()
                + n.app.len()
                + n.image.as_ref().map_or(0, |v| v.len());
        }
    }
    pub fn dismiss(&mut self, id: u64) -> bool {
        let Some(index) = self.active.iter().position(|n| n.id == id) else {
            return false;
        };
        self.history.push(self.active.remove(index));
        true
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Clipboard {
    #[serde(skip)]
    pub current: Option<(std::sync::Arc<Vec<u8>>, bool)>,
    pub history: VecDeque<std::sync::Arc<Vec<u8>>>,
    #[serde(default)]
    pub images: VecDeque<bool>,
    #[serde(skip)]
    pub limit: Option<usize>,
}
impl Clipboard {
    pub fn copy(&mut self, bytes: Vec<u8>) {
        self.copy_typed(bytes, false);
    }
    pub fn copy_typed(&mut self, bytes: Vec<u8>, image: bool) {
        self.copy_shared(std::sync::Arc::new(bytes), image);
    }
    pub fn copy_shared(&mut self, bytes: std::sync::Arc<Vec<u8>>, image: bool) {
        if bytes.is_empty() || (!image && bytes.len() > HISTORY_BYTES) {
            return;
        }
        self.images.resize(self.history.len(), false);
        if let Some(i) = self
            .history
            .iter()
            .zip(&self.images)
            .position(|(b, img)| b == &bytes && *img == image)
        {
            self.history.remove(i);
            self.images.remove(i);
        }
        self.current = Some((bytes.clone(), image));
        self.images.push_front(image);
        self.history.push_front(bytes);
        self.prune();
    }
    pub fn prune(&mut self) {
        self.images.resize(self.history.len(), false);
        self.history.truncate(self.limit.unwrap_or(HISTORY_COUNT));
        self.images.truncate(self.limit.unwrap_or(HISTORY_COUNT));
        let mut bytes: usize = self
            .history
            .iter()
            .zip(&self.images)
            .filter(|(_, img)| !**img)
            .map(|(b, _)| b.len())
            .sum();
        while bytes > HISTORY_BYTES {
            let i = self.images.iter().rposition(|img| !*img).unwrap();
            bytes -= self.history.remove(i).unwrap().len();
            self.images.remove(i);
        }
    }
    pub fn is_image(&self, i: usize) -> bool {
        self.images.get(i).copied().unwrap_or(false)
    }
}

#[derive(Debug, Default)]
pub struct Session {
    locked: bool,
}
impl Session {
    pub fn lock(&mut self) {
        self.locked = true;
    }
    pub fn allows_input_injection(&self) -> bool {
        !self.locked
    }
    pub fn allows_capture(&self) -> bool {
        !self.locked
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    WindowList,
    Capture,
    InputInjection,
    Clipboard,
    OwnSurface,
}
pub fn cage_allows(capability: Capability) -> bool {
    matches!(capability, Capability::Clipboard | Capability::OwnSurface)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notifications_only_move_on_dismiss() {
        let mut n = Notifications::default();
        for _ in 0..100 {
            n.push("test".into(), "body".into());
        }
        assert_eq!(n.active.len(), 100);
        assert!(n.dismiss(1));
        assert_eq!(n.active.len(), 99);
        assert_eq!(n.history[0].id, 1);
        assert!(!n.dismiss(1));
    }
    #[test]
    fn clipboard_deduplicates() {
        let mut c = Clipboard::default();
        c.copy(vec![1]);
        c.copy(vec![2]);
        c.copy(vec![1]);
        assert_eq!(
            c.history
                .into_iter()
                .map(|b| b.as_ref().clone())
                .collect::<Vec<_>>(),
            vec![vec![1], vec![2]]
        );
    }
    #[test]
    fn locked_session_denies_capture_and_injection() {
        let mut s = Session::default();
        assert!(s.allows_capture());
        s.lock();
        assert!(!s.allows_capture());
        assert!(!s.allows_input_injection());
    }
    #[test]
    fn cage_policy() {
        assert!(cage_allows(Capability::Clipboard));
        assert!(cage_allows(Capability::OwnSurface));
        for c in [
            Capability::WindowList,
            Capability::Capture,
            Capability::InputInjection,
        ] {
            assert!(!cage_allows(c));
        }
    }
    #[test]
    fn theme_defaults_light() {
        assert_eq!(Theme::from_portal(0), Theme::Light);
        assert_eq!(Theme::from_portal(1), Theme::Dark);
    }
}

#[cfg(test)]
mod retention_tests {
    use super::*;
    #[test]
    fn count_and_image_exclusion() {
        let mut c = Clipboard::default();
        c.history = (0..HISTORY_COUNT + 1)
            .map(|i| std::sync::Arc::new(i.to_le_bytes().to_vec()))
            .collect();
        c.prune();
        assert_eq!(c.history.len(), HISTORY_COUNT);
        c.copy_typed(vec![137, 80, 78, 71], true);
        assert!(c.is_image(0));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("clipboard.json");
        crate::storage::save(&p, &c).unwrap();
        let restored: Clipboard = crate::storage::load(&p).unwrap();
        assert!(restored.is_image(0));
        assert_eq!(restored.history.len(), HISTORY_COUNT);
    }
    #[test]
    fn notification_count() {
        let mut n = Notifications::default();
        n.active = (0..HISTORY_COUNT + 1)
            .map(|i| Notice {
                default_action: false,
                expires: None,
                app: String::new(),
                image: None,
                id: i as u64,
                title: "a".into(),
                body: "b".into(),
            })
            .collect();
        n.prune();
        assert_eq!(n.active.len(), HISTORY_COUNT);
        assert_eq!(n.active[0].id, 1);
    }
}

impl Clipboard {
    pub fn matching(&self, q: &str) -> Vec<usize> {
        let q = q.to_lowercase();
        self.history
            .iter()
            .enumerate()
            .filter(|(i, b)| {
                q.is_empty()
                    || if self.is_image(*i) {
                        "image png".contains(&q)
                    } else {
                        String::from_utf8_lossy(b).to_lowercase().contains(&q)
                    }
            })
            .map(|(i, _)| i)
            .collect()
    }
}
#[test]
fn history_search() {
    let mut c = Clipboard::default();
    c.copy_typed(b"Alpha".to_vec(), false);
    c.copy_typed(b"Beta".to_vec(), false);
    assert_eq!(c.matching("ALPHA"), vec![1]);
}
