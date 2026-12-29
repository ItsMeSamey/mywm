//! Bound the DMA-BUF requests held before renderer validation. A stalled
//! page flip or inactive VT must preserve scanout resources, but clients
//! must not turn that waiting interval into an unbounded import reservation.
use smithay::{backend::allocator::{Buffer, dmabuf::Dmabuf},
    reexports::wayland_server::DisplayHandle,
    wayland::dmabuf::ImportNotifier};

// A single 4K RGBA buffer is about 32 MiB. Leave normal multi-buffer and
// multi-window bursts ample room while bounding unvalidated retained fds
// and backing allocations independently of how long the output stalls.
const MAX_PENDING: usize = 128;
const MAX_BYTES: u64 = 512 * 1024 * 1024;

// Charge every plane's full backing extent, even when planes share an fd.
// Full image height is intentionally conservative for subsampled planes;
// the actual backing size may be larger than the described plane footprint.
fn footprint(width: i32, height: i32,
    planes: impl IntoIterator<Item=(u32,u32,Option<u64>)>) -> Option<u64> {
    if width <= 0 || height <= 0 { return None; }
    let height = u64::try_from(height).ok()?;
    let mut total = 0u64;
    let mut count = 0usize;
    for (offset,stride,backing) in planes {
        let backing = backing.filter(|size| *size != 0)?;
        if stride == 0 { return None; }
        let end = u64::from(stride).checked_mul(height)?.checked_add(u64::from(offset))?;
        total = total.checked_add(end.max(backing))?;
        count += 1;
    }
    (count != 0).then_some(total)
}

fn charge(buffer: &Dmabuf) -> Option<u64> {
    use rustix::fs::{seek, SeekFrom};
    let size = buffer.size();
    footprint(size.w,size.h,buffer.offsets().zip(buffer.strides()).zip(buffer.handles())
        .map(|((offset,stride),fd)| {
            // Linux DMA-BUF exposes its full extent via llseek. Use the
            // same END/reset convention as Smithay's protocol validator.
            // Unknown backing size fails closed instead of charging zero.
            let backing=seek(fd,SeekFrom::End(0)).ok()
                .filter(|_| seek(fd,SeekFrom::Start(0)).is_ok());
            (offset,stride,backing)
        }))
}

struct Queue<B,N> {
    pending: Vec<(B,N,u64)>,
    bytes: u64,
}
impl<B,N> Queue<B,N> {
    fn new() -> Self { Self { pending: Vec::new(), bytes: 0 } }
    fn admit(&mut self,buffer:B,notifier:N,bytes:Option<u64>,denied:impl FnOnce(N)) -> bool {
        let next=bytes.filter(|b|*b!=0).and_then(|b|self.bytes.checked_add(b));
        if self.pending.len()>=MAX_PENDING || next.is_none_or(|b|b>MAX_BYTES)
            || self.pending.try_reserve(1).is_err() {
            // Terminal protocol response before dropping the held buffer;
            // do not merely discard an ImportNotifier or wait forever.
            denied(notifier);
            return false;
        }
        self.bytes=next.unwrap();
        self.pending.push((buffer,notifier,bytes.unwrap()));
        true
    }
    fn cancel_if(&mut self, mut gone: impl FnMut(&N) -> bool, mut cancel: impl FnMut(N)) {
        for (_buffer, notifier, charge) in self.pending.extract_if(.., |(_, n, _)| gone(n)) {
            self.bytes -= charge;
            cancel(notifier);
        }
    }
    fn drain(&mut self) -> impl Iterator<Item=(B,N)> + '_ {
        self.bytes=0;
        self.pending.drain(..).map(|(b,n,_)| (b,n))
    }
}

pub(crate) struct PendingImports(Queue<Dmabuf,(crate::session_domain::DomainClientId,ImportNotifier)>);
impl Default for PendingImports {
    fn default()->Self { Self(Queue::new()) }
}
impl PendingImports {
    pub(crate) fn admit(&mut self,buffer:Dmabuf,notifier:ImportNotifier)->bool {
        if self.len()>=MAX_PENDING { notifier.failed(); return false; }
        // Capture the connection identity during the request. A live client
        // may destroy its params object immediately after create_immed.
        let Some(client) = notifier.client() else { notifier.failed(); return false };
        let Some(owner)=crate::session_domain::client_id(&client) else { notifier.failed(); return false; };
        let bytes=charge(&buffer);
        self.0.admit(buffer,(owner,notifier),bytes,|(_,n)| n.failed())
    }
    pub(crate) fn reap_disconnected(&mut self, domain: crate::session_domain::DomainId, display: &DisplayHandle) {
        if self.len() == 0 { return; }
        let backend = display.backend_handle();
        // A dispatch on one backend must not cancel a pending import from
        // another domain whose raw client ID happens to occupy that slot.
        self.0.cancel_if(|(id,_)| id.domain==domain && backend.get_client_data(id.client.clone()).is_err(), |(_,n)| n.failed());
    }
    pub(crate) fn drain(&mut self)->impl Iterator<Item=(Dmabuf,ImportNotifier)> + '_ {
        self.0.drain().map(|(b,(_,n))| (b,n))
    }
    pub(crate) fn len(&self)->usize { self.0.pending.len() }
    pub(crate) fn bytes(&self)->u64 { self.0.bytes }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_plane_footprint_counts_offsets_backing_and_unknowns() {
        assert_eq!(footprint(3840,2160,[(0,15360,Some(33_177_600))]),Some(33_177_600));
        // Plane 2 describes a subsampled view of the same file: charge
        // its offset and conservative full height, not just its stride.
        assert_eq!(footprint(3840,2160,[(0,3840,Some(12_441_600)),(8_294_400,3840,Some(12_441_600))]),Some(29_030_400));
        assert_eq!(footprint(16,16,[(0,64,Some(1<<30))]),Some(1<<30));
        assert_eq!(footprint(16,16,[(0,64,None)]),None);
        assert_eq!(footprint(16,16,[(0,0,Some(100))]),None);
        assert_eq!(footprint(16,0,[(0,64,Some(100))]),None);
        assert_eq!(footprint(16,16,[(0,64,Some(u64::MAX)),(0,64,Some(1))]),None);
        assert_eq!(footprint(16,16,[]),None);
    }
    #[test]
    fn stalled_queue_denies_only_over_budget_and_recovers_on_real_drain() {
        let mut q=Queue::new();
        let mut denied=Vec::new();let mut accepted=Vec::new();
        let four_k=33_177_600;
        // Four triple-buffered 4K windows are admitted during a stall.
        for id in 0..12 { assert!(q.admit(id,id,Some(four_k),|n|denied.push(n))); }
        assert!(q.admit(12,12,Some(MAX_BYTES-12*four_k),|n|denied.push(n)));
        assert_eq!(q.bytes,MAX_BYTES);
        assert!(!q.admit(13,13,Some(1),|n|denied.push(n)));
        assert!(!q.admit(14,14,None,|n|denied.push(n)));
        assert!(!q.admit(15,15,Some(u64::MAX),|n|denied.push(n)));
        assert_eq!(denied,[13,14,15]);
        for (buffer,receipt) in q.drain(){assert_eq!(buffer,receipt);accepted.push(receipt);}
        assert_eq!(accepted,(0..13).collect::<Vec<_>>());
        assert_eq!(q.bytes,0);assert!(q.pending.is_empty());
        assert!(q.admit(16,16,Some(four_k),|_|panic!("new import after drain")));
        assert_eq!(q.drain().next(),Some((16,16)));
    }
    #[test]
    fn disconnect_releases_only_dead_imports_before_any_renderer_drain() {
        use std::{io::Read, os::unix::net::UnixStream, sync::Arc};
        let mut q = Queue::new();
        let mut peers = Vec::new();
        // Both the queued buffer and its notifier own the backing fd.
        for (owner, bytes) in [(1, 32), (2, 48), (1, MAX_BYTES-96), (3, 16)] {
            let (fd, peer) = UnixStream::pair().unwrap();
            peer.set_nonblocking(true).unwrap();
            peers.push(peer);
            let buffer = Arc::new(fd);
            assert!(q.admit(buffer.clone(), (owner,buffer), Some(bytes), |_| panic!()));
        }
        assert_eq!(q.bytes, MAX_BYTES);
        let mut cancelled = 0;
        q.cancel_if(|(owner,_)| *owner == 1, |(_,fd)| {
            assert_eq!(Arc::strong_count(&fd), 2);
            cancelled += 1;
        });
        assert_eq!(cancelled, 2);
        assert_eq!(q.bytes, 64);
        q.cancel_if(|(owner,_)| *owner == 1, |_| panic!("duplicate cancellation"));
        for i in [0,2] { assert_eq!(peers[i].read(&mut [0]).unwrap(), 0); }
        for i in [1,3] {
            assert_eq!(peers[i].read(&mut [0]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        }
        let fd = Arc::new(UnixStream::pair().unwrap().0);
        assert!(q.admit(fd.clone(), (4,fd), Some(MAX_BYTES-64), |_| panic!()));
        assert_eq!(q.drain().map(|(_, (id,_))| id).collect::<Vec<_>>(), [2,3,4]);
        assert_eq!(q.bytes, 0);
    }

    #[test]
    fn count_bound_terminal_receipts_no_overgrowth() {
        let mut q=Queue::new();let mut failures=0;
        for i in 0..MAX_PENDING {assert!(q.admit(i,i,Some(1),|_|panic!("premature denial")));}
        for _ in 0..1000 {assert!(!q.admit(0,MAX_PENDING,Some(1),|_|failures+=1));}
        assert_eq!(failures,1000);assert_eq!(q.pending.len(),MAX_PENDING);
        assert_eq!(q.drain().count(),MAX_PENDING);assert_eq!(q.bytes,0);
        assert!(q.admit(0,0,Some(1),|_|panic!("new import after drain")));
    }
}
