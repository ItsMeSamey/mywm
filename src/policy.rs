//! Desktop policy independent of the rendering backend.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Duration;

pub const HISTORY_COUNT: usize = 10_000;
pub const HISTORY_BYTES: usize = 100_000_000;
pub const DEFAULT_WORKSPACES_PER_BANK: usize = 10;
pub const MAX_WORKSPACES_PER_BANK: usize = 256;
const LEGACY_WORKSPACES_PER_BANK: usize = 5;
static WORKSPACE_COUNT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// The slot mapping and vector lengths are immutable for one compositor
/// session. A later config change takes effect on the next start.
pub fn configure_workspace_count(count:usize)->bool{
    (DEFAULT_WORKSPACES_PER_BANK..=MAX_WORKSPACES_PER_BANK).contains(&count)
        && WORKSPACE_COUNT.set(count).is_ok()
}
pub fn workspaces_per_bank()->usize{WORKSPACE_COUNT.get().copied().unwrap_or(DEFAULT_WORKSPACES_PER_BANK)}
pub fn workspace_count()->usize{2*workspaces_per_bank()}
/// XKB number-row keysyms: 1–9 select slots 1–9, 0 selects slot 10.
pub fn workspace_digit(sym:u32)->Option<usize>{
    match sym{0x30=>Some(9),0x31..=0x39=>Some((sym-0x31) as usize),_=>None}
}


/// Absolute workspace IDs stay flat for IPC, layouts, minimized windows,
/// transients and groups. Preserve the original Normal1..5 IDs 0..4 and
/// Special1..5 IDs 5..9. Append new slot pairs, so increasing the configured
/// count can never reinterpret an old Special ID as a Normal window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceBank {
    Normal,
    Special,
}

impl WorkspaceBank {
    const fn ordinal(self) -> usize {
        match self { Self::Normal => 0, Self::Special => 1 }
    }

    pub fn of(index: usize) -> Option<Self> {
        Self::of_count(index,workspaces_per_bank())
    }
    fn of_count(index:usize,count:usize)->Option<Self>{
        if index>=2*count{return None;}
        if index<LEGACY_WORKSPACES_PER_BANK {Some(Self::Normal)}
        else if index<2*LEGACY_WORKSPACES_PER_BANK {Some(Self::Special)}
        else if index%2==0 {Some(Self::Normal)} else {Some(Self::Special)}
    }

    pub fn index(self, slot: usize) -> Option<usize> {
        self.index_count(slot,workspaces_per_bank())
    }
    fn index_count(self,slot:usize,count:usize)->Option<usize>{
        if slot>=count{return None;}
        Some(if slot<LEGACY_WORKSPACES_PER_BANK {
            self.ordinal()*LEGACY_WORKSPACES_PER_BANK+slot
        } else {2*slot+self.ordinal()})
    }

    pub fn slot_of(index: usize) -> Option<usize> {
        Self::slot_of_count(index,workspaces_per_bank())
    }
    fn slot_of_count(index:usize,count:usize)->Option<usize>{
        if index>=2*count{return None;}
        Some(if index<2*LEGACY_WORKSPACES_PER_BANK {index%LEGACY_WORKSPACES_PER_BANK} else {index/2})
    }

    pub const fn other(self) -> Self {
        match self { Self::Normal => Self::Special, Self::Special => Self::Normal }
    }
}

/// Each bank remembers its active and prior slot independently. The actual
/// mapped workspace remains the compositor's single absolute active ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceSelection {
    selected: [usize; 2],
    previous: [usize; 2],
}

impl Default for WorkspaceSelection {
    fn default() -> Self {
        Self { selected: [0, LEGACY_WORKSPACES_PER_BANK], previous: [0, LEGACY_WORKSPACES_PER_BANK] }
    }
}

impl WorkspaceSelection {
    pub fn selected(&self, bank: WorkspaceBank) -> usize { self.selected[bank.ordinal()] }
    pub fn previous(&self, bank: WorkspaceBank) -> usize { self.previous[bank.ordinal()] }

    /// Record a valid absolute transition, leaving the other bank untouched.
    pub fn select(&mut self, index: usize) -> bool {
        let Some(bank) = WorkspaceBank::of(index) else { return false; };
        let i = bank.ordinal();
        if self.selected[i] != index {
            self.previous[i] = self.selected[i];
            self.selected[i] = index;
        }
        true
    }

    pub fn other_target(&self, active: usize) -> Option<usize> {
        Some(self.selected(WorkspaceBank::of(active)?.other()))
    }

    /// Existing repeated-number behavior now toggles the prior slot of the
    /// active bank, never the previously visited bank.
    pub fn relative_target(&self, active: usize, slot: usize) -> Option<usize> {
        let bank = WorkspaceBank::of(active)?;
        let target = bank.index(slot)?;
        Some(if target == active { self.previous(bank) } else { target })
    }

    /// Swipe / directional workspace selection wraps within the active bank.
    pub fn cycle_target(&self, active: usize, delta: i32) -> Option<usize> {
        let bank = WorkspaceBank::of(active)?;
        let slot = WorkspaceBank::slot_of(active)? as i32;
        let count=workspaces_per_bank() as i32;
        let offset = delta.rem_euclid(count);
        bank.index((slot + offset).rem_euclid(count) as usize)
    }
}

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
        crate::theme::for_mode(self).background()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    #[serde(skip)]
    pub default_action: bool,
    // Unique DBus sender is a live-session capability, never persisted.
    #[serde(skip)]
    pub owner: Option<std::sync::Arc<str>>,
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
            owner: None,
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
        let mut notice = self.active.remove(index);
        notice.owner = None;
        notice.default_action = false;
        self.history.push(notice);
        true
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Clipboard {
    #[serde(skip)]
    pub current: Option<(crate::clipboard_blob::Bytes, bool)>,
    #[serde(skip)]
    current_owner: Option<(std::sync::Weak<Vec<u8>>, crate::clipboard_blob::Blob)>,
    pub history: VecDeque<crate::clipboard_blob::Blob>,
    #[serde(default)]
    pub images: VecDeque<bool>,
    #[serde(skip)]
    pub limit: Option<usize>,
}
/// An immutable set of same-length, same-kind candidate identities. Only
/// the clipboard worker resolves hashes or reads cold blob files. Keeping
/// Arc identities alive also protects their backing files during comparison.
#[derive(Clone)]
pub struct ClipboardCopyJob {
    bytes: crate::clipboard_blob::Bytes,
    image: bool,
    candidates: Vec<crate::clipboard_blob::Blob>,
}
pub struct PreparedClipboardCopy {
    bytes: crate::clipboard_blob::Bytes,
    image: bool,
    fingerprint: Option<[u8;32]>,
    matched: Vec<crate::clipboard_blob::Blob>,
}
impl ClipboardCopyJob {
    pub fn prepare(&self) -> PreparedClipboardCopy {
        let mut fingerprint=None;
        let mut matched: Vec<_>=self.candidates.iter()
            .filter(|blob|blob.matches(&self.bytes,&mut fingerprint)).cloned().collect();
        // O(log n) identity lookup on the compositor for even imported
        // histories with many duplicates; never compare payloads there.
        matched.sort_unstable_by_key(|b|std::sync::Arc::as_ptr(b) as usize);
        PreparedClipboardCopy{bytes:self.bytes.clone(),image:self.image,fingerprint,matched}
    }
}
impl Clipboard {
    pub fn copy(&mut self, bytes: Vec<u8>) { self.copy_typed(bytes, false); }
    pub fn copy_typed(&mut self, bytes: Vec<u8>, image: bool) {
        self.copy_shared(std::sync::Arc::new(bytes), image);
    }
    pub(crate) fn set_current(&mut self, blob: crate::clipboard_blob::Blob, bytes: crate::clipboard_blob::Bytes, image: bool) {
        blob.remember(&bytes);
        self.current_owner=Some((std::sync::Arc::downgrade(&bytes),blob));
        self.current=Some((bytes,image));
    }
    pub(crate) fn active_blob(&self)->Option<(crate::clipboard_blob::Blob,bool)>{
        let (bytes,image)=self.current.as_ref()?;
        if let Some((owner,blob))=&self.current_owner {
            if owner.ptr_eq(&std::sync::Arc::downgrade(bytes)){return Some((blob.clone(),*image));}
        }
        // Legacy callers/migration may supply a current Arc directly.
        // Recover its stable history identity when available.
        let blob=self.history.iter().find(|b|b.hot().is_some_and(|v|std::sync::Arc::ptr_eq(&v,bytes)))
            .cloned().unwrap_or_else(||crate::clipboard_blob::ClipboardBlob::owned(bytes.clone()));
        Some((blob,*image))
    }
    pub fn restore_current_from_history(&mut self,index:usize)->std::io::Result<()>{
        let blob=self.history.get(index).cloned().ok_or_else(||std::io::Error::other("clipboard entry unavailable"))?;
        let bytes=blob.load()?;
        let image=self.is_image(index);self.set_current(blob,bytes,image);Ok(())
    }
    pub fn clear_current(&mut self){self.invalidate_current();}
    /// Returns whether the persisted current actually changed, so repeated
    /// unsupported/empty selections need not enqueue another snapshot.
    pub fn invalidate_current(&mut self)->bool{
        let changed=self.current.take().is_some();
        self.current_owner=None;
        changed
    }
    pub fn select_loaded(&mut self,blob:&crate::clipboard_blob::Blob,bytes:crate::clipboard_blob::Bytes)->std::io::Result<()>{
        let index=self.history.iter().position(|b|std::sync::Arc::ptr_eq(b,blob))
            .ok_or_else(||std::io::Error::other("clipboard entry was removed"))?;
        if bytes.len()!=blob.len(){return Err(std::io::Error::other("clipboard entry size changed"));}
        let image=self.is_image(index);self.set_current(blob.clone(),bytes,image);
        let blob=self.history.remove(index).unwrap();self.images.remove(index);
        self.history.push_front(blob);self.images.push_front(image);self.prune();Ok(())
    }
    pub fn select_history(&mut self,index:usize)->std::io::Result<()>{
        // A corrupt or missing cold blob must not replace the working
        // selection or mutate history ordering.
        let blob=self.history.get(index).cloned().ok_or_else(||std::io::Error::other("clipboard entry unavailable"))?;
        let bytes=blob.load()?;self.select_loaded(&blob,bytes)
    }
    pub fn copy_job(&self, bytes: crate::clipboard_blob::Bytes, image: bool) -> Option<ClipboardCopyJob> {
        if bytes.is_empty() || bytes.len() > HISTORY_BYTES {return None;}
        let candidates=self.history.iter().enumerate().filter(|(i,b)|
            self.is_image(*i)==image && b.len()==bytes.len()).map(|(_,b)|b.clone()).collect();
        Some(ClipboardCopyJob{bytes,image,candidates})
    }
    /// Apply a worker result only after the caller confirms its clipboard
    /// generation is still current. Identity lookup tolerates intervening
    /// pruning without reintroducing removed rows or touching their files.
    pub fn apply_prepared_copy(&mut self, prepared: PreparedClipboardCopy) {
        let PreparedClipboardCopy{bytes,image,fingerprint,matched}=prepared;
        self.images.resize(self.history.len(), false);
        let mut existing=None;
        if !matched.is_empty() {
            for i in (0..self.history.len()).rev() {
                if self.images[i]==image && matched.binary_search_by_key(
                    &(std::sync::Arc::as_ptr(&self.history[i]) as usize),
                    |b|std::sync::Arc::as_ptr(b) as usize).is_ok() {
                    self.images.remove(i);
                    existing=self.history.remove(i);
                }
            }
        }
        let blob=existing.unwrap_or_else(||crate::clipboard_blob::ClipboardBlob::owned_with_fingerprint(bytes.clone(),fingerprint));
        let bytes=blob.hot().unwrap_or(bytes);
        self.set_current(blob.clone(),bytes,image);
        self.images.push_front(image);self.history.push_front(blob);self.prune();
    }
    pub fn copy_shared(&mut self, bytes: crate::clipboard_blob::Bytes, image: bool) {
        if let Some(job)=self.copy_job(bytes,image) {
            self.apply_prepared_copy(job.prepare());
        }
    }
    /// Repair previously persisted duplicate rows, preserving MRU order and
    /// existing blob identities. Only fingerprint same-size, same-kind groups;
    /// never allocate a full cold image merely to compare it.
    pub fn normalize_duplicates(&mut self)->bool {
        use std::collections::HashMap;
        use std::sync::Arc;
        self.images.resize(self.history.len(),false);
        let mut counts:HashMap<(usize,bool),usize>=HashMap::new();
        for (b,&image) in self.history.iter().zip(&self.images) {
            *counts.entry((b.len(),image)).or_default()+=1;
        }
        let mut groups:HashMap<(usize,bool,[u8;32]),smallvec::SmallVec<[crate::clipboard_blob::Blob;1]>>=HashMap::new();
        let active=self.active_blob();
        let mut replacement=None;
        let mut changed=false;
        let mut retained=VecDeque::with_capacity(self.history.len());
        let mut kinds=VecDeque::with_capacity(self.images.len());
        for (b,image) in self.history.drain(..).zip(self.images.drain(..)) {
            if counts[&(b.len(),image)]>1 {
                if let Some(hash)=b.fingerprint() {
                    let group=groups.entry((b.len(),image,hash)).or_default();
                    if let Some(existing)=group.iter().find(|existing|existing.same_content(&b)){
                        changed=true;
                        if active.as_ref().is_some_and(|(old,kind)|*kind==image&&Arc::ptr_eq(old,&b)){
                            replacement=Some((existing.clone(),image));
                        }
                        continue;
                    }
                    group.push(b.clone());
                }
            }
            retained.push_back(b);kinds.push_back(image);
        }
        self.history=retained;self.images=kinds;
        if let (Some((blob,image)),Some((bytes,_)))=(replacement,self.current.as_ref()) {
            self.set_current(blob,bytes.clone(),image);
        }
        changed
    }
    pub fn prune(&mut self) {
        self.images.resize(self.history.len(), false);
        self.history.truncate(self.limit.unwrap_or(HISTORY_COUNT));
        self.images.truncate(self.limit.unwrap_or(HISTORY_COUNT));
        let mut bytes:usize=self.history.iter().zip(&self.images)
            .filter(|(_,img)|!**img).map(|(b,_)|b.len()).sum();
        while bytes>HISTORY_BYTES{
            let i=self.images.iter().rposition(|img|!*img).unwrap();
            bytes-=self.history.remove(i).unwrap().len();self.images.remove(i);
        }
    }
    pub fn is_image(&self,i:usize)->bool{self.images.get(i).copied().unwrap_or(false)}
    /// Logical history capacity and actual retained image byte capacity are
    /// different. Count shared current/history Arc allocations only once.
    pub fn resident_image_bytes(&self)->usize{
        let mut seen=std::collections::HashSet::new();let mut total=0;
        for (i,b) in self.history.iter().enumerate(){
            if self.is_image(i){if let Some(bytes)=b.hot(){if seen.insert(std::sync::Arc::as_ptr(&bytes)){total+=bytes.capacity();}}}
        }
        if let Some((bytes,true))=&self.current{if seen.insert(std::sync::Arc::as_ptr(bytes)){total+=bytes.capacity();}}
        total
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
                .map(|b| b.load().unwrap().as_ref().clone())
                .collect::<Vec<_>>(),
            vec![vec![1], vec![2]]
        );
    }
    #[test]
    fn exact_whitespace_and_mime_history_move_existing_to_front() {
        use std::sync::Arc;
        let mut c=Clipboard::default();
        c.copy(b"\n\n".to_vec());
        let original=c.history[0].clone();
        let original_bytes=c.current.as_ref().unwrap().0.clone();
        c.copy(b"\r\n\r\n".to_vec());
        c.copy(b"\n \n".to_vec());
        c.copy_typed(b"\n\n".to_vec(),true);
        // Existing duplicate rows left by older snapshots.
        c.history.push_back(crate::clipboard_blob::ClipboardBlob::owned(Arc::new(b"\n\n".to_vec())));
        c.images.push_back(false);
        c.copy(b"\n\n".to_vec());
        assert_eq!(c.history.len(),4);
        assert_eq!(c.images.iter().copied().collect::<Vec<_>>(),[false,true,false,false]);
        assert!(Arc::ptr_eq(&c.history[0],&original));
        assert!(Arc::ptr_eq(&c.current.as_ref().unwrap().0,&original_bytes));
        c.copy(b"\n\n".to_vec());assert_eq!(c.history.len(),4);
        assert!(Arc::ptr_eq(&c.history[0],&original));
        c.copy(Vec::new());assert_eq!(c.history.len(),4);
    }
    #[test]
    fn worker_copy_applies_only_retained_exact_identity_after_pruning() {
        use std::sync::Arc;
        let mut c=Clipboard::default();
        c.copy(vec![1;256]);let original=c.history[0].clone();
        c.copy(vec![2;256]);c.copy_typed(vec![1;256],true);
        let job=c.copy_job(Arc::new(vec![1;256]),false).unwrap();
        let result=std::thread::spawn(move||job.prepare()).join().unwrap();
        c.apply_prepared_copy(result);
        assert_eq!(c.history.len(),3);
        assert!(Arc::ptr_eq(&c.history[0],&original));
        assert!(!c.images[0]&&c.images[1]);
        let job=c.copy_job(Arc::new(vec![1;256]),false).unwrap();
        let result=job.prepare();
        c.history.remove(0);c.images.remove(0);
        c.apply_prepared_copy(result);
        assert_eq!(c.history.len(),3);
        assert!(!Arc::ptr_eq(&c.history[0],&original));
        assert!(!c.images[0]&&c.images[1]);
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
            .map(|i| crate::clipboard_blob::ClipboardBlob::owned(std::sync::Arc::new(i.to_le_bytes().to_vec())))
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
                owner: None,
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

// The ASCII path lowers the needle once. Prefix links are shared across all
// hot text rows and bound repeated-pattern matching to linear comparisons.
// Non-ASCII/invalid UTF-8 retains the exact original Unicode/lossy semantics.
struct AsciiNeedle<'a> {
    lower: &'a [u8],
    short_prefix: [usize; 64],
    long_prefix: Vec<usize>,
    #[cfg(test)]
    comparisons: std::cell::Cell<usize>,
}
impl<'a> AsciiNeedle<'a> {
    fn new(lower: &'a [u8]) -> Self {
        debug_assert!(!lower.is_empty() && lower.is_ascii());
        let mut short_prefix = [0; 64];
        let mut long_prefix = if lower.len() > short_prefix.len() {
            vec![0; lower.len()]
        } else {
            Vec::new()
        };
        let prefix = if long_prefix.is_empty() {
            &mut short_prefix[..lower.len()]
        } else {
            long_prefix.as_mut_slice()
        };
        let mut matched = 0;
        for i in 1..lower.len() {
            while matched > 0 && lower[i] != lower[matched] {
                matched = prefix[matched - 1];
            }
            if lower[i] == lower[matched] {
                matched += 1;
            }
            prefix[i] = matched;
        }
        Self { lower, short_prefix, long_prefix,
            #[cfg(test)]
            comparisons: std::cell::Cell::new(0),
        }
    }
    fn contains(&self, ascii: &[u8]) -> bool {
        self.find::<false>(ascii)
    }
    fn find<const COUNT: bool>(&self, ascii: &[u8]) -> bool {
        if ascii.len() < self.lower.len() {
            return false;
        }
        let prefix = if self.long_prefix.is_empty() {
            &self.short_prefix[..self.lower.len()]
        } else {
            self.long_prefix.as_slice()
        };
        let mut matched = 0;
        for &byte in ascii {
            let byte = byte.to_ascii_lowercase();
            loop {
                #[cfg(test)]
                if COUNT { self.comparisons.set(self.comparisons.get() + 1); }
                if byte == self.lower[matched] {
                    matched += 1;
                    if matched == self.lower.len() {
                        return true;
                    }
                    break;
                }
                if matched == 0 {
                    break;
                }
                matched = prefix[matched - 1];
            }
        }
        false
    }
}

impl Clipboard {
    pub fn matching(&self, q: &str) -> Vec<usize> {
        let q = q.to_lowercase();
        let ascii = (!q.is_empty() && q.is_ascii()).then(|| AsciiNeedle::new(q.as_bytes()));
        self.history
            .iter()
            .enumerate()
            .filter(|(i, b)| {
                q.is_empty()
                    || if self.is_image(*i) {
                        "image png".contains(&q)
                    } else {
                        b.with_hot(|bytes| {
                            if let Some(needle) = ascii.as_ref().filter(|_| bytes.is_ascii()) {
                                needle.contains(bytes)
                            } else {
                                String::from_utf8_lossy(bytes).to_lowercase().contains(&q)
                            }
                        }).unwrap_or(false)
                    }
            })
            .map(|(i, _)| i)
            .collect()
    }
}
#[cfg(test)]
mod clipboard_cold_query_tests {
    use super::*;
    use crate::clipboard_blob::ClipboardBlob;
    use std::sync::Arc;

    fn previous(c: &Clipboard, q: &str) -> Vec<usize> {
        let q=q.to_lowercase();
        c.history.iter().enumerate().filter(|(i,b)| {
            q.is_empty() || if c.is_image(*i) {
                "image png".contains(&q)
            } else {
                b.with_hot(|bytes| String::from_utf8_lossy(bytes).to_lowercase().contains(&q)).unwrap_or(false)
            }
        }).map(|(i,_)|i).collect()
    }

    #[test]
    fn clipboard_cold_query_exact_lossy_unicode_ascii_and_image_parity() {
        let rows: &[(&[u8],bool)] = &[
            (b"",false), (b"Alpha ALPHA aLpHa",false), (b"ababABABaba",false),
            (b"\0a\0B\n",false), ("Café CAFÉ Σ ΟΣ Ι İ K".as_bytes(),false),
            (b"f\xffOO\xf0\x80\x80bar",false), (b"\xed\xa0\x80\x80",false),
            (b"not image text",true), (b"PNG image bytes",false),
        ];
        let mut c=Clipboard::default();
        for &(bytes,image) in rows {
            c.history.push_back(ClipboardBlob::owned(Arc::new(bytes.to_vec())));
            c.images.push_back(image);
        }
        for q in ["","a","ALPHA","aba","ababABABA","\0","\0B\n","Café","CAFÉ",
            "Σ","Ος","İ","i\u{307}","K","K","�","�bar","foo","F�OO","IMAGE","png",
            "not image","image png","missing","alpha alpha alpha alpha"] {
            assert_eq!(c.matching(q),previous(&c,q),"query={q:?}");
        }
        // Deterministic small-pattern differential, including overlapping
        // repeated borders, ASCII case and embedded zero bytes.
        let alphabet=[b'a',b'A',b'b',b'B',0];
        let mut rows=Vec::new();
        for n in 0..625 {
            let mut value=n;
            let h=(0..4).map(|_|{let byte=alphabet[value%5];value/=5;byte}).collect::<Vec<_>>();
            rows.push(h);
        }
        for n in 0..125 {
            let mut value=n;
            let q=(0..3).map(|_|{let byte=alphabet[value%5];value/=5;byte}).collect::<Vec<_>>();
            let q=String::from_utf8(q).unwrap().to_lowercase();
            let needle=AsciiNeedle::new(q.as_bytes());
            for row in &rows {
                assert_eq!(needle.contains(row),String::from_utf8_lossy(row).to_lowercase().contains(&q));
            }
        }
    }

    #[test]
    fn clipboard_cold_query_repeated_prefix_is_linear_and_exact() {
        let mut haystack=vec![b'A';1_048_576];
        let mut pattern=vec![b'a';4096];pattern.push(b'b');
        let needle=AsciiNeedle::new(&pattern);
        let q=std::str::from_utf8(&pattern).unwrap();
        assert_eq!(needle.find::<true>(&haystack),String::from_utf8_lossy(&haystack).to_lowercase().contains(q));
        let missed=needle.comparisons.get();
        assert!(missed <= 2*haystack.len(),"{missed}");
        *haystack.last_mut().unwrap()=b'B';
        needle.comparisons.set(0);
        assert_eq!(needle.find::<true>(&haystack),String::from_utf8_lossy(&haystack).to_lowercase().contains(q));
        let hit=needle.comparisons.get();
        assert!(hit <= 2*haystack.len(),"{hit}");
        eprintln!("clipboard ASCII adversarial bytes={}, needle={}, comparisons miss={missed}, hit={hit}",haystack.len(),pattern.len());
    }
}

#[test]
fn history_search() {
    let mut c = Clipboard::default();
    c.copy_typed(b"Alpha".to_vec(), false);
    c.copy_typed(b"Beta".to_vec(), false);
    assert_eq!(c.matching("ALPHA"), vec![1]);
}


#[cfg(test)]
mod workspace_bank_tests {
    use super::*;

    #[test]
    fn workspace_ids_are_bounded_and_bijective() {
        for bank in [WorkspaceBank::Normal, WorkspaceBank::Special] {
            for slot in 0..workspaces_per_bank() {
                let absolute = bank.index(slot).unwrap();
                assert_eq!(WorkspaceBank::of(absolute), Some(bank));
                assert_eq!(WorkspaceBank::slot_of(absolute), Some(slot));
            }
            assert_eq!(bank.index(workspaces_per_bank()), None);
        }
        assert_eq!(WorkspaceBank::of(workspace_count()), None);
        assert_eq!(WorkspaceBank::slot_of(usize::MAX), None);
    }

    #[test]
    fn independent_bank_memory_and_same_number_toggle() {
        let mut selection=WorkspaceSelection::default();
        assert_eq!(selection.other_target(0), Some(5));
        assert!(selection.select(3));
        assert_eq!(selection.other_target(3), Some(5));
        assert!(selection.select(5));
        assert!(selection.select(7));
        assert_eq!(selection.other_target(7), Some(3));
        assert_eq!(selection.relative_target(7, 2), Some(5));
        assert!(selection.select(3));
        assert_eq!(selection.relative_target(3, 3), Some(0));
        assert_eq!(selection.other_target(3), Some(7));
        assert_eq!(selection.previous(WorkspaceBank::Special), 5);
        let snapshot=selection;
        assert!(!selection.select(workspace_count()));
        assert_eq!(selection, snapshot);
    }

    #[test]
    fn all_number_keys_including_zero_have_unique_slots(){
        for n in 1..=9{assert_eq!(workspace_digit(0x30+n),Some((n-1) as usize));}
        assert_eq!(workspace_digit(0x30),Some(9));
        assert_eq!(workspace_digit(0x2f),None);assert_eq!(workspace_digit(0x3a),None);
    }
    #[test]
    fn workspace_ids_append_without_reinterpreting_legacy_or_configured_slots(){
        for count in [10,11,32,MAX_WORKSPACES_PER_BANK]{
            for bank in [WorkspaceBank::Normal,WorkspaceBank::Special]{
                for slot in 0..count{
                    let id=bank.index_count(slot,count).unwrap();
                    assert!(id<2*count);
                    assert_eq!(WorkspaceBank::of_count(id,count),Some(bank));
                    assert_eq!(WorkspaceBank::slot_of_count(id,count),Some(slot));
                    assert_eq!(bank.index_count(slot,MAX_WORKSPACES_PER_BANK),Some(id));
                }
            }
            assert_eq!(WorkspaceBank::of_count(2*count,count),None);
        }
        assert_eq!(WorkspaceBank::Normal.index(4),Some(4));
        assert_eq!(WorkspaceBank::Special.index(0),Some(5));
        assert_eq!(WorkspaceBank::Special.index(4),Some(9));
        assert_eq!(WorkspaceBank::Normal.index(9),Some(18));
        assert_eq!(WorkspaceBank::Special.index(9),Some(19));
    }

    #[test]
    fn relative_cycle_never_crosses_bank_and_handles_large_delta() {
        let selection=WorkspaceSelection::default();
        assert_eq!(selection.cycle_target(0, -1), Some(18));
        assert_eq!(selection.cycle_target(4, 1), Some(10));
        assert_eq!(selection.cycle_target(18, 1), Some(0));
        assert_eq!(selection.cycle_target(5, -1), Some(19));
        assert_eq!(selection.cycle_target(9, 1), Some(11));
        assert_eq!(selection.cycle_target(19, 1), Some(5));
        assert_eq!(selection.cycle_target(6, i32::MAX), Some(17));
        assert_eq!(selection.cycle_target(0, i32::MIN), Some(2));
        assert_eq!(selection.relative_target(5, 5), Some(11));
        assert_eq!(selection.relative_target(5, workspaces_per_bank()), None);
        assert_eq!(selection.other_target(workspace_count()), None);
    }
}
