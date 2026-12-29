//! Retired render targets still need GL/EGL deletion with a current context.
//! Keep one coalesced cleanup obligation, independent of scanout recovery.
use std::time::{Duration, Instant};
#[derive(Default)]
pub(super) struct DisplayCleanup { pending: bool, failures: u32, retry_after: Option<Instant> }
impl DisplayCleanup {
    pub(super) fn request(&mut self) { self.pending = true; }
    pub(super) fn pending(&self) -> bool { self.pending }
    #[cfg(test)]
    pub(super) fn deadline(&self) -> Option<Instant> { self.retry_after }
    pub(super) fn maintenance_deadline(&self, validation: Option<Instant>, hidden: Option<Instant>) -> Option<Instant> {
        if self.pending { self.retry_after } else { validation.into_iter().chain(hidden).min() }
    }
    pub(super) fn waiting(&self, now: Instant) -> bool {
        self.retry_after.is_some_and(|until| now < until)
    }
    pub(super) fn failed(&mut self, now: Instant) {
        self.request();
        self.failures = self.failures.saturating_add(1);
        // Persistent context loss should not consume a permanent 100ms/1s
        // timer. After the short recovery window, use the existing 30s
        // housekeeping cadence, unless an actual display resume intervenes.
        let delay = if self.failures >= 8 { 30_000 } else {
            (100u64 << self.failures.saturating_sub(1).min(4)).min(1000)
        };
        self.retry_after = Some(now + Duration::from_millis(delay));
    }
    pub(super) fn resumed(&mut self) {
        if self.pending { self.retry_after = None; self.failures = 0; }
    }
    // VT resume resets scanout slots, which may retire renderer cache
    // entries even when no previous cleanup incident was pending.
    pub(super) fn buffers_reset_on_resume(&mut self) {
        self.request();
        self.resumed();
    }
    pub(super) fn observe_retired(&mut self, retired:&mut bool) {
        if std::mem::take(retired) { self.request(); }
    }
    pub(super) fn drain<E>(&mut self, cleanup: impl FnOnce() -> Result<(), E>) -> Result<bool, E> {
        if !self.pending { return Ok(false); }
        cleanup()?;
        *self = Self::default();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_shot_cleanup_survives_failed_context_and_never_polls_after_success() {
        let mut cleanup=DisplayCleanup::default();let mut calls=0;
        assert!(!cleanup.drain(||->Result<(),&str>{panic!("no pending clear")}).unwrap());
        cleanup.request();cleanup.request();
        assert_eq!(cleanup.drain(||{calls+=1;Err("EGL inactive")}),Err("EGL inactive"));
        assert!(cleanup.drain(||{calls+=1;Ok::<_,&str>(())}).unwrap());assert_eq!(calls,2);
        for _ in 0..10 {assert!(!cleanup.drain(||->Result<(),&str>{panic!("unnecessary idle cleanup")}).unwrap());}
        cleanup.request();assert!(cleanup.drain(||{calls+=1;Ok::<_,&str>(())}).unwrap());assert_eq!(calls,3);
    }

    #[test]
    fn visible_retirement_failure_has_independent_bounded_retry() {
        let now = Instant::now();
        let mut cleanup = DisplayCleanup::default();
        assert_eq!(cleanup.deadline(), None);
        cleanup.failed(now);
        assert!(cleanup.pending());
        assert!(cleanup.waiting(now));
        assert_eq!(cleanup.deadline(), Some(now + Duration::from_millis(100)));
        cleanup.request(); // another retirement coalesces; no postponed retry
        assert_eq!(cleanup.deadline(), Some(now + Duration::from_millis(100)));
        for i in 0..6 {
            let at = now + Duration::from_secs(i + 1);
            cleanup.failed(at);
            assert!(cleanup.waiting(at));
            assert!(!cleanup.waiting(at + Duration::from_secs(1)));
        }
        let parked = now + Duration::from_secs(7);
        cleanup.failed(parked);
        assert!(cleanup.waiting(parked + Duration::from_secs(29)));
        assert_eq!(cleanup.deadline(), Some(parked + Duration::from_secs(30)));
        // Actual scheduler projection: neither overdue resource deadline
        // can short-circuit parked context recovery.
        assert_eq!(cleanup.maintenance_deadline(Some(now), Some(now)),
            Some(parked + Duration::from_secs(30)));
        cleanup.resumed(); // actual device/display wake
        assert!(cleanup.pending());
        assert!(!cleanup.waiting(parked));
        assert!(cleanup.drain(|| Ok::<_, ()>(())).unwrap());
        assert!(!cleanup.pending());
        assert_eq!(cleanup.deadline(), None);
        assert_eq!(cleanup.maintenance_deadline(None, None), None);
        assert_eq!(cleanup.maintenance_deadline(Some(now+Duration::from_secs(4)), Some(now)), Some(now));
    }

    #[test]
    fn vt_buffer_reset_requests_one_cleanup_without_pending_incident() {
        let now = Instant::now();
        let mut cleanup = DisplayCleanup::default();
        let mut calls = 0;
        assert!(!cleanup.pending());
        cleanup.buffers_reset_on_resume();
        assert!(cleanup.pending());
        assert!(!cleanup.waiting(now));
        assert!(cleanup.drain(|| { calls += 1; Ok::<_, ()>(()) }).unwrap());
        assert_eq!(calls, 1);
        assert_eq!(cleanup.maintenance_deadline(None, None), None);
        assert!(!cleanup.drain(|| -> Result<(), ()> { panic!("idle cleanup") }).unwrap());
        cleanup.failed(now);
        assert!(cleanup.waiting(now));
        cleanup.buffers_reset_on_resume();
        assert!(cleanup.pending());
        assert!(!cleanup.waiting(now));
        assert!(cleanup.drain(|| { calls += 1; Ok::<_, ()>(()) }).unwrap());
        assert_eq!(calls, 2);
        assert_eq!(cleanup.maintenance_deadline(None, None), None);
    }

    /// Real private GBM/EGL render targets; never opens a KMS card or changes
    /// an actual monitor. The first buffer is retired by a mock DPMS owner,
    /// the second stays live as a stand-in for a capture or submitted frame.
    #[test]
    #[ignore = "requires explicitly provided MYWM_TEST_RENDER_NODE; no KMS modeset"]
    #[cfg(debug_assertions)]
    fn dpms_retired_gbm_targets_are_drained_without_touching_live_owner() -> Result<(),Box<dyn std::error::Error>> {
        use smithay::{backend::{allocator::{Allocator, dmabuf::AsDmabuf, Fourcc, Modifier, gbm::{GbmAllocator,GbmBufferFlags,GbmDevice}}, drm::DrmDeviceFd, egl::{EGLContext,EGLDisplay}, renderer::{Bind,Renderer,gles::GlesRenderer}},utils::DeviceFd};
        let node=std::fs::canonicalize(std::env::var("MYWM_TEST_RENDER_NODE")?)?;
        let name=node.file_name().and_then(|n|n.to_str()).ok_or("invalid render node")?;
        if node.parent()!=Some(std::path::Path::new("/dev/dri"))
            || !name.strip_prefix("renderD").is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()))
            || std::fs::read_to_string(format!("/sys/class/drm/{name}/device/vendor"))?.trim()!="0x8086"{
            return Err("private Intel render node required, never a KMS card or NVIDIA GPU".into());
        }
        let fd:std::os::fd::OwnedFd=std::fs::File::options().read(true).write(true).open(node)?.into();
        let device=GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(fd)))?;
        let display=unsafe{EGLDisplay::new(device.clone())?};
        let mut renderer=unsafe{GlesRenderer::new(EGLContext::new(&display)?)?};
        let mut alloc=GbmAllocator::new(device,GbmBufferFlags::RENDERING|GbmBufferFlags::LINEAR);
        let old_bo=alloc.create_buffer(64,64,Fourcc::Xrgb8888,&[Modifier::Linear])?;
        let keep_bo=alloc.create_buffer(64,64,Fourcc::Xrgb8888,&[Modifier::Linear])?;
        let mut old=old_bo.export()?;let mut keep=keep_bo.export()?;
        {let target=renderer.bind(&mut old)?;drop(target);}
        {let target=renderer.bind(&mut keep)?;drop(target);}
        assert_eq!(renderer.diagnostic_cache_counts().1,2);
        drop(old);drop(old_bo);
        assert_eq!(renderer.diagnostic_cache_counts().1,2,"baseline: dead target cache remains without cleanup");
        let mut cleanup=DisplayCleanup::default();cleanup.request();
        let mut drain=||->Result<(),Box<dyn std::error::Error>>{renderer.cleanup_texture_cache()?;renderer.with_context(|gl|unsafe{gl.Flush()})?;Ok(())};
        assert!(cleanup.drain(&mut drain)?);drop(drain);
        assert_eq!(renderer.diagnostic_cache_counts().1,1,"only live owned target remains");
        {let target=renderer.bind(&mut keep)?;drop(target);}
        assert_eq!(renderer.diagnostic_cache_counts().1,1,"live target remains reusable");
        assert!(!cleanup.drain(||->Result<(),Box<dyn std::error::Error>>{panic!("repeated idle cleanup")})?);
        drop(keep);drop(keep_bo);cleanup.request();
        assert!(cleanup.drain(||->Result<(),Box<dyn std::error::Error>>{renderer.cleanup_texture_cache()?;renderer.with_context(|gl|unsafe{gl.Flush()})?;Ok(())})?);
        assert_eq!(renderer.diagnostic_cache_counts().1,0);
        eprintln!("DPMS_GBM_CLEANUP_PASS cached render targets 2 -> 1 live -> 0; no KMS operation");
        Ok(())
    }
}
