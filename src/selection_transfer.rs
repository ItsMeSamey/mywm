//! A selection receive owns its immutable bytes and dedicated write FD.
//! Resume partial nonblocking writes on readiness, never in the event loop.
use std::{
    fs::File,
    io::{self, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::{atomic::{AtomicBool, AtomicUsize, Ordering}, Arc, Weak},
    time::{Duration, Instant},
};

const IDLE_LIMIT: Duration = Duration::from_secs(15);
const TOTAL_LIMIT: Duration = Duration::from_secs(60);
const WRITE_CHUNK: usize = 64 * 1024;
const MAX_ACTIVE: usize = 8;

pub(crate) struct Cancel {
    cancelled: AtomicBool,
    wake: OwnedFd,
}

impl Cancel {
    fn new() -> io::Result<Self> {
        // SAFETY: eventfd returns a new owned descriptor or a negative errno.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            cancelled: AtomicBool::new(false),
            // SAFETY: fd is the successful eventfd result, uniquely owned here.
            wake: unsafe { OwnedFd::from_raw_fd(fd) },
        })
    }

    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(io::Error::new(io::ErrorKind::Interrupted, "selection transfer cancelled"))
        } else {
            Ok(())
        }
    }

    fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        // Never drain this eventfd: all workers sharing this epoch must wake.
        let one = 1u64.to_ne_bytes();
        for _ in 0..3 {
            // SAFETY: wake is a live owned eventfd, and one is eight initialized bytes.
            let n = unsafe { libc::write(self.wake.as_raw_fd(), one.as_ptr().cast(), one.len()) };
            if n >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return;
            }
        }
    }
}

// Only active transfers own the eventfd. Idle compositor state holds a Weak,
// not a descriptor or payload. Lock retirement and compositor drop revoke
// this epoch; a future request receives a distinct owner, never a reset flag.
// Slot ownership follows the work, including a failed thread spawn. The
// shared counter remains live across lock-epoch rotation while old jobs end.
struct ActiveSlot(Arc<AtomicUsize>);
impl Drop for ActiveSlot {
    fn drop(&mut self) {
        let before = self.0.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(before > 0);
    }
}

pub(crate) struct Permit {
    cancel: Arc<Cancel>,
    _slot: ActiveSlot,
}

#[derive(Default)]
pub(crate) struct SelectionWrites {
    current: Weak<Cancel>,
    active: Weak<AtomicUsize>,
}

impl SelectionWrites {
    // Never queue an FD/payload or launch a worker before admission.
    pub(crate) fn admit(&mut self) -> io::Result<Option<Permit>> {
        let active = self.active.upgrade().unwrap_or_else(|| {
            let count = Arc::new(AtomicUsize::new(0));
            self.active = Arc::downgrade(&count);
            count
        });
        let mut n = active.load(Ordering::Acquire);
        loop {
            if n >= MAX_ACTIVE {
                return Ok(None);
            }
            // Only the compositor admits; concurrent workers can only retire.
            match active.compare_exchange(n, n + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(current) => n = current,
            }
        }
        // Construct the slot first: a failed eventfd or thread spawn releases it.
        let slot = ActiveSlot(active);
        let cancel = self.token()?;
        Ok(Some(Permit { cancel, _slot: slot }))
    }

    fn token(&mut self) -> io::Result<Arc<Cancel>> {
        if let Some(token) = self.current.upgrade() {
            return Ok(token);
        }
        let token = Arc::new(Cancel::new()?);
        self.current = Arc::downgrade(&token);
        Ok(token)
    }

    pub(crate) fn cancel(&mut self) {
        if let Some(token) = self.current.upgrade() {
            token.cancel();
        }
        self.current = Weak::new();
    }
}

impl Drop for SelectionWrites {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn nonblocking(file: &File) -> io::Result<()> {
    // The recipient transfers this dedicated write descriptor to the sender.
    // Preserve its other status flags. Nonblocking IO is necessary even when
    // a peer stops reading; no compositor thread waits on the descriptor.
    let fd = file.as_raw_fd();
    // SAFETY: fd remains owned by file for both fcntl calls.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & libc::O_NONBLOCK == 0
        && unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "selection transfer deadline")
}

fn remaining(total: Instant, idle: Instant) -> io::Result<Duration> {
    total.min(idle).checked_duration_since(Instant::now())
        .filter(|r| !r.is_zero()).ok_or_else(timeout)
}

fn wait_writable(file: &File, cancel: &Cancel, total: Instant, idle: Instant) -> io::Result<()> {
    loop {
        cancel.check()?;
        let left = remaining(total, idle)?;
        let ms = left.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
        let mut fds = [
            libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLOUT, revents: 0 },
            libc::pollfd { fd: cancel.wake.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        // SAFETY: both owned descriptors remain live and fds has two initialized entries.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        cancel.check()?;
        remaining(total, idle)?;
        if ready == 0 {
            continue;
        }
        if fds[1].revents != 0 {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "selection transfer cancelled"));
        }
        if fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "selection peer closed"));
        }
        if fds[0].revents & libc::POLLOUT != 0 {
            return Ok(());
        }
        return Err(io::Error::other("unexpected selection descriptor readiness"));
    }
}

fn write_with_limits(
    mut file: File,
    bytes: &[u8],
    cancel: &Cancel,
    admitted: Instant,
    idle_limit: Duration,
    total_limit: Duration,
) -> io::Result<()> {
    cancel.check()?;
    let total = admitted.checked_add(total_limit).ok_or_else(timeout)?;
    let mut idle = admitted.checked_add(idle_limit).ok_or_else(timeout)?;
    remaining(total, idle)?;
    nonblocking(&file)?;
    let mut offset = 0usize;
    while offset < bytes.len() {
        cancel.check()?;
        remaining(total, idle)?;
        let end = offset.saturating_add(WRITE_CHUNK).min(bytes.len());
        match file.write(&bytes[offset..end]) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "selection peer stopped")),
            Ok(n) => {
                offset += n;
                idle = Instant::now().checked_add(idle_limit).ok_or_else(timeout)?;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                wait_writable(&file, cancel, total, idle)?;
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

pub(crate) fn send(fd: OwnedFd, bytes: &[u8], permit: &Permit, admitted: Instant) -> io::Result<()> {
    write_with_limits(File::from(fd), bytes, &permit.cancel, admitted, IDLE_LIMIT, TOTAL_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, thread};

    fn pipe() -> (File, File) {
        let mut fds = [-1; 2];
        // SAFETY: pipe2 initializes both descriptors on success.
        assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
        // SAFETY: both successful pipe descriptors are distinct and owned.
        unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
    }

    fn fill(writer: &mut File) -> usize {
        nonblocking(writer).unwrap();
        let bytes = [0xa5; 4096];
        let mut n = 0;
        loop {
            match writer.write(&bytes) {
                Ok(w) => { assert!(w > 0); n += w; }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => { assert!(n > 0); return n; }
                Err(e) => panic!("synthetic pipe fill: {e}"),
            }
        }
    }

    #[test]
    fn old_write_all_truncates_new_worker_resumes_exact_bytes() {
        let (mut old_reader, mut old_writer) = pipe();
        nonblocking(&old_writer).unwrap();
        // SAFETY: old_writer owns a live pipe write descriptor.
        let capacity = unsafe { libc::fcntl(old_writer.as_raw_fd(), libc::F_GETPIPE_SZ) };
        assert!((1..=1_048_576).contains(&capacity));
        let len = 196_625usize.max(capacity as usize * 3 + 37);
        let bytes: Vec<_> = (0..len).map(|i| (i % 251) as u8).collect();
        assert_eq!(old_writer.write_all(&bytes).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(old_writer);
        let mut old = Vec::new();
        old_reader.read_to_end(&mut old).unwrap();
        assert!(!old.is_empty() && old.len() < bytes.len());
        assert_eq!(old, bytes[..old.len()]);

        let (mut reader, mut writer) = pipe();
        let filler = fill(&mut writer);
        let expected = bytes.clone();
        let token = Arc::new(Cancel::new().unwrap());
        let worker = thread::spawn(move || {
            write_with_limits(writer, &bytes, &token, Instant::now(), Duration::from_secs(2), Duration::from_secs(4))
        });
        let mut prefix = vec![0; filler];
        reader.read_exact(&mut prefix).unwrap();
        assert!(prefix.iter().all(|&b| b == 0xa5));
        let mut actual = Vec::new();
        reader.read_to_end(&mut actual).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(actual, expected);
        println!("selection partial old={}/{} resumed={}", old.len(), expected.len(), actual.len());
    }

    #[test]
    fn full_pipe_cancellation_and_epoch_rotation() {
        let (_reader, mut writer) = pipe();
        fill(&mut writer);
        let mut owner = SelectionWrites::default();
        let token = owner.token().unwrap();
        assert!(Arc::ptr_eq(&token, &owner.token().unwrap()));
        let old = token.clone();
        let worker = thread::spawn(move || {
            write_with_limits(writer, b"blocked", &old, Instant::now(), Duration::from_secs(2), Duration::from_secs(4))
        });
        owner.cancel();
        // The cancellation readiness remains readable even if the worker
        // had not entered poll at the moment of cancellation.
        let mut wake = libc::pollfd { fd: token.wake.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: wake descriptor is owned by token and the one-element pollfd is live.
        assert_eq!(unsafe { libc::poll(&mut wake, 1, 0) }, 1);
        assert_ne!(wake.revents & libc::POLLIN, 0);
        assert_eq!(worker.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(token.check().is_err());
        let next = owner.token().unwrap();
        assert!(!Arc::ptr_eq(&token, &next));
        next.check().unwrap();
        drop(owner);
        assert!(next.check().is_err());
    }

    #[test]
    fn full_pipe_deadline_and_peer_close_fail_cleanly() {
        let (_reader, mut writer) = pipe();
        fill(&mut writer);
        let token = Cancel::new().unwrap();
        let err = write_with_limits(writer, b"blocked", &token, Instant::now(), Duration::from_millis(25), Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        let (reader, writer) = pipe();
        drop(reader);
        let err = write_with_limits(writer, b"peer closed", &token, Instant::now(), Duration::from_secs(1), Duration::from_secs(2)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn bounded_admission_survives_lock_rotation_and_releases_slots() {
        let mut owner = SelectionWrites::default();
        let mut held: Vec<_> = (0..MAX_ACTIVE)
            .map(|_| owner.admit().unwrap().unwrap()).collect();
        let count = owner.active.clone();
        assert_eq!(count.upgrade().unwrap().load(Ordering::Acquire), MAX_ACTIVE);
        assert!(owner.admit().unwrap().is_none());
        owner.cancel();
        assert!(held.iter().all(|p| p.cancel.check().is_err()));
        // Lock cancellation does not open slots until the old workers retire.
        assert!(owner.admit().unwrap().is_none());
        drop(held.pop());
        let fresh = owner.admit().unwrap().unwrap();
        fresh.cancel.check().unwrap();
        assert!(owner.admit().unwrap().is_none());
        // The unused closure models a spawn failure: it owns the slot.
        let job = move || drop(fresh);
        drop(job);
        assert_eq!(count.upgrade().unwrap().load(Ordering::Acquire), MAX_ACTIVE - 1);
        drop(held);
        assert!(count.upgrade().is_none() && owner.active.upgrade().is_none());
        owner.admit().unwrap().unwrap().cancel.check().unwrap();
        assert!(owner.active.upgrade().is_none());
    }

    #[test]
    fn idle_owner_retains_no_eventfd() {
        let mut owner = SelectionWrites::default();
        let token = owner.token().unwrap();
        let weak = Arc::downgrade(&token);
        drop(token);
        assert!(weak.upgrade().is_none() && owner.current.upgrade().is_none());
        owner.token().unwrap().check().unwrap();
    }
}
