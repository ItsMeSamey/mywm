//! Clipboard image history can be cold without losing durable bytes.
//! Only the active Wayland selection owns an independent payload Arc.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub const HOT_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub type Bytes = Arc<Vec<u8>>;
pub type Blob = Arc<ClipboardBlob>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Meta {
    pub len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<[u8; 32]>,
}
#[derive(Debug)]
pub(crate) struct Disk {
    pub id: u64,
    pub path: PathBuf,
    pub meta: Meta,
}
#[derive(Debug, Default)]
struct State {
    hot: Option<Bytes>,
    disk: Option<Arc<Disk>>,
    committed: bool,
}
#[derive(Debug)]
pub struct ClipboardBlob {
    len: usize,
    state: Mutex<State>,
}
pub(crate) fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
fn open(path: &Path) -> io::Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::other("clipboard blob is not a regular file"));
    }
    Ok(f)
}
impl ClipboardBlob {
    pub fn owned(bytes: Bytes) -> Blob {
        Arc::new(Self::owned_value(bytes))
    }
    fn owned_value(bytes: Bytes) -> Self {
        Self {
            len: bytes.len(),
            state: Mutex::new(State {
                hot: Some(bytes),
                ..State::default()
            }),
        }
    }
    pub(crate) fn stored(disk: Disk, hot: Option<Bytes>) -> Blob {
        Arc::new(Self {
            len: disk.meta.len,
            state: Mutex::new(State {
                hot,
                disk: Some(Arc::new(disk)),
                committed: true,
            }),
        })
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn hot(&self) -> Option<Bytes> {
        self.state.lock().unwrap().hot.clone()
    }
    pub fn with_hot<T>(&self, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
        let state = self.state.lock().unwrap();
        state.hot.as_ref().map(|bytes| f(bytes))
    }
    pub(crate) fn disk(&self) -> Option<(Arc<Disk>, bool)> {
        let state = self.state.lock().unwrap();
        state.disk.clone().map(|disk| (disk, state.committed))
    }
    pub(crate) fn stage(&self, disk: Disk) {
        let mut state = self.state.lock().unwrap();
        state.disk = Some(Arc::new(disk));
        state.committed = false;
    }
    pub(crate) fn commit(&self, id: u64) {
        let mut state = self.state.lock().unwrap();
        if state.disk.as_ref().is_some_and(|disk| disk.id == id) {
            state.committed = true;
        }
    }
    // Never discard a payload until the durable index references it.
    pub(crate) fn cool(&self) {
        let Some((disk, true)) = self.disk() else {
            return;
        };
        // Check the durable file only at the one-time hot→cold transition,
        // not on every subsequently unchanged index commit.
        let present = std::fs::symlink_metadata(&disk.path).ok().is_some_and(|m| {
            m.is_file() && !m.file_type().is_symlink() && m.len() == self.len as u64
        });
        let mut state = self.state.lock().unwrap();
        if state.committed && state.disk.as_ref().is_some_and(|d| Arc::ptr_eq(d, &disk)) {
            if present {
                state.hot = None;
            } else {
                state.committed = false;
            }
        }
    }
    pub fn remember(&self, bytes: &Bytes) {
        if bytes.len() == self.len {
            self.state.lock().unwrap().hot = Some(bytes.clone());
        }
    }
    // Cold preview loads do not populate the hot cache. The result belongs
    // only to the selected clipboard or bounded preview worker.
    pub fn load(&self) -> io::Result<Bytes> {
        if let Some(bytes) = self.hot() {
            return Ok(bytes);
        }
        let (disk, _) = self
            .disk()
            .ok_or_else(|| io::Error::other("clipboard payload unavailable"))?;
        if disk.meta.len == 0 || disk.meta.len > crate::policy::HISTORY_BYTES {
            return Err(io::Error::other("invalid clipboard blob size"));
        }
        let f = open(&disk.path)?;
        if f.metadata()?.len() != disk.meta.len as u64 {
            return Err(io::Error::other("clipboard blob size changed"));
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(
                disk.meta
                    .len
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("clipboard blob too large"))?,
            )
            .map_err(io::Error::other)?;
        f.take(disk.meta.len as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() != disk.meta.len
            || disk
                .meta
                .digest
                .is_some_and(|expected| digest(&bytes) != expected)
        {
            return Err(io::Error::other("clipboard blob damaged"));
        }
        Ok(Arc::new(bytes))
    }
    // Same-size cold images are uncommon. Hash the candidate once only
    // when needed, then verify equality byte-for-byte on an actual match.
    pub(crate) fn matches(&self, bytes: &[u8], candidate_hash: &mut Option<[u8; 32]>) -> bool {
        if bytes.len() != self.len {
            return false;
        }
        if let Some(hot) = self.hot() {
            return hot.as_slice() == bytes;
        }
        if let Some((disk, _)) = self.disk() {
            if let Some(expected) = disk.meta.digest {
                if *candidate_hash.get_or_insert_with(|| digest(bytes)) != expected {
                    return false;
                }
            }
            let Ok(mut f) = open(&disk.path) else {
                return false;
            };
            if f.metadata().map(|m| m.len()).ok() != Some(self.len as u64) {
                return false;
            }
            let mut chunk = [0u8; 32768];
            for piece in bytes.chunks(chunk.len()) {
                if f.read_exact(&mut chunk[..piece.len()]).is_err()
                    || piece != &chunk[..piece.len()]
                {
                    return false;
                }
            }
            let mut end = [0u8; 1];
            return f.read(&mut end).ok() == Some(0);
        }
        false
    }
}
impl PartialEq for ClipboardBlob {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || match (self.load(), other.load()) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            }
    }
}
impl Eq for ClipboardBlob {}
// Legacy JSON and binary snapshots retain their byte-array format. The
// normal blob writer uses metadata/index and never serializes cold bytes.
impl Serialize for ClipboardBlob {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.load().map_err(serde::ser::Error::custom)?.serialize(s)
    }
}
impl<'de> Deserialize<'de> for ClipboardBlob {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::owned_value(Arc::new(Vec::<u8>::deserialize(d)?)))
    }
}
