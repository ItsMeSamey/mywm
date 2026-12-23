//! Keep the last committed client buffer but retire compositor-owned imports
//! for hidden windows after a short grace period. Protect the submitted
//! desktop until its matching page flip completes.
use crate::MyWm;
use smithay::{
    backend::renderer::{gles::{GlesError, GlesRenderer}, Renderer},
    desktop::Window,
};
use std::{collections::HashMap, time::{Duration, Instant}};

const MIN_GRACE: u64 = 15;
const MAX_MISSES: u8 = 3;
const DECAY_SECONDS: u64 = 300;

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


struct Candidate {
    window: Window,
    since: Instant,
    deadline: Instant,
    processed: bool,
    evicted: bool,
}

#[derive(Default)]
pub struct HiddenImports {
    presented: Vec<Window>,
    pending: Vec<Window>,
    hidden: Vec<Candidate>,
    backoff: HashMap<Window, Backoff>,
    deadline: Option<Instant>,
}

impl HiddenImports {
    pub fn queued(&mut self, state: &MyWm) {
        self.pending.clear();
        self.pending.extend(state.space.elements().cloned());
    }
    pub fn presented(&mut self) {
        std::mem::swap(&mut self.presented, &mut self.pending);
        self.pending.clear();
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
    pub fn reclaim(
        &mut self,
        state: &mut MyWm,
        renderer: &mut GlesRenderer,
        new_imports: bool,
    ) -> Result<(), GlesError> {
        self.deadline = None;
        // Selection, freeze, lock and drag scenes may retain additional
        // render elements not represented by the regular mapped window set.
        if state.locked || state.selecting || state.screenshot || state.frozen.is_some()
            || state.drag.is_some() || state.dnd.is_some() {
            state.hidden_import_dirty |= new_imports;
            return Ok(());
        }
        let recheck = new_imports | std::mem::take(&mut state.hidden_import_dirty);
        let now = Instant::now();
        let protected = |w: &Window| {
            state.space.element_location(w).is_some()
                || self.presented.contains(w)
                || self.pending.contains(w)
                || state.share.window() == Some(w)
        };
        // Keep history only for live windows that actually needed a reimport.
        // Decay lazily on transitions, never wake the compositor just to age it.
        self.backoff.retain(|w, b| state.window_order.contains(w) && b.aged(now) != 0);
        let mut misses = 0u64;
        self.hidden.retain(|c| {
            if !state.window_order.contains(&c.window) { return false; }
            if protected(&c.window) {
                if c.evicted && (state.space.element_location(&c.window).is_some()
                    || state.share.window() == Some(&c.window)) {
                    misses += 1;
                    // Only learn from misses that a larger grace could have
                    // prevented. A window hidden for minutes should still
                    // release promptly next time.
                    if now.saturating_duration_since(c.since) <= Duration::from_secs(30) {
                        let next = Backoff::miss(self.backoff.get(&c.window), now);
                        self.backoff.insert(c.window.clone(), next);
                    }
                }
                return false;
            }
            true
        });
        state.stats.hidden_import_misses += misses;
        for window in state.window_order.iter().filter(|w| !protected(w)) {
            if !self.hidden.iter().any(|c| &c.window == window) {
                let delay = self.backoff.get(window).map_or(Duration::from_secs(MIN_GRACE), |b| b.delay(now));
                self.hidden.push(Candidate {
                    window: window.clone(), since: now, deadline: now + delay, processed: false, evicted: false,
                });
            }
        }
        let (mut count, mut bytes) = (0u64, 0u64);
        for c in &mut self.hidden {
            let at = c.deadline;
            if now < at {
                self.deadline = Some(self.deadline.map_or(at, |old| old.min(at)));
                continue;
            }
            if c.processed && !recheck {
                continue;
            }
            let before = count;
            c.window.with_surfaces(|_, states| {
                let (changed, freed) = crate::shm::evict_hidden(renderer, states);
                count += u64::from(changed);
                bytes = bytes.saturating_add(freed as u64);
            });
            c.processed = true;
            c.evicted |= count != before;
        }
        if count != 0 {
            state.stats.hidden_import_evictions += count;
            state.stats.hidden_gbm_reclaimed_bytes =
                state.stats.hidden_gbm_reclaimed_bytes.saturating_add(bytes);
            renderer.cleanup_texture_cache()?;
            renderer.with_context(|gl| unsafe { gl.Flush() })?;
        }
        Ok(())
    }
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
