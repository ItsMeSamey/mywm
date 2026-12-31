//! Best-effort normal-class scheduling for the native compositor event loop.
//! No realtime priorities, global CPU control, extra privileges or periodic work.
use std::{io, os::unix::process::CommandExt, process::Command, sync::atomic::{AtomicBool, Ordering}};

const TARGET_NICE: i32 = -5;
static RESET_INHERITED: AtomicBool = AtomicBool::new(false);

// Linux's raw getpriority syscall returns 20 - nice, avoiding the ambiguous
// -1 success value of the libc wrapper. These syscalls allocate no memory,
// including when used after fork in a Command pre_exec hook.
fn current_nice() -> io::Result<i32> {
    let value = unsafe { libc::syscall(libc::SYS_getpriority, libc::PRIO_PROCESS as libc::c_long, 0 as libc::c_long) };
    if value < 0 { return Err(io::Error::last_os_error()); }
    Ok(20 - value as i32)
}

fn set_nice(priority: i32) -> io::Result<()> {
    let result = unsafe { libc::syscall(libc::SYS_setpriority, libc::PRIO_PROCESS as libc::c_long, 0 as libc::c_long, priority as libc::c_long) };
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn boost_target(policy: i32, nice: i32, disabled: bool) -> Option<i32> {
    // Respect administrator/user-supplied scheduling policy and priorities.
    (!disabled && policy == libc::SCHED_OTHER && nice == 0).then_some(TARGET_NICE)
}

fn needs_reset(active: bool, inherited: i32) -> bool {
    active && inherited < 0
}

fn reset_inherited() -> io::Result<()> {
    if RESET_INHERITED.load(Ordering::Relaxed) && needs_reset(true, current_nice()?) {
        set_nice(0)?;
    }
    Ok(())
}

fn reset_worker() {
    // Raising a thread's numeric nice value needs no privilege on Linux.
    let _ = reset_inherited();
}

// Qt reads this on its first fill. Configure it before workers start without
// loading Qt or overriding the user's own setting in child applications.
#[cfg(feature = "qt-menu")]
static QT_ENV_ADDED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "qt-menu")]
pub(crate) fn configure_qt_raster() {
    if std::env::var_os("QT_NO_GUI_THREADPOOL").is_none() {
        std::env::set_var("QT_NO_GUI_THREADPOOL", "1");
        QT_ENV_ADDED.store(true, Ordering::Relaxed);
    }
}

/// Never give an application the compositor's elevated priority. Run this
/// after fork, not before: RTKit can complete between spawn and actual fork.
pub(crate) fn normalize_client(cmd: &mut Command) {
    #[cfg(feature = "qt-menu")]
    if QT_ENV_ADDED.load(Ordering::Relaxed) {
        cmd.env_remove("QT_NO_GUI_THREADPOOL");
    }
    if RESET_INHERITED.load(Ordering::Relaxed) {
        // SAFETY: the hook uses only atomics and scalar Linux syscalls on this
        // child, with no allocations, locks, logging or access to parent state.
        unsafe { cmd.pre_exec(reset_inherited); }
    }
}

/// Call only once in the native event-loop thread after startup workers have
/// been created, before event dispatch. RTKit is optional and never delays
/// the event loop, even if D-Bus or authorization is unavailable.
pub(crate) fn prioritize_event_loop() {
    let policy = unsafe { libc::sched_getscheduler(0) };
    let Ok(nice) = current_nice() else { return; };
    let Some(target) = boost_target(policy, nice,
        std::env::var_os("MYWM_DISABLE_SCHEDULER_QOS").is_some())
    else { return; };
    mywm::worker::install_normalizer(reset_worker);
    RESET_INHERITED.store(true, Ordering::Relaxed);

    // Existing permission (e.g. administrator configured a nice resource
    // limit) is sufficient: no additional service or package permission.
    if set_nice(target).is_ok() { return; }
    let tid = unsafe { libc::syscall(libc::SYS_gettid) };
    if tid <= 0 { return; }

    let _ = mywm::worker::spawn_named("mywm-scheduler", move || {
        let request = || -> zbus::Result<()> {
            let conn = zbus::blocking::connection::Builder::system()?
                .method_timeout(std::time::Duration::from_secs(2)).build()?;
            let proxy = zbus::blocking::Proxy::new(&conn,
                "org.freedesktop.RealtimeKit1", "/org/freedesktop/RealtimeKit1",
                "org.freedesktop.RealtimeKit1")?;
            // This requests SCHED_OTHER nice only for our original main TID.
            // No MakeThreadRealtime call, arbitrary PID, retries or timers.
            proxy.call("MakeThreadHighPriority", &(tid as u64, target))
        };
        let _ = request();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_normal_policy_only_and_bounded() {
        assert_eq!(boost_target(libc::SCHED_OTHER, 0, false), Some(-5));
        for policy in [libc::SCHED_BATCH, libc::SCHED_IDLE, libc::SCHED_FIFO, libc::SCHED_RR, -1] {
            assert_eq!(boost_target(policy, 0, false), None);
        }
        for nice in [-20, -5, -1, 1, 19] {
            assert_eq!(boost_target(libc::SCHED_OTHER, nice, false), None);
        }
        assert_eq!(boost_target(libc::SCHED_OTHER, 0, true), None);
    }

    #[test]
    fn only_inherited_elevation_is_normalized() {
        assert!(needs_reset(true, -5));
        assert!(!needs_reset(false, -5));
        assert!(!needs_reset(true, 0));
        assert!(!needs_reset(true, 19));
    }
}
