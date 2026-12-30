//! Own only the private history-copy receive socket. Revoking it never
//! touches the Wayland selection or any other client's offered descriptor.
use std::{
    io::{self, Read},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    time::Duration,
};

#[derive(Clone)]
pub(crate) struct CaptureToken(Arc<AtomicBool>);

impl CaptureToken {
    fn active(&self) -> bool { !self.0.load(Ordering::Acquire) }
}

pub(crate) struct CaptureOwner {
    revoke: UnixStream,
    token: CaptureToken,
}

pub(crate) struct CaptureReader {
    reader: UnixStream,
    token: CaptureToken,
}

impl CaptureOwner {
    pub(crate) fn pair() -> io::Result<(Self, CaptureReader, UnixStream)> {
        let (reader, writer) = UnixStream::pair()?;
        reader.set_read_timeout(Some(Duration::from_secs(2)))?;
        let revoke = reader.try_clone()?;
        let token = CaptureToken(Arc::new(AtomicBool::new(false)));
        Ok((Self { revoke, token: token.clone() }, CaptureReader { reader, token }, writer))
    }

    pub(crate) fn matches(&self, token: &CaptureToken) -> bool {
        Arc::ptr_eq(&self.token.0, &token.0) && token.active()
    }
}

impl Drop for CaptureOwner {
    fn drop(&mut self) {
        self.token.0.store(true, Ordering::Release);
        // Closing only the duplicate would not interrupt the worker's
        // blocked read. Shutdown affects this exact socketpair endpoint.
        let _ = self.revoke.shutdown(Shutdown::Both);
    }
}

impl CaptureReader {
    pub(crate) fn read(self, image: bool, limit: usize) -> (CaptureToken, Option<(Vec<u8>, bool)>) {
        let Self { reader, token } = self;
        let mut bytes = Vec::new();
        let valid = token.active()
            && reader.take(limit as u64 + 1).read_to_end(&mut bytes).is_ok()
            && token.active()
            && !bytes.is_empty()
            && bytes.len() <= limit
            && (image || std::str::from_utf8(&bytes).is_ok());
        (token, valid.then_some((bytes, image)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, sync::mpsc, thread};

    fn read_worker(reader: CaptureReader) -> (mpsc::Receiver<(CaptureToken, Option<(Vec<u8>, bool)>)>, thread::JoinHandle<()>) {
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || { let _ = tx.send(reader.read(false, 1024)); });
        (rx, worker)
    }

    #[test]
    fn superseded_blocked_reader_retires_and_new_exact_bytes_survive() {
        let (old, reader, mut producer) = CaptureOwner::pair().unwrap();
        let (rx, worker) = read_worker(reader);
        producer.write_all(b"partial").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        let (new, reader, mut next) = CaptureOwner::pair().unwrap();
        // A separate client-to-client transfer is not this capture socket.
        let (mut independent, mut peer) = UnixStream::pair().unwrap();
        drop(old);
        let (token, data) = rx.recv_timeout(Duration::from_millis(500)).unwrap();
        worker.join().unwrap();
        assert!(data.is_none());
        assert!(!new.matches(&token));
        assert!(producer.write_all(b"late").is_err());
        independent.write_all(b"peer").unwrap();
        let mut bytes = [0; 4];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"peer");
        let (rx, worker) = read_worker(reader);
        next.write_all(b"new exact").unwrap();
        drop(next);
        let (token, data) = rx.recv_timeout(Duration::from_millis(500)).unwrap();
        worker.join().unwrap();
        assert!(new.matches(&token));
        assert_eq!(data, Some((b"new exact".to_vec(), false)));
    }

    #[test]
    fn repeated_replacement_retires_original_receive_fds() {
        use std::os::fd::AsRawFd;
        for _ in 0..32 {
            let (owner, reader, mut producer) = CaptureOwner::pair().unwrap();
            let original_reader = format!("/proc/self/fd/{}", reader.reader.as_raw_fd());
            let original_revoke = format!("/proc/self/fd/{}", owner.revoke.as_raw_fd());
            let socket = std::fs::read_link(&original_reader).unwrap();
            assert_eq!(std::fs::read_link(&original_revoke).unwrap(), socket);
            let (rx, worker) = read_worker(reader);
            producer.write_all(b"partial").unwrap();
            drop(owner);
            let (_, data) = rx.recv_timeout(Duration::from_millis(500)).unwrap();
            worker.join().unwrap();
            assert!(data.is_none());
            assert_ne!(std::fs::read_link(original_reader).ok().as_ref(), Some(&socket));
            assert_ne!(std::fs::read_link(original_revoke).ok().as_ref(), Some(&socket));
            assert!(producer.write_all(b"late").is_err());
        }
    }

    #[test]
    fn completed_old_result_waiting_in_queue_cannot_match_new_owner() {
        let (old, reader, mut producer) = CaptureOwner::pair().unwrap();
        producer.write_all(b"old valid").unwrap();
        drop(producer);
        let (token, data) = reader.read(false, 1024);
        assert!(old.matches(&token));
        assert!(data.is_some());
        drop(old);
        let (new, _, _) = CaptureOwner::pair().unwrap();
        assert!(!new.matches(&token));
    }

    #[test]
    fn slow_current_copy_has_no_new_total_deadline() {
        let (owner, reader, mut producer) = CaptureOwner::pair().unwrap();
        let (rx, worker) = read_worker(reader);
        for byte in b"slow" {
            producer.write_all(&[*byte]).unwrap();
            thread::sleep(Duration::from_millis(600));
        }
        drop(producer);
        let (token, data) = rx.recv_timeout(Duration::from_millis(500)).unwrap();
        worker.join().unwrap();
        assert!(owner.matches(&token));
        assert_eq!(data, Some((b"slow".to_vec(), false)));
    }

    #[test]
    fn existing_payload_validation_and_owner_drop_before_worker_start() {
        for (bytes, image, limit, expected) in [
            (&b""[..], false, 3, false),
            (&b"abcd"[..], false, 3, false),
            (&[0xff][..], false, 3, false),
            (&[0xff][..], true, 3, true),
            (&b"abc"[..], false, 3, true),
        ] {
            let (owner, reader, mut producer) = CaptureOwner::pair().unwrap();
            producer.write_all(bytes).unwrap();
            drop(producer);
            let (token, data) = reader.read(image, limit);
            assert!(owner.matches(&token));
            assert_eq!(data.is_some(), expected);
        }
        let (owner, reader, mut producer) = CaptureOwner::pair().unwrap();
        drop(owner);
        let (_, data) = reader.read(false, 1024);
        assert!(data.is_none());
        assert!(producer.write_all(b"retired").is_err());
    }
}
