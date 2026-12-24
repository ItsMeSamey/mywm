//! Keep background work at its original scheduler priority when the compositor
//! event loop has an optional latency-oriented priority boost.
use std::{io, sync::OnceLock, thread};

static NORMALIZE: OnceLock<fn()> = OnceLock::new();

/// The executable installs this before requesting a boost. Library users and
/// ordinary nested sessions keep the standard thread behavior.
pub fn install_normalizer(normalize: fn()) {
    let _ = NORMALIZE.set(normalize);
}

pub fn spawn<F, T>(work: F) -> thread::JoinHandle<T>
where F: FnOnce() -> T + Send + 'static, T: Send + 'static {
    thread::spawn(move || { if let Some(normalize) = NORMALIZE.get() { normalize(); } work() })
}

pub fn spawn_named<F, T>(name: &str, work: F) -> io::Result<thread::JoinHandle<T>>
where F: FnOnce() -> T + Send + 'static, T: Send + 'static {
    thread::Builder::new().name(name.into()).spawn(move || {
        if let Some(normalize) = NORMALIZE.get() { normalize(); }
        work()
    })
}
