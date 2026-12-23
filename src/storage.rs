use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::Path,
};

pub fn load<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

pub fn save<T: Serialize + ?Sized>(path: &Path, value: &T) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut file = tempfile::Builder::new()
        .prefix(".history-")
        .tempfile_in(parent)?;
    {
        let mut buffer = io::BufWriter::new(&mut file);
        serde_json::to_writer(&mut buffer, value).map_err(io::Error::other)?;
        buffer.flush()?;
    }
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    File::open(parent)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Notifications;
    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notices");
        let mut n: Notifications = load(&path).unwrap();
        n.push("one".into(), "body".into());
        n.push("two".into(), "body".into());
        n.dismiss(1);
        save(&path, &n).unwrap();
        let mut n: Notifications = load(&path).unwrap();
        assert_eq!(n.history[0].id, 1);
        assert_eq!(n.active[0].id, 2);
        assert_eq!(n.push("three".into(), "".into()), 3);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

pub fn state_path(name: &str) -> io::Result<std::path::PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/state"))
        })
        .map(|p| p.join("mywm").join(name))
        .ok_or_else(|| io::Error::other("no state directory"))
}

/// Binary clipboard snapshot, avoiding JSON's byte-array expansion.
pub fn save_clipboard(path: &Path, c: &crate::policy::Clipboard) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut w = io::BufWriter::new(&mut file);
        w.write_all(b"MWCL\x01")?;
        w.write_all(&(c.history.len() as u32).to_le_bytes())?;
        for (i, b) in c.history.iter().enumerate() {
            w.write_all(&[c.is_image(i) as u8])?;
            w.write_all(&(b.len() as u64).to_le_bytes())?;
            w.write_all(b)?;
        }
        w.flush()?;
    }
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    File::open(parent)?.sync_all()
}
pub fn load_clipboard(path: &Path) -> io::Result<crate::policy::Clipboard> {
    use std::io::Read;
    let mut r = io::BufReader::new(File::open(path)?);
    let mut magic = [0; 5];
    r.read_exact(&mut magic)?;
    if &magic != b"MWCL\x01" {
        return Err(io::Error::other("invalid clipboard header"));
    }
    let mut count = [0; 4];
    r.read_exact(&mut count)?;
    let count = u32::from_le_bytes(count) as usize;
    if count > crate::policy::HISTORY_COUNT {
        return Err(io::Error::other("invalid clipboard count"));
    }
    let mut c = crate::policy::Clipboard::default();
    for _ in 0..count {
        let mut flag = [0];
        let mut len = [0; 8];
        r.read_exact(&mut flag)?;
        r.read_exact(&mut len)?;
        let len = u64::from_le_bytes(len);
        if len > 100_000_000 || flag[0] > 1 {
            return Err(io::Error::other("invalid clipboard entry"));
        }
        let mut b = vec![0; len as usize];
        r.read_exact(&mut b)?;
        c.history.push_back(std::sync::Arc::new(b));
        c.images.push_back(flag[0] == 1);
    }
    c.prune();
    Ok(c)
}
#[cfg(test)]
mod binary_tests {
    use super::*;
    #[test]
    fn clipboard_binary_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("clipboard.bin");
        let mut c = crate::policy::Clipboard::default();
        c.copy(b"hello".to_vec());
        c.copy_typed(vec![255; 10000], true);
        save_clipboard(&p, &c).unwrap();
        assert_eq!(fs::metadata(&p).unwrap().len(), 10032);
        let r = load_clipboard(&p).unwrap();
        assert_eq!(r.history, c.history);
        assert_eq!(r.images, c.images);
    }
}

type BlobRef = (u64, bool);
#[derive(Serialize, serde::Deserialize)]
#[serde(untagged)]
enum ClipboardIndex {
    Snapshot {
        history: Vec<BlobRef>,
        current: Option<BlobRef>,
    },
    Legacy(Vec<BlobRef>),
}
impl Default for ClipboardIndex {
    fn default() -> Self {
        Self::Legacy(Vec::new())
    }
}

/// Incremental blob store. Index replacement commits ordering atomically.
#[derive(Default)]
struct BlobStore {
    entries: Vec<(std::sync::Arc<Vec<u8>>, u64)>,
    next: u64,
}
impl BlobStore {
    fn open(path: &Path) -> io::Result<(Self, crate::policy::Clipboard)> {
        let (index, current) = match load(&path.join("index.json"))? {
            ClipboardIndex::Snapshot { history, current } => (history, current),
            ClipboardIndex::Legacy(history) => {
                let current = history.first().copied();
                (history, current)
            }
        };
        let mut entries = Vec::new();
        let mut next = 0;
        let mut clipboard = crate::policy::Clipboard::default();
        for (id, image) in index {
            next = next.max(id);
            let bytes = std::sync::Arc::new(fs::read(path.join(format!("{id}.blob")))?);
            clipboard.history.push_back(bytes.clone());
            clipboard.images.push_back(image);
            entries.push((bytes, id));
        }
        if let Some((id, image)) = current {
            let bytes = if let Some((bytes, _)) = entries.iter().find(|(_, key)| *key == id) {
                bytes.clone()
            } else {
                let bytes = std::sync::Arc::new(fs::read(path.join(format!("{id}.blob")))?);
                entries.push((bytes.clone(), id));
                bytes
            };
            clipboard.current = Some((bytes, image));
        }
        clipboard.prune();
        // Include orphan IDs from an interrupted commit.
        if let Ok(files) = fs::read_dir(path) {
            for f in files.flatten() {
                if let Some(id) = f
                    .file_name()
                    .to_str()
                    .and_then(|s| s.strip_suffix(".blob"))
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    next = next.max(id);
                }
            }
        }
        Ok((Self { entries, next }, clipboard))
    }
    fn commit(&mut self, path: &Path, c: &crate::policy::Clipboard) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        let mut entries = Vec::new();
        let mut index = Vec::new();
        let mut ids: std::collections::HashMap<*const Vec<u8>, u64> = self
            .entries
            .iter()
            .map(|(b, id)| (std::sync::Arc::as_ptr(b), *id))
            .collect();
        let history = c
            .history
            .iter()
            .enumerate()
            .map(|(i, b)| (b, c.is_image(i)));
        for (b, image) in history.chain(c.current.iter().map(|(b, image)| (b, *image))) {
            let id = if let Some(id) = ids.get(&std::sync::Arc::as_ptr(b)) {
                *id
            } else if let Some((_, id)) = self
                .entries
                .iter()
                .find(|(old, _)| std::sync::Arc::ptr_eq(old, b) || old.as_ref() == b.as_ref())
            {
                *id
            } else {
                self.next += 1;
                let id = self.next;
                let mut f = tempfile::NamedTempFile::new_in(path)?;
                f.write_all(b)?;
                f.as_file().sync_all()?;
                f.persist(path.join(format!("{id}.blob")))
                    .map_err(|e| e.error)?;
                id
            };
            ids.insert(std::sync::Arc::as_ptr(b), id);
            entries.push((b.clone(), id));
            index.push((id, image));
        }

        let keep: std::collections::HashSet<_> = index.iter().map(|(id, _)| *id).collect();
        let current = c.current.as_ref().and_then(|_| index.pop());
        save(
            &path.join("index.json"),
            &ClipboardIndex::Snapshot {
                history: index,
                current,
            },
        )?;
        for f in fs::read_dir(path)?.flatten() {
            if let Some(id) = f
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".blob"))
                .and_then(|s| s.parse::<u64>().ok())
            {
                if !keep.contains(&id) {
                    let _ = fs::remove_file(f.path());
                }
            }
        }
        self.entries = entries;
        Ok(())
    }
}
#[cfg(test)]
fn load_clipboard_blobs(path: &Path) -> io::Result<crate::policy::Clipboard> {
    Ok(BlobStore::open(path)?.1)
}
/// One writer with at most one pending snapshot; shutdown drains the queue.
pub struct SnapshotWriter<T> {
    pending: std::sync::Arc<(std::sync::Mutex<(Option<T>, bool)>, std::sync::Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}
pub type ClipboardWriter = SnapshotWriter<crate::policy::Clipboard>;
impl ClipboardWriter {
    pub fn open(path: std::path::PathBuf) -> io::Result<(crate::policy::Clipboard, Self)> {
        let (mut store, clipboard) = BlobStore::open(&path)?;
        Ok((
            clipboard,
            Self::start(move || move |c| store.commit(&path, c)),
        ))
    }
}
impl<T: Clone + Send + 'static> SnapshotWriter<T> {
    pub fn start<F: FnMut(&T) -> io::Result<()>>(
        init: impl FnOnce() -> F + Send + 'static,
    ) -> Self {
        let pending = std::sync::Arc::new((
            std::sync::Mutex::new((None::<T>, false)),
            std::sync::Condvar::new(),
        ));
        let shared = pending.clone();
        let worker = std::thread::spawn(move || {
            let mut write = init();
            loop {
                let (lock, cv) = &*shared;
                let mut slot = lock.lock().unwrap();
                while slot.0.is_none() && !slot.1 {
                    slot = cv.wait(slot).unwrap();
                }
                let Some(c) = slot.0.take() else {
                    break;
                };
                drop(slot);
                if let Err(e) = write(&c) {
                    eprintln!("snapshot save: {e}");
                }
            }
        });
        Self {
            pending,
            worker: Some(worker),
        }
    }
    pub fn submit(&self, c: &T) {
        let (lock, cv) = &*self.pending;
        lock.lock().unwrap().0 = Some(c.clone());
        cv.notify_one();
    }
}
impl<T> Drop for SnapshotWriter<T> {
    fn drop(&mut self) {
        let (lock, cv) = &*self.pending;
        lock.lock().unwrap().1 = true;
        cv.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
#[cfg(test)]
mod writer_tests {
    use super::*;
    #[test]
    fn shutdown_flushes_latest() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("clipboard.bin");
        let writer = ClipboardWriter::open(p.clone()).unwrap().1;
        let mut c = crate::policy::Clipboard::default();
        for i in 0u32..100 {
            c.copy(i.to_le_bytes().to_vec());
            writer.submit(&c);
        }
        drop(writer);
        let r = load_clipboard_blobs(&p).unwrap();
        assert_eq!(r.history, c.history);
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;
    #[test]
    fn unchanged_blob_is_reused() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let (mut store, _) = BlobStore::open(p).unwrap();
        let mut c = crate::policy::Clipboard::default();
        c.copy_typed(vec![1; 1024], true);
        store.commit(p, &c).unwrap();
        let (loaded, view) = BlobStore::open(p).unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &loaded.entries[0].0,
            &view.history[0]
        ));
        let old = store.entries[0].1;
        c.copy(b"new".to_vec());
        store.commit(p, &c).unwrap();
        assert_eq!(store.entries[1].1, old);
        assert_eq!(load_clipboard_blobs(p).unwrap().history, c.history);
        c.history.pop_back();
        c.images.pop_back();
        store.commit(p, &c).unwrap();
        assert!(!p.join(format!("{old}.blob")).exists());
    }
}

#[test]
fn active_clipboard_survives_migration_pruning_and_clear() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("1.blob"), b"text").unwrap();
    save(&p.join("index.json"), &vec![(1, false)]).unwrap();
    let (mut c, writer) = ClipboardWriter::open(p.into()).unwrap();
    let (text, image) = c.current.as_ref().unwrap();
    assert!(!image && std::sync::Arc::ptr_eq(text, &c.history[0]));
    c.copy_typed(vec![137, 80, 78, 71], true);
    writer.submit(&c);
    drop(writer);
    let (mut c, writer) = ClipboardWriter::open(p.into()).unwrap();
    assert_eq!(c.history.len(), 2);
    assert!(std::sync::Arc::ptr_eq(
        &c.current.as_ref().unwrap().0,
        &c.history[0]
    ));
    c.history.pop_front();
    c.images.pop_front();
    writer.submit(&c);
    drop(writer);
    let (mut c, writer) = ClipboardWriter::open(p.into()).unwrap();
    assert_eq!(
        c.current,
        Some((std::sync::Arc::new(vec![137, 80, 78, 71]), true))
    );
    c.current = None;
    writer.submit(&c);
    drop(writer);
    let c = load_clipboard_blobs(p).unwrap();
    assert!(c.current.is_none());
    assert_eq!(c.history[0].as_slice(), b"text");
    assert!(!p.join("2.blob").exists());
}
