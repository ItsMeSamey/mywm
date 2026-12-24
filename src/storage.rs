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
            w.write_all(&b.load()?)?;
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
        c.history.push_back(crate::clipboard_blob::ClipboardBlob::owned(std::sync::Arc::new(b)));
        c.images.push_back(flag[0] == 1);
    }
    c.normalize_duplicates();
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
use crate::clipboard_blob::{Blob, ClipboardBlob, Disk, Meta};
type Metadata = std::collections::BTreeMap<u64,Meta>;
#[derive(Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(untagged)]
enum ClipboardIndex {
    Snapshot {
        history: Vec<BlobRef>,
        current: Option<BlobRef>,
        #[serde(default,skip_serializing_if="Vec::is_empty")]
        images: Vec<(u64,Meta)>,
    },
    Legacy(Vec<BlobRef>),
}
impl Default for ClipboardIndex {
    fn default() -> Self { Self::Legacy(Vec::new()) }
}

/// Immutable incremental blob store. Only metadata and weak identity leases
/// live in the writer after a commit; old PNG payloads need not stay in RAM.
#[derive(Default)]
struct BlobStore {
    entries: std::collections::HashMap<u64,smallvec::SmallVec<[std::sync::Weak<ClipboardBlob>;1]>>,
    next: u64,
    last_index: Option<ClipboardIndex>,
    normalized: bool,
}
impl BlobStore {
    fn open(path: &Path) -> io::Result<(Self, crate::policy::Clipboard)> {
        let last_index: ClipboardIndex = load(&path.join("index.json"))?;
        let (index, current, metadata) = match last_index.clone() {
            ClipboardIndex::Snapshot { history, current, images } => (history, current, images.into_iter().collect::<Metadata>()),
            ClipboardIndex::Legacy(history) => {
                let current = history.first().copied();
                (history, current, Metadata::new())
            }
        };
        let mut store=Self{last_index:Some(last_index),..Self::default()};
        let mut entries:std::collections::HashMap<(u64,bool),Blob>=Default::default();
        let mut clipboard=crate::policy::Clipboard::default();
        let mut make = |id:u64,image:bool|->io::Result<Blob>{
            if let Some(blob)=entries.get(&(id,image)){return Ok(blob.clone());}
            store.next=store.next.max(id);
            let file=path.join(format!("{id}.blob"));
            // Legacy image entries have no checksum yet. Keep the original
            // reference even if a file is missing; a failed cold load is an
            // unavailable item, not permission to discard the whole history.
            let meta=metadata.get(&id).cloned().unwrap_or_else(||Meta{
                len:fs::symlink_metadata(&file).ok().filter(|m|m.is_file()&&!m.file_type().is_symlink())
                    .and_then(|m|usize::try_from(m.len()).ok()).unwrap_or(0),
                digest:None,
            });
            let hot=if image{None}else{Some(std::sync::Arc::new(fs::read(&file)?))};
            let blob=ClipboardBlob::stored(Disk{id,path:file,meta},hot);
            store.track(id,&blob);entries.insert((id,image),blob.clone());
            Ok(blob)
        };
        for (id,image) in index {
            clipboard.history.push_back(make(id,image)?);clipboard.images.push_back(image);
        }
        if let Some((id,image))=current{
            let blob=make(id,image)?;
            match blob.load(){Ok(bytes)=>clipboard.set_current(blob,bytes,image),Err(e) if image=>eprintln!("clipboard current image unavailable: {e}"),Err(e)=>return Err(e)}
        }
        drop(make);
        store.normalized=clipboard.normalize_duplicates();
        clipboard.prune();
        // Reserve orphan IDs from an interrupted prior commit without deleting
        // any files during open/migration.
        if let Ok(files)=fs::read_dir(path){
            for f in files.flatten(){if let Some(id)=blob_id(&f.file_name()){store.next=store.next.max(id);}}
        }
        Ok((store,clipboard))
    }
    fn track(&mut self,id:u64,blob:&Blob){
        let refs=self.entries.entry(id).or_default();
        let weak=std::sync::Arc::downgrade(blob);
        refs.retain(|w|w.strong_count()>0);
        if !refs.iter().any(|w|w.ptr_eq(&weak)){refs.push(weak);}
    }
    fn ensure(&mut self,path:&Path,blob:&Blob,image:bool)->io::Result<ArcDisk>{
        if let Some((disk,committed))=blob.disk(){
            let hot=blob.hot();
            // No metadata I/O for the thousands of unchanged cold entries.
            // Only a pending stage or resident image being committed can
            // require repair before its in-memory payload is discarded.
            let same_store=disk.path.parent()==Some(path);
            if same_store&&committed&&(!image||hot.is_none()||disk.meta.digest.is_some()){
                self.track(disk.id,blob);return Ok(disk);
            }
            let present=same_store&&fs::symlink_metadata(&disk.path).ok().is_some_and(|m|m.is_file()&&!m.file_type().is_symlink()&&m.len()==disk.meta.len as u64);
            if present{
                self.track(disk.id,blob);
                // Enrich legacy image metadata on its first resident use;
                // do not read old cold images eagerly or rewrite their blob.
                if image&&disk.meta.digest.is_none(){if let Some(bytes)=hot{
                    blob.stage(Disk{id:disk.id,path:disk.path.clone(),meta:Meta{len:bytes.len(),digest:blob.fingerprint().or_else(||Some(crate::clipboard_blob::digest(&bytes)))}});
                    return Ok(blob.disk().unwrap().0);
                }}
                return Ok(disk);
            }
        }
        let bytes=blob.load()?;
        self.next=self.next.checked_add(1).ok_or_else(||io::Error::other("clipboard ID exhausted"))?;
        let id=self.next;let location=path.join(format!("{id}.blob"));
        let mut f=tempfile::NamedTempFile::new_in(path)?;
        f.write_all(&bytes)?;f.as_file().sync_all()?;
        f.persist_noclobber(&location).map_err(|e|e.error)?;
        // A successful fsync/persist can be reused on index-write retry,
        // but is not sufficient to discard the in-memory payload.
        blob.stage(Disk{id,path:location,meta:Meta{len:bytes.len(),
            digest:if image{blob.fingerprint().or_else(||Some(crate::clipboard_blob::digest(&bytes)))}else{None}}});
        self.track(id,blob);
        Ok(blob.disk().unwrap().0)
    }
    fn commit(&mut self,path:&Path,c:&crate::policy::Clipboard)->io::Result<()>{
        fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        let mut history=Vec::with_capacity(c.history.len());let mut images=Metadata::new();
        let mut staged=Vec::with_capacity(c.history.len()+1);
        for (i,blob) in c.history.iter().enumerate(){
            let image=c.is_image(i);let disk=self.ensure(path,blob,image)?;
            if image{images.insert(disk.id,disk.meta.clone());}
            history.push((disk.id,image));staged.push((blob.clone(),disk.id));
        }
        let active=c.active_blob();
        let current=if let Some((blob,image))=&active{
            let disk=self.ensure(path,blob,*image)?;
            if *image{images.insert(disk.id,disk.meta.clone());}
            staged.push((blob.clone(),disk.id));Some((disk.id,*image))
        }else{None};
        let keep:std::collections::HashSet<_>=history.iter().chain(current.iter()).map(|(id,_)|*id).collect();
        let index=ClipboardIndex::Snapshot{history,current,images:images.into_iter().collect()};
        if self.last_index.as_ref()!=Some(&index) {
            save(&path.join("index.json"),&index)?;
            self.last_index=Some(index);
        }
        // Durability barrier: on any save failure all pending images stay hot
        // and the previous committed index remains authoritative.
        for (blob,id) in &staged{blob.commit(*id);}
        let mut remaining=crate::clipboard_blob::HOT_IMAGE_BYTES;
        for (i,blob) in c.history.iter().enumerate(){
            if !c.is_image(i) || active.as_ref().is_some_and(|(b,_)|std::sync::Arc::ptr_eq(b,blob)){continue;}
            if let Some(bytes)=blob.hot(){
                if bytes.capacity()<=remaining{remaining-=bytes.capacity();}else{blob.cool();}
            }
        }
        drop(staged);
        // A removed history item may still be held by a queued preview,
        // active selection, or later snapshot. Defer unlink while any such
        // Arc exists; stale files remain harmless and are retried next commit.
        if let Ok(files)=fs::read_dir(path){for f in files.flatten(){
            if let Some(id)=blob_id(&f.file_name()){
                if !keep.contains(&id)&&!self.entries.get(&id).is_some_and(|refs|refs.iter().any(|w|w.strong_count()>0)){
                    if fs::remove_file(f.path()).is_ok(){self.entries.remove(&id);}
                }
            }
        }}
        // Externally removed or previously failed-to-unlink files need no
        // dead weak bookkeeping. A later directory scan can still reap
        // any orphan that remains, while live readers keep their lease.
        self.entries.retain(|id,refs|keep.contains(id)||refs.iter().any(|w|w.strong_count()>0));
        Ok(())
    }
}
type ArcDisk=std::sync::Arc<Disk>;
fn blob_id(name:&std::ffi::OsStr)->Option<u64>{
    name.to_str()?.strip_suffix(".blob")?.parse().ok()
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
        let normalized=store.normalized;
        let writer=Self::start(move || move |c| store.commit(&path, c));
        if normalized { writer.submit(&clipboard); }
        Ok((clipboard,writer))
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
        let worker = crate::worker::spawn(move || {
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
        self.submit_owned(c.clone());
    }
    pub fn submit_owned(&self, c: T) {
        let (lock, cv) = &*self.pending;
        lock.lock().unwrap().0 = Some(c);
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
        assert!(std::sync::Arc::ptr_eq(&loaded.entries.values().next().unwrap().first().unwrap().upgrade().unwrap(), &view.history[0]));
        drop(view);drop(loaded);
        let old = c.history[0].disk().unwrap().0.id;
        c.copy(b"new".to_vec());
        store.commit(p, &c).unwrap();
        assert_eq!(c.history[1].disk().unwrap().0.id, old);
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
    assert!(!image && std::sync::Arc::ptr_eq(text, &c.history[0].load().unwrap()));
    c.copy_typed(vec![137, 80, 78, 71], true);
    writer.submit(&c);
    drop(writer);
    let (mut c, writer) = ClipboardWriter::open(p.into()).unwrap();
    assert_eq!(c.history.len(), 2);
    assert!(std::sync::Arc::ptr_eq(
        &c.current.as_ref().unwrap().0,
        &c.history[0].load().unwrap()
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
    c.clear_current();
    writer.submit(&c);
    drop(writer);
    let c = load_clipboard_blobs(p).unwrap();
    assert!(c.current.is_none());
    assert_eq!(c.history[0].load().unwrap().as_slice(), b"text");
    assert!(!p.join("2.blob").exists());
}

#[cfg(test)]
mod cold_clipboard_tests {
    use super::*;
    use crate::{clipboard_blob::HOT_IMAGE_BYTES,policy::Clipboard};
    use std::os::unix::fs::MetadataExt;
    fn image(n:u8,size:usize)->Vec<u8>{let mut bytes=vec![n;size];bytes[0]=137;bytes}
    #[test]
    fn cold_history_is_lazy_exact_and_reuses_blob_files(){
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        let (mut store,_)=BlobStore::open(p).unwrap();let mut c=Clipboard::default();
        let size=2*1024*1024;
        for n in 1..=8{c.copy_typed(image(n,size),true);}
        c.copy(b"Text searchable".to_vec());
        let before=c.resident_image_bytes();assert_eq!(before,8*size);
        store.commit(p,&c).unwrap();
        assert!(c.resident_image_bytes()<=HOT_IMAGE_BYTES);
        assert!(c.history.back().unwrap().hot().is_none());
        let old=c.history.back().unwrap().clone();
        let disk=old.disk().unwrap().0;
        let m=fs::metadata(&disk.path).unwrap();
        let id=disk.id;
        assert_eq!(c.matching("SEARCHABLE"),vec![0]);
        c.select_history(c.history.len()-1).unwrap();
        assert_eq!(c.current.as_ref().unwrap().0.as_slice(),&image(1,size));
        assert!(std::sync::Arc::ptr_eq(&c.history[0],&old));
        store.commit(p,&c).unwrap();
        let now=fs::metadata(&disk.path).unwrap();
        assert_eq!((m.ino(),m.mtime(),m.mtime_nsec()),(now.ino(),now.mtime(),now.mtime_nsec()));
        assert_eq!(c.history[0].disk().unwrap().0.id,id);
        let (_,restored)=BlobStore::open(p).unwrap();
        assert_eq!(restored.history.len(),9);
        assert_eq!(restored.current.as_ref().unwrap().0.as_slice(),&image(1,size));
        assert!(restored.resident_image_bytes()<=size+1);
        assert_eq!(restored.matching("image"),(0..8).filter(|i|*i!=1).chain(std::iter::once(8)).collect::<Vec<_>>());
        // Content equality dedup of a truly cold entry retains its original
        // disk ID and does not append another copy.
        let cold=restored.history.iter().find(|b|b.hot().is_none()).unwrap().clone();
        let cold_disk=cold.disk().unwrap().0;let cold_id=cold_disk.id;
        let raw=cold.load().unwrap();
        let mut restored=restored;
        let job=restored.copy_job(raw,true).unwrap();
        let prepared=std::thread::spawn(move||job.prepare()).join().unwrap();
        // Main-thread application uses only prepared identities, not an
        // extra cold read. Existing on-disk blob ID remains unchanged.
        restored.apply_prepared_copy(prepared);
        assert_eq!(restored.history.len(),9);assert_eq!(restored.history[0].disk().unwrap().0.id,cold_id);
        assert!(std::sync::Arc::ptr_eq(&restored.history[0],&cold));
    }
    #[test]
    fn failed_capture_clear_is_durable_without_rewriting_history() {
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        let (mut c,writer)=ClipboardWriter::open(p.into()).unwrap();
        c.copy(b"previous clipboard".to_vec());writer.submit(&c);drop(writer);
        let (mut restored,writer)=ClipboardWriter::open(p.into()).unwrap();
        let disk=restored.history[0].disk().unwrap().0;
        let before=fs::metadata(&disk.path).unwrap();
        // The real selection-admission path enqueues the clear before
        // starting capture. A subsequent failed/superseding action does
        // not need to receive a terminal capture event to persist it.
        assert!(restored.invalidate_current());writer.submit(&restored);
        assert!(!restored.invalidate_current());
        assert!(restored.copy_job(std::sync::Arc::new(Vec::new()),true).is_none());
        assert!(restored.select_history(usize::MAX).is_err());
        drop(writer);
        let (_,restored)=BlobStore::open(p).unwrap();
        assert!(restored.current.is_none());
        assert_eq!(restored.history.len(),1);
        assert_eq!(restored.history[0].load().unwrap().as_slice(),b"previous clipboard");
        let after=fs::metadata(&disk.path).unwrap();
        assert_eq!((before.ino(),before.mtime(),before.mtime_nsec()),
                   (after.ino(),after.mtime(),after.mtime_nsec()));
    }
    #[test]
    fn old_duplicate_rows_normalize_on_restore_without_blob_rewrites() {
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        for (id,bytes) in [(1,b"\n\n".as_slice()),(2,b"other"),(3,b"\n\n"),(4,b"\r\n\r\n")] {
            fs::write(p.join(format!("{id}.blob")),bytes).unwrap();
        }
        let image_bytes=image(8,HOT_IMAGE_BYTES+1);
        fs::write(p.join("5.blob"),&image_bytes).unwrap();
        fs::write(p.join("6.blob"),&image_bytes).unwrap();
        // Attack/collision fixture: same digest metadata but unequal contents.
        fs::write(p.join("7.blob"),image(9,HOT_IMAGE_BYTES+1)).unwrap();
        let meta=Meta{len:image_bytes.len(),digest:Some(crate::clipboard_blob::digest(&image_bytes))};
        save(&p.join("index.json"),&ClipboardIndex::Snapshot{
            history:vec![(3,false),(5,true),(2,false),(6,true),(7,true),(1,false),(4,false)],
            current:Some((1,false)),images:vec![(5,meta.clone()),(6,meta.clone()),(7,meta)],
        }).unwrap();
        let old=fs::metadata(p.join("3.blob")).unwrap();
        let (mut c,writer)=ClipboardWriter::open(p.into()).unwrap();
        assert_eq!(c.history.len(),5);
        assert_eq!(c.history[0].disk().unwrap().0.id,3);
        assert_eq!(c.history[1].disk().unwrap().0.id,5);
        assert_eq!(c.history[3].disk().unwrap().0.id,7);
        assert_eq!(c.current.as_ref().unwrap().0.as_slice(),b"\n\n");
        assert!(std::sync::Arc::ptr_eq(&c.active_blob().unwrap().0,&c.history[0]));
        assert!(c.history[1].hot().is_none());
        assert!(c.history[3].hot().is_none());
        drop(writer); // queued migration durably flushes.
        let now=fs::metadata(p.join("3.blob")).unwrap();
        assert_eq!((old.ino(),old.mtime(),old.mtime_nsec()),(now.ino(),now.mtime(),now.mtime_nsec()));
        let index=fs::metadata(p.join("index.json")).unwrap();
        let (mut store,restored)=BlobStore::open(p).unwrap();
        assert_eq!(restored.history.len(),5);assert!(!store.normalized);
        c.copy(b"\n\n".to_vec());
        store.commit(p,&c).unwrap();
        let same=fs::metadata(p.join("index.json")).unwrap();
        assert_eq!((index.ino(),index.mtime(),index.mtime_nsec()),(same.ino(),same.mtime(),same.mtime_nsec()));
    }
    #[test]
    fn failed_index_commit_keeps_hot_payload_and_reuses_staged_blob(){
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        let mut store=BlobStore::default();let mut c=Clipboard::default();
        c.copy_typed(image(5,HOT_IMAGE_BYTES+1024),true);c.clear_current();
        fs::create_dir(p.join("index.json")).unwrap();
        assert!(store.commit(p,&c).is_err());
        let old=c.history[0].disk().unwrap();assert!(!old.1);
        assert!(c.history[0].hot().is_some());let m=fs::metadata(&old.0.path).unwrap();
        fs::remove_dir(p.join("index.json")).unwrap();
        store.commit(p,&c).unwrap();assert!(c.history[0].hot().is_none());
        let now=fs::metadata(&old.0.path).unwrap();
        assert_eq!((m.ino(),m.mtime(),m.mtime_nsec()),(now.ino(),now.mtime(),now.mtime_nsec()));
        assert_eq!(c.history[0].load().unwrap().as_slice(),&image(5,HOT_IMAGE_BYTES+1024));
    }
    #[test]
    fn corrupted_cold_blob_keeps_current_and_history_across_restart(){
        use std::{fs::OpenOptions,io::{Seek,SeekFrom}};
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        let (mut store,_)=BlobStore::open(p).unwrap();let mut c=Clipboard::default();
        c.copy_typed(image(3,HOT_IMAGE_BYTES+1),true);c.copy(b"working selection".to_vec());
        store.commit(p,&c).unwrap();let old=c.history[1].clone();assert!(old.hot().is_none());
        let disk=old.disk().unwrap().0;
        let mut f=OpenOptions::new().write(true).open(&disk.path).unwrap();
        f.seek(SeekFrom::Start(4)).unwrap();f.write_all(&[55]).unwrap();f.sync_all().unwrap();
        assert!(c.select_history(1).is_err());assert_eq!(c.current.as_ref().unwrap().0.as_slice(),b"working selection");
        assert!(std::sync::Arc::ptr_eq(&c.history[1],&old));
        let (mut store,mut restored)=BlobStore::open(p).unwrap();
        assert_eq!(restored.history.len(),2);assert!(restored.select_history(1).is_err());
        assert_eq!(restored.current.as_ref().unwrap().0.as_slice(),b"working selection");
        store.commit(p,&restored).unwrap();assert!(disk.path.exists());
    }
    #[test]
    fn explicit_history_deletion_defers_unlink_while_reader_owns_blob(){
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        let (mut store,_)=BlobStore::open(p).unwrap();let mut c=Clipboard::default();
        c.copy_typed(image(9,HOT_IMAGE_BYTES+1),true);c.clear_current();
        store.commit(p,&c).unwrap();
        let lease=c.history[0].clone();let disk=lease.disk().unwrap().0;
        c.history.clear();c.images.clear();store.commit(p,&c).unwrap();
        assert!(disk.path.exists());assert_eq!(lease.load().unwrap().as_slice(),&image(9,HOT_IMAGE_BYTES+1));
        drop(lease);store.commit(p,&c).unwrap();assert!(!disk.path.exists());
    }
    #[test]
    fn legacy_index_image_is_cold_and_enriched_without_payload_rewrite(){
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        fs::write(p.join("1.blob"),b"active text").unwrap();
        fs::write(p.join("2.blob"),image(4,1024*1024)).unwrap();
        save(&p.join("index.json"),&vec![(1,false),(2,true)]).unwrap();
        let m=fs::metadata(p.join("2.blob")).unwrap();
        let (mut store,mut c)=BlobStore::open(p).unwrap();
        assert!(c.history[1].hot().is_none());
        assert_eq!(c.current.as_ref().unwrap().0.as_slice(),b"active text");
        c.select_history(1).unwrap();store.commit(p,&c).unwrap();
        let d=c.history[0].disk().unwrap().0;assert!(d.meta.digest.is_some());
        let now=fs::metadata(p.join("2.blob")).unwrap();
        assert_eq!((m.ino(),m.mtime(),m.mtime_nsec()),(now.ino(),now.mtime(),now.mtime_nsec()));
    }
    #[test]
    fn missing_or_unsafe_cold_reference_keeps_selection_and_fails_closed(){
        use std::os::unix::fs::symlink;
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        fs::write(p.join("1.blob"),b"working").unwrap();
        fs::write(p.join("payload"),b"not a clipboard blob").unwrap();
        symlink(p.join("payload"),p.join("2.blob")).unwrap();
        let mut images=Metadata::new();
        images.insert(2,Meta{len:20,digest:None});
        images.insert(3,Meta{len:crate::policy::HISTORY_BYTES+1,digest:None});
        save(&p.join("index.json"),&ClipboardIndex::Snapshot{history:vec![(1,false),(2,true),(3,true)],current:Some((1,false)),images:images.into_iter().collect()}).unwrap();
        let (_,mut c)=BlobStore::open(p).unwrap();
        assert!(c.select_history(1).is_err());assert!(c.select_history(2).is_err());
        assert_eq!(c.current.as_ref().unwrap().0.as_slice(),b"working");assert_eq!(c.history.len(),3);
    }
    #[test]
    fn superseded_cold_load_cannot_resurrect_removed_history(){
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        let (mut store,_)=BlobStore::open(p).unwrap();let mut c=Clipboard::default();
        c.copy_typed(image(7,HOT_IMAGE_BYTES+1),true);c.copy(b"working".to_vec());
        store.commit(p,&c).unwrap();let removed=c.history[1].clone();assert!(removed.hot().is_none());
        let bytes=removed.load().unwrap();c.history.remove(1);c.images.remove(1);
        assert!(c.select_loaded(&removed,bytes).is_err());assert_eq!(c.history.len(),1);
        assert_eq!(c.current.as_ref().unwrap().0.as_slice(),b"working");
    }
    #[test]
    #[ignore="synthetic memory benchmark with owned durable 64MiB; run explicitly"]
    fn large_image_history_rss_measurement(){
        fn rss()->u64{std::fs::read_to_string("/proc/self/smaps_rollup").unwrap().lines().find_map(|l|l.strip_prefix("Rss:")?.split_whitespace().next()?.parse().ok()).unwrap()}
        let dir=tempfile::tempdir().unwrap();let p=dir.path();
        let (mut store,_)=BlobStore::open(p).unwrap();let mut c=Clipboard::default();
        let empty=rss();
        for n in 1..=32{c.copy_typed(image(n,2*1024*1024),true);}
        let before=rss();let logical=c.history.iter().map(|b|b.len()).sum::<usize>();
        store.commit(p,&c).unwrap();
        let after=rss();let hot=c.resident_image_bytes();
        assert!(hot<=HOT_IMAGE_BYTES+2*1024*1024&&c.history.len()==32);
        println!("clipboard synthetic logical={logical} resident_bytes={hot} rss_kib empty={empty} before={before} after={after}");
        let oldest=c.history.back().unwrap().load().unwrap();assert_eq!(oldest.as_slice(),&image(1,2*1024*1024));
    }
}
