//! Keep the last committed client buffer but retire compositor-owned imports
//! for hidden windows after a short grace period. Protect the submitted
//! desktop until its matching page flip completes.
use crate::MyWm;
use smithay::{
    backend::{allocator::dmabuf::WeakDmabuf, renderer::{gles::{GlesError, GlesRenderer}, Renderer}},
    desktop::Window,
};
use std::{collections::{HashMap, HashSet}, time::{Duration, Instant}};

const MIN_GRACE: u64 = 15;
const MAX_MISSES: u8 = 3;
const DECAY_SECONDS: u64 = 300;

// Identify the xdg_toplevel role, not its reused numeric protocol ID or
// its wl_surface (which can be assigned a new role). ObjectId equality is
// generation- and client-aware within one backend. Qualify by immutable
// display domain; unlike Window it owns no surface data.
pub(crate) type DmaOwnerId = crate::session_domain::DomainObjectId;
pub(crate) fn dma_owner(window: &Window) -> Option<DmaOwnerId> {
    window.toplevel().and_then(|top| crate::session_domain::object_id(top.xdg_toplevel()))
}

/// One weak identity per distinct live protocol buffer, never per frame.
#[derive(Default)]
pub struct DmaHistory {
    keys: HashSet<WeakDmabuf>,
}
impl DmaHistory {
    pub fn record(&mut self, key: WeakDmabuf) {
        if self.keys.contains(&key) { return; }
        self.keys.retain(|old| !old.is_gone());
        self.keys.insert(key);
        self.compact();
    }
    fn compact(&mut self) {
        if self.keys.capacity() > 32 && self.keys.capacity() > self.keys.len().saturating_mul(4) {
            self.keys.shrink_to_fit();
        }
    }
}

#[derive(Clone, Copy)]
struct Backoff {
    misses: u8,
    last_miss: Instant,
}
impl Backoff {
    fn aged(self, now: Instant) -> u8 {
        self.misses.saturating_sub((now.saturating_duration_since(self.last_miss)
            .as_secs() / DECAY_SECONDS).min(u64::from(MAX_MISSES)) as u8)
    }
    fn delay(self, now: Instant) -> Duration {
        Duration::from_secs(MIN_GRACE + 5 * u64::from(self.aged(now)))
    }
    fn miss(previous: Option<&Self>, now: Instant) -> Self {
        let misses = previous.map_or(0, |v| v.aged(now)).saturating_add(1).min(MAX_MISSES);
        Self { misses, last_miss: now }
    }
}


#[derive(Default)]
struct Retired {
    surfaces: u64,
    history: u64,
    #[cfg(debug_assertions)]
    gbm_bytes: u64,
}
impl Retired {
    fn restore_miss(&self) -> bool {
        // Historical swapchain slots may never be used again. Only retiring
        // a currently committed surface can imply a missed restore.
        self.surfaces != 0
    }
}

// Reclaim metadata is not a display owner. A renderer blocked by lock,
// inactive output or another guard must not keep a destroyed Window alive.
struct Candidate<K = DmaOwnerId> {
    owner: K,
    since: Instant,
    deadline: Instant,
    processed: bool,
    evicted: bool,
    pending_unmap: bool,
}

// A root can unmap after an ordinary hidden-window scan. Give its retained
// descendants one new scan without turning every pending commit into work.
fn observe_pending_unmap(processed: &mut bool, was_pending: &mut bool, pending: bool) {
    if pending && !*was_pending { *processed = false; }
    *was_pending = pending;
}

/// Leaving the managed window order also retires its queued hidden-import
/// assignment, even if the renderer is blocked by an inactive VT, lock or
/// outstanding presentation. The DMA history and actual display owners
/// have independent lifetimes and must not be cleared here.
pub(crate) fn retire_window_membership<W: Eq + std::hash::Hash>(
    order: &mut Vec<W>, dirty: &mut HashSet<W>, window: &W,
) {
    order.retain(|w| w != window);
    dirty.remove(window);
}

#[test]
fn destroyed_hidden_windows_release_dirty_ownership_without_renderer_reclaim() {
    use std::sync::Arc;
    let live = Arc::new(0u32);
    let mut order = vec![live.clone()];
    let mut dirty = HashSet::from([live.clone()]);
    // Imitate a guarded renderer which cannot run HiddenImports::reclaim
    // while independent hidden clients map, assign a buffer and close.
    for id in 1..=1024 {
        let window = Arc::new(id);
        let weak = Arc::downgrade(&window);
        order.push(window.clone());
        dirty.insert(window.clone());
        retire_window_membership(&mut order, &mut dirty, &window);
        drop(window);
        assert!(weak.upgrade().is_none(), "destroyed hidden owner retained");
        assert_eq!(order.as_slice(), &[live.clone()]);
        assert_eq!(dirty.len(), 1);
        assert!(dirty.contains(&live));
    }
    // A separately owned submitted frame (or a pending remap) stays alive;
    // dropping the obsolete dirty entry must not retire that real owner.
    let window = Arc::new(1025u32);
    let independent_owner = window.clone();
    let weak = Arc::downgrade(&window);
    order.push(window.clone());
    dirty.insert(window.clone());
    retire_window_membership(&mut order, &mut dirty, &window);
    drop(window);
    assert!(weak.upgrade().is_some());
    drop(independent_owner);
    assert!(weak.upgrade().is_none());
    assert_eq!(order.as_slice(), &[live.clone()]);
    assert_eq!(dirty, HashSet::from([live]));
}

#[test]
fn guarded_candidate_and_backoff_metadata_do_not_own_destroyed_windows() {
    use std::sync::Arc;
    let now = Instant::now();
    let mut candidates: Vec<Candidate<u64>> = Vec::new();
    let mut backoff = HashMap::<u64, Backoff>::new();
    let mut real_display = DesktopOwners::<Arc<u64>>::default();
    // One independently submitted owner is intentionally strong. Metadata
    // can survive a long guard without retaining any other destroyed Arc.
    let presented = Arc::new(0u64);
    let weak_presented = Arc::downgrade(&presented);
    real_display.queued(true, [presented.clone()]);real_display.presented();
    drop(presented);
    for id in 1..=1024 {
        let window = Arc::new(id);let weak = Arc::downgrade(&window);
        candidates.push(Candidate { owner: *window, since: now,
            deadline: now + Duration::from_secs(MIN_GRACE), processed: true,
            evicted: true, pending_unmap: false });
        backoff.insert(*window, Backoff::miss(None, now));
        drop(window);
        assert!(weak.upgrade().is_none(), "guarded metadata retained a destroyed owner");
    }
    assert_eq!(candidates.len(),1024);assert_eq!(backoff.len(),1024);
    assert!(weak_presented.upgrade().is_some());
    // Once an eligible scan runs, the metadata is pruned by exact live role
    // identities. A same-role remap retains its processed/grace state; a new
    // role never inherits another role's history.
    candidates.retain(|c| c.owner==1024);
    backoff.retain(|id,_| *id==1024);
    assert!(candidates[0].processed && candidates[0].evicted);
    assert!(backoff.contains_key(&1024) && !backoff.contains_key(&1025));
    assert_eq!(candidates[0].deadline,now+Duration::from_secs(MIN_GRACE));
    let candidate = &mut candidates[0];
    observe_pending_unmap(&mut candidate.processed,&mut candidate.pending_unmap,true);
    assert!(!candidate.processed && candidate.pending_unmap);
    real_display.clear();
    assert!(weak_presented.upgrade().is_none());
}

fn protected_by_display(
    mapped: bool, presented: bool, pending: bool, captured: bool, display_cleared: bool,
) -> bool {
    captured || (!display_cleared && (mapped || presented || pending))
}

// An unmapped but still-live root can remap with the same client buffer
// pool. Do not discard its weak history until no actual display/capture
// owner needs it. The renderer still decides whether each texture is
// cache-only; a held descendant or another strong reference is never forced
// out. Weak history itself cannot keep the client's buffer alive.
fn retire_unowned_histories<W: Eq + std::hash::Hash + Clone>(
    histories: &mut HashMap<W, DmaHistory>, live: &impl Fn(&W) -> bool, protected: &impl Fn(&W) -> bool,
    mut evict_unused: impl FnMut(&smithay::backend::allocator::dmabuf::Dmabuf) -> bool,
) -> u64 {
    let retired = histories.keys()
        .filter(|w| !live(w) && !protected(w))
        .cloned().collect::<smallvec::SmallVec<[_; 4]>>();
    let mut count = 0u64;
    for window in retired {
        if let Some(history) = histories.remove(&window) {
            for key in history.keys {
                if histories.iter().any(|(w, history)| history.keys.contains(&key) && protected(w)) {
                    continue;
                }
                if let Some(buffer) = key.upgrade() {
                    count += u64::from(evict_unused(&buffer));
                }
            }
        }
    }
    count
}

// Only an actually submitted regular scene owns these windows. Retain the
// current presented list until the exact matching backend receipt; a failed
// queue must never erase it. The prospective mapped set is separate.
struct DesktopOwners<W> {
    presented: Vec<W>,
    pending: Vec<W>,
}
impl<W> Default for DesktopOwners<W> {
    fn default()->Self { Self { presented:Vec::new(), pending:Vec::new() } }
}
impl<W> DesktopOwners<W> {
    fn queued(&mut self, sampled_desktop:bool, windows:impl IntoIterator<Item=W>) {
        self.pending.clear();
        if sampled_desktop { self.pending.extend(windows); }
    }
    fn presented(&mut self) {
        std::mem::swap(&mut self.presented,&mut self.pending);
        self.pending.clear();
    }
    fn clear(&mut self) { self.presented.clear();self.pending.clear(); }
}

#[derive(Default)]
pub struct HiddenImports {
    owners: DesktopOwners<Window>,
    hidden: Vec<Candidate>,
    backoff: HashMap<DmaOwnerId, Backoff>,
    deadline: Option<Instant>,
}

impl HiddenImports {
    pub fn queued(&mut self, state: &MyWm, sampled_desktop:bool) {
        self.owners.queued(sampled_desktop,state.space.elements().cloned());
    }
    pub fn presented(&mut self) { self.owners.presented(); }
    pub fn presented_windows(&self)->&[Window] { &self.owners.presented }
    /// Only after the backend successfully clears the output and retires
    /// its submitted scanout. Neither old frame then protects an import.
    pub fn display_cleared(&mut self) {
        self.owners.clear();
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
    pub fn reclaim(
        &mut self,
        state: &mut MyWm,
        renderer: &mut GlesRenderer,
        display_cleared: bool,
        desktop_needed:bool,
    ) -> Result<(), GlesError> {
        self.deadline = None;
        // The first live selection sample, lock preparation and real drag
        // retain their existing conservative protection. A completed frozen
        // screenshot is an independently owned raster, not a live desktop.
        if (state.locked && !display_cleared) || (state.selecting && state.frozen.is_none()) || state.screenshot
            || state.drag.is_some() || state.dnd.is_some() {
            return Ok(());
        }
        let now = Instant::now();
        let space = &state.space;
        let share_window = state.share.window();
        let captured_workspace = state.share.captured_workspace();
        let captured = |w: &Window, mapped: bool| share_window == Some(w) || crate::visibility::workspace_captures(
            captured_workspace, state.active_workspace, mapped,
            &state.workspaces, w,
        );
        let presented = &self.owners.presented;
        let pending = &self.owners.pending;
        let protected = |w: &Window| {
            let mapped = space.element_location(w).is_some();
            protected_by_display(mapped && desktop_needed, presented.contains(w), pending.contains(w),
                captured(w, mapped), display_cleared)
        };
        // The history owns role identities only. Resolve exact presentation
        // and capture owners from their independently owned Window handles;
        // a destroyed role can still occur in a submitted display receipt.
        let live_order = &state.window_order;
        let live_dma = |id: &DmaOwnerId| live_order.iter()
            .any(|w| dma_owner(w).as_ref() == Some(id));
        let captured_list = captured_workspace.and_then(|index| state.workspaces.get(index));
        let protected_dma = |id: &DmaOwnerId| space.elements()
            .chain(presented.iter())
            .chain(pending.iter())
            .chain(share_window)
            .chain(captured_list.into_iter().flat_map(|list| list.iter().map(|(w, _)| w)))
            .any(|w| dma_owner(w).as_ref() == Some(id) && protected(w));
        // Keep history only for live windows that actually needed a reimport.
        // Decay lazily on transitions, never wake the compositor just to age it.
        self.backoff.retain(|id, b| live_dma(id) && b.aged(now) != 0);
        let pending_unmapped = || state.pending_toplevels.iter()
            .filter(|p| p.reclaim_imports && p.window.toplevel().is_some_and(|top| top.alive()))
            .map(|p| &p.window);
        let (mut count, mut dma_count) = (0u64, 0u64);
        #[cfg(debug_assertions)]
        let mut bytes = 0u64;
        let mut restore_mapped_shm=false;
        let deadline = &mut self.deadline;
        // Resolve a candidate only as part of its existing live-membership
        // check. Scan that same borrowed Window now, not a second lookup,
        // retained Arc or per-frame scratch owner vector.
        let mut scan_candidate = |c: &mut Candidate, window: &Window| {
            let at = c.deadline;
            if now < at {
                *deadline = Some(deadline.map_or(at, |old| old.min(at)));
                state.hidden_import_dirty.remove(window);
                return;
            }
            if c.processed && !state.hidden_import_dirty.remove(window) {
                return;
            }
            state.hidden_import_dirty.remove(window);
            #[cfg(debug_assertions)]
            { state.stats.hidden_import_scans += 1; }
            let mut retired = Retired::default();
            let keep_dma = |key: &WeakDmabuf| {
                state.dma_history.iter().any(|(id, history)| id != &c.owner
                    && history.keys.contains(key) && protected_dma(id))
            };
            let mut has_unreimportable = false;
            window.with_surfaces(|_, states| {
                let eviction = crate::shm::evict_hidden(renderer, states, &keep_dma);
                has_unreimportable |= eviction.unreimportable;
                retired.surfaces += u64::from(eviction.changed);
                #[cfg(debug_assertions)]
                { retired.gbm_bytes = retired.gbm_bytes.saturating_add(eviction.bytes as u64); }
            });
            // A hidden client may replace A with B before the first deadline.
            // A's GL import is now cache-only, but the client still owns A.
            // Retire every associated unused import, not the currently
            // committed surface alone. Never evict a visible swapchain key.
            if let Some(history) = state.dma_history.get(&c.owner).filter(|_| !has_unreimportable) {
                for key in &history.keys {
                    if !keep_dma(key) {
                        if let Some(buffer) = key.upgrade() {
                            retired.history += u64::from(renderer.evict_unused_dmabuf_import(&buffer));
                        }
                    }
                }
            }
            if let Some(history) = state.dma_history.get_mut(&c.owner) {
                history.keys.retain(|key| !key.is_gone());
                history.compact();
            }
            c.processed = true;
            c.evicted |= retired.restore_miss();
            // Frozen windows remain mapped, so unfreeze need not retile or
            // receive a fresh client commit before the first live repaint.
            // Rearm the existing SHM preparation obligation if we actually
            // detached a mapped owner; consume it only on a live scene.
            restore_mapped_shm |= retired.surfaces!=0 && !desktop_needed
                && space.element_location(window).is_some();
            count += retired.surfaces;
            dma_count += retired.history;
            #[cfg(debug_assertions)]
            { bytes = bytes.saturating_add(retired.gbm_bytes); }
        };
        #[cfg(debug_assertions)]
        let mut misses = 0u64;
        self.hidden.retain_mut(|c| {
            let managed = live_order.iter().find(|w| dma_owner(w).as_ref() == Some(&c.owner));
            let pending = managed.is_none();
            let Some(window) = managed.or_else(|| pending_unmapped().find(|w|
                dma_owner(w).as_ref() == Some(&c.owner))) else { return false; };
            if protected(window) {
                if c.evicted && (space.element_location(window).is_some()
                    || captured(window, false)) {
                    #[cfg(debug_assertions)]
                    { misses += 1; }
                    // Only learn from misses that a larger grace could have
                    // prevented. A window hidden for minutes should still
                    // release promptly next time.
                    if now.saturating_duration_since(c.since) <= Duration::from_secs(30) {
                        let next = Backoff::miss(self.backoff.get(&c.owner), now);
                        self.backoff.insert(c.owner.clone(), next);
                    }
                }
                return false;
            }
            observe_pending_unmap(&mut c.processed, &mut c.pending_unmap, pending);
            // Only a dirty candidate (or its first deadline) scans surfaces;
            // unrelated visible commits never inspect all historical buffers.
            scan_candidate(c, window);
            true
        });
        for (window, pending_unmap) in live_order.iter().map(|w| (w, false))
            .chain(pending_unmapped().map(|w| (w, true))).filter(|(w, _)| !protected(w)) {
            let Some(owner) = dma_owner(window) else { continue; };
            if !self.hidden.iter().any(|c| c.owner == owner) {
                let delay = self.backoff.get(&owner).map_or(Duration::from_secs(MIN_GRACE), |b| b.delay(now));
                let mut candidate = Candidate {
                    owner, since: now, deadline: now + delay, processed: false, evicted: false,
                    pending_unmap,
                };
                scan_candidate(&mut candidate, window);
                self.hidden.push(candidate);
            }
        }
        drop(scan_candidate);
        #[cfg(debug_assertions)]
        { state.stats.hidden_import_misses += misses; }
        // Clear stale dirty entries for windows that became visible or died
        // while reclaim was guarded. Keep weak histories only for live
        // windows or a still-presented/pending frame.
        state.hidden_import_dirty.clear();
        dma_count += retire_unowned_histories(&mut state.dma_history, &live_dma,
            &protected_dma, |buffer| renderer.evict_unused_dmabuf_import(buffer));
        #[cfg(debug_assertions)]
        { state.stats.hidden_dma_history_evictions += dma_count; }
        state.shm_dirty |= restore_mapped_shm;
        count += dma_count;
        if count != 0 {
            #[cfg(debug_assertions)]
            { state.stats.hidden_import_evictions += count; }
            #[cfg(debug_assertions)]
            { state.stats.hidden_gbm_reclaimed_bytes =
                state.stats.hidden_gbm_reclaimed_bytes.saturating_add(bytes); }
            renderer.cleanup_texture_cache()?;
            renderer.with_context(|gl| unsafe { gl.Flush() })?;
        }
        Ok(())
    }
}

#[test]
fn frozen_scene_owner_receipts_protect_first_sample_and_exact_capture_only(){
    let mut owners=DesktopOwners::<u8>::default();
    // The first selection frame still rendered the live desktop. A frozen
    // raster created by readback after composition cannot change its receipt.
    owners.queued(true,[1,2]);
    assert_eq!(owners.pending,[1,2]);assert!(owners.presented.is_empty());
    let protected=|o:&DesktopOwners<u8>,w:u8,mapped:bool,desktop_needed:bool,capture:Option<u8>|{
        protected_by_display(mapped&&desktop_needed,o.presented.contains(&w),o.pending.contains(&w),capture==Some(w),false)
    };
    assert!(protected(&owners,1,true,false,None)); // unresolved initial flip
    owners.presented();assert_eq!(owners.presented,[1,2]);
    // A failed/deferred frozen queue has not accepted a new owner list.
    assert!(protected(&owners,2,true,false,None));
    // The next accepted independent raster owns no normal client. Old scanout
    // stays protected until matching completion, including a delayed flip.
    owners.queued(false,[1,2]);assert!(owners.pending.is_empty());
    assert!(protected(&owners,1,true,false,None));
    owners.presented();assert!(owners.presented.is_empty());
    assert!(!protected(&owners,1,true,false,Some(2)));
    assert!(protected(&owners,2,true,false,Some(2))); // exact live window cast
    // Unfreeze restores prospective mapped import protection before drawing.
    assert!(protected(&owners,1,true,true,None));
    owners.queued(true,[1,2]);owners.presented();assert_eq!(owners.presented,[1,2]);
    owners.clear();assert!(owners.presented.is_empty()&&owners.pending.is_empty());
}

#[test]
fn cleared_display_no_longer_protects_mapped_or_submitted_windows() {
    assert!(protected_by_display(true, false, false, false, false));
    assert!(protected_by_display(false, true, true, false, false));
    assert!(!protected_by_display(true, true, true, false, true));
    assert!(protected_by_display(false, false, false, true, true));
    assert!(!protected_by_display(false, false, false, false, false));
}

#[test]
fn adaptive_grace_increases_after_misses_and_decays_without_wakes() {
    let now = Instant::now();
    let a = Backoff::miss(None, now);
    assert_eq!(a.delay(now), Duration::from_secs(20));
    let b = Backoff::miss(Some(&a), now);
    assert_eq!(b.delay(now), Duration::from_secs(25));
    let c = Backoff::miss(Some(&b), now);
    assert_eq!(c.delay(now), Duration::from_secs(30));
    assert_eq!(Backoff::miss(Some(&c), now).delay(now), Duration::from_secs(30));
    assert_eq!(c.delay(now + Duration::from_secs(300)), Duration::from_secs(25));
    assert_eq!(c.delay(now + Duration::from_secs(900)), Duration::from_secs(15));
}

#[test]
fn dma_history_is_live_identity_bounded_and_does_not_drop_large_pools() {
    use smithay::backend::allocator::{
        dmabuf::{Dmabuf, DmabufFlags}, Fourcc, Modifier,
    };
    fn buffer() -> Dmabuf {
        // Identity only: no DRM device, allocation or renderer required.
        let mut builder = Dmabuf::builder((1, 1), Fourcc::Xrgb8888,
            Modifier::Linear, DmabufFlags::empty());
        assert!(builder.add_plane(std::fs::File::open("/dev/null").unwrap().into(), 0, 0, 4));
        builder.build().unwrap()
    }
    let mut history = DmaHistory::default();
    let mut live: Vec<_> = (0..128).map(|_| buffer()).collect();
    for b in &live {
        history.record(b.weak());
    }
    assert_eq!(history.keys.len(), 128);
    let capacity = history.keys.capacity();
    for _ in 0..4000 {
        history.record(live[0].weak());
    }
    assert_eq!(history.keys.len(), 128);
    assert_eq!(history.keys.capacity(), capacity);
    live.truncate(4);
    history.record(buffer().weak());
    assert_eq!(history.keys.len(), 5);
    assert!(history.keys.capacity() < capacity);
    assert!(live.iter().all(|b| history.keys.contains(&b.weak())));
}

#[test]
fn historical_only_retirement_is_not_a_current_restore_miss() {
    assert!(!Retired { history: 128, ..Retired::default() }.restore_miss());
    assert!(!Retired::default().restore_miss());
    assert!(Retired { surfaces: 1, ..Retired::default() }.restore_miss());
    assert!(Retired { surfaces: 1, history: 128, ..Retired::default() }.restore_miss());
}

#[test]
fn unmapped_live_pool_retires_only_after_display_capture_and_remap_protection() {
    use smithay::backend::allocator::{dmabuf::{Dmabuf, DmabufFlags}, Fourcc, Modifier};
    fn buffer() -> Dmabuf {
        // A synthetic identity only, no DRM allocation or EGL context.
        let mut b = Dmabuf::builder((1, 1), Fourcc::Xrgb8888, Modifier::Linear, DmabufFlags::empty());
        assert!(b.add_plane(std::fs::File::open("/dev/null").unwrap().into(), 0, 0, 4));
        b.build().unwrap()
    }
    let client = buffer();
    let key = client.weak();
    let mut histories = HashMap::<u8, DmaHistory>::new();
    histories.entry(7).or_default().record(key.clone());
    for (live, mapped, presented, pending, captured, cleared) in [
        (&[7u8][..], true, false, false, false, false), // original mapped
        (&[][..], false, true, false, false, false),   // null-root unmap, old scanout
        (&[][..], false, false, true, false, false),   // submitted frame
        (&[][..], false, false, false, true, true),    // real live capture even after clear
        (&[7u8][..], true, false, false, false, false), // remap before retirement
    ] {
        let protected = |w: &u8| *w == 7 && protected_by_display(mapped, presented, pending, captured, cleared);
        assert_eq!(retire_unowned_histories(&mut histories, &|id| live.contains(id), &protected,
            |_| panic!("still-protected import cannot be retired")), 0);
        assert!(histories[&7].keys.contains(&key));
    }
    // Another live owner may share the same protocol buffer. Retire the
    // vanished record, not its still-protected texture.
    histories.entry(8).or_default().record(key.clone());
    assert_eq!(retire_unowned_histories(&mut histories, &|w| *w == 8, &|w| *w == 8,
        |_| panic!("shared protected import cannot be retired")), 0);
    assert!(!histories.contains_key(&7));
    assert!(histories[&8].keys.contains(&key));
    let dead = buffer();
    let dead_key = dead.weak();
    histories.entry(8).or_default().record(dead_key.clone());
    drop(dead);
    assert!(dead_key.is_gone(), "history does not own a client buffer");
    let mut requests = 0;
    assert_eq!(retire_unowned_histories(&mut histories, &|_| false, &|_| false, |b| {
        assert_eq!(b.weak(), key);
        requests += 1;
        true // synthetic cache-only retirement receipt, no GL required
    }), 1);
    assert_eq!(requests, 1);
    assert!(histories.is_empty());
    assert_eq!(retire_unowned_histories(&mut histories, &|_| false, &|_| false,
        |_| panic!("one-shot import retirement repeated")), 0);
    drop(client);
    assert!(key.is_gone());
    // The renderer may report that a descendant or another real owner still
    // holds the texture. Do not count that as reclaimed or force deletion.
    let held = buffer();
    histories.entry(9).or_default().record(held.weak());
    assert_eq!(retire_unowned_histories(&mut histories, &|_| false, &|_| false, |b| {
        assert_eq!(b.weak(), held.weak());
        false
    }), 0);
    assert!(histories.is_empty());
    assert!(!held.weak().is_gone());
}

#[test]
fn dma_history_role_keys_do_not_retain_destroyed_windows_during_deferred_reclaim() {
    use smithay::backend::allocator::{dmabuf::{Dmabuf, DmabufFlags}, Fourcc, Modifier};
    use std::sync::Arc;
    // Synthetic role IDs, independent of the Window Arc. Reuse a validated
    // client buffer across windows while the GL/scanout reclaim lane is held.
    let mut builder = Dmabuf::builder((1, 1), Fourcc::Xrgb8888,
        Modifier::Linear, DmabufFlags::empty());
    assert!(builder.add_plane(std::fs::File::open("/dev/null").unwrap().into(), 0, 0, 4));
    let buffer = builder.build().unwrap();
    let key = buffer.weak();
    let mut histories = HashMap::<u64, DmaHistory>::new();
    let presented = Arc::new(0u64);
    histories.entry(*presented).or_default().record(key.clone());
    for id in 1..=1024 {
        let window = Arc::new(id);
        let clone = window.clone();
        let weak = Arc::downgrade(&window);
        histories.entry(*window).or_default().record(key.clone());
        histories.entry(*clone).or_default().record(key.clone());
        drop(clone);
        drop(window);
        assert!(weak.upgrade().is_none(), "history retained a destroyed owner");
    }
    assert_eq!(histories.len(), 1025); // no renderer work while held
    // The independently submitted owner protects the shared buffer even
    // after dead metadata is drained. No dead Window Arc was needed for it.
    assert_eq!(retire_unowned_histories(&mut histories, &|_| false,
        &|id| *id == *presented,
        |_| panic!("shared presented import cannot be evicted")), 0);
    assert_eq!(histories.len(), 1);
    assert!(histories[&*presented].keys.contains(&key));
    // Exact same-role remap still owns its original history; only a later
    // unprotected retirement can evict its cache-only import.
    assert_eq!(retire_unowned_histories(&mut histories, &|id| *id == *presented,
        &|_| false, |_| panic!("remapped role lost its history")), 0);
    drop(presented);
    let mut evictions = 0;
    assert_eq!(retire_unowned_histories(&mut histories, &|_| false, &|_| false, |b| {
        assert_eq!(b.weak(), key);
        evictions += 1;
        true
    }), 1);
    assert_eq!(evictions, 1);
    assert!(histories.is_empty());
    assert!(!key.is_gone());
}

#[test]
fn pending_unmap_rearms_once_and_preserves_real_display_owners() {
    // A previously hidden and processed owner transitions to null-root
    // unmap while descendants may still hold compositor imports.
    let mut processed = true;
    let mut pending = false;
    observe_pending_unmap(&mut processed, &mut pending, true);
    assert!(pending && !processed);
    // Rendering remains guarded by the same submitted/presented/capture
    // identities. No eviction is authorized until all are gone.
    let mut owners = DesktopOwners::<u8>::default();
    owners.queued(true, [7]);
    assert!(protected_by_display(false, false, owners.pending.contains(&7), false, false));
    owners.presented();
    assert!(protected_by_display(false, owners.presented.contains(&7), false, false, false));
    owners.queued(false, []);
    owners.presented();
    assert!(protected_by_display(false, false, false, true, false));
    assert!(!protected_by_display(false, false, false, false, false));
    // One scan detaches imports only; repeated pending state does not rearm.
    processed = true;
    for _ in 0..1024 { observe_pending_unmap(&mut processed, &mut pending, true); }
    assert!(processed && pending);
    // Same role remaps before a scan or after it: ordinary mapped owner is
    // protected, and a later independent unmap can earn one new scan.
    observe_pending_unmap(&mut processed, &mut pending, false);
    assert!(processed && !pending);
    assert!(protected_by_display(true, false, false, false, false));
    observe_pending_unmap(&mut processed, &mut pending, true);
    assert!(!processed && pending);
}
