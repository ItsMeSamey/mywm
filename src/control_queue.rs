use my_wm::ui::Control;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Clone)]
pub struct Queue(Arc<(Mutex<State>, Condvar)>);
#[derive(Default)]
struct State {
    pending: [Option<Job>; 3],
    turn: usize,
    revisions: [u64; 3],
}
#[derive(Clone)]
pub struct Job {
    pub kind: Control,
    pub delta: i32,
    pub target: Option<u8>,
    pub output: String,
    pub read_only: bool,
    pub revision: u64,
}
fn index(kind: Control) -> usize {
    match kind {
        Control::Brightness => 0,
        Control::Contrast => 1,
        Control::Volume => 2,
    }
}
impl Queue {
    pub fn new() -> Self {
        Self(Arc::new((Mutex::new(State::default()), Condvar::new())))
    }
    pub fn submit(&self, kind: Control, delta: i32, output: String, read_only: bool) {
        self.enqueue(kind, delta, output, read_only, None)
    }
    pub fn set(&self, kind: Control, output: String, value: u8) {
        self.enqueue(
            kind,
            0,
            output,
            false,
            Some(value.min(if kind == Control::Volume { 200 } else { 100 })),
        )
    }
    fn enqueue(
        &self,
        kind: Control,
        mut delta: i32,
        output: String,
        read_only: bool,
        target: Option<u8>,
    ) {
        let (lock, cv) = &*self.0;
        let mut state = lock.lock().unwrap();
        let i = index(kind);
        if read_only && state.pending[i].is_some() {
            return;
        }
        state.revisions[i] = state.revisions[i].wrapping_add(1);
        let revision = state.revisions[i];
        if let Some(old) = state.pending[i].take() {
            if delta != 0 && old.delta != 0 && old.output == output {
                delta = (old.delta + delta).clamp(-200, 200);
                if delta == 0 {
                    return;
                }
            }
        }
        state.pending[i] = Some(Job {
            kind,
            delta,
            output,
            read_only,
            revision,
            target,
        });
        cv.notify_all();
    }
    // DDC shares one bus. Audio must not wait for monitor read retries.
    pub fn recv(&self, audio: bool) -> Job {
        let (lock, cv) = &*self.0;
        let mut state = lock.lock().unwrap();
        loop {
            let first = state.turn;
            let slots = if audio { [2, 2] } else { [first, 1 - first] };
            for i in slots {
                if let Some(job) = state.pending[i].take() {
                    if !audio {
                        state.turn = 1 - i;
                    }
                    return job;
                }
            }
            state = cv.wait(state).unwrap();
        }
    }
    pub fn current(&self, kind: Control, revision: u64) -> bool {
        self.0 .0.lock().unwrap().revisions[index(kind)] == revision
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesces_and_rejects_stale() {
        let q = Queue::new();
        q.submit(Control::Brightness, 1, "DP-1".into(), false);
        let old = 1;
        q.submit(Control::Brightness, 1, "DP-1".into(), false);
        assert!(!q.current(Control::Brightness, old));
        let job = q.recv(false);
        assert_eq!(job.delta, 2);
        assert!(q.current(Control::Brightness, job.revision));
    }
    #[test]
    fn opposing_adjustments_do_not_turn_into_mute() {
        let q = Queue::new();
        q.submit(Control::Volume, 20, "DP-1".into(), false);
        q.submit(Control::Volume, -20, "DP-1".into(), false);
        assert!(q.0 .0.lock().unwrap().pending[2].is_none());
    }
    #[test]
    fn burst_retains_final_target() {
        let q = Queue::new();
        q.set(Control::Brightness, "DP-1".into(), 50);
        let old = q.recv(false);
        for i in 0..10000 {
            q.set(Control::Brightness, "DP-1".into(), (i % 101) as u8);
        }
        q.set(Control::Brightness, "DP-1".into(), 0);
        q.submit(Control::Brightness, 0, "DP-1".into(), true);
        q.set(Control::Volume, String::new(), 200);
        q.set(Control::Contrast, "DP-1".into(), 65);
        assert!(!q.current(old.kind, old.revision));
        assert_eq!(q.recv(true).target, Some(200));
        assert_eq!(q.recv(false).target, Some(65));
        assert_eq!(q.recv(false).target, Some(0));
        assert!(q.0 .0.lock().unwrap().pending.iter().all(Option::is_none));
    }
}
