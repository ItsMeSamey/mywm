//! Optional CPU-weight preference for native Wayland apps launched by us.
//! A scope is an ordinary systemd user scope, not a per-PID nice operation.
//! Unknown apps, unowned cgroups, unavailable delegation and old kernels
//! leave normal scheduling unchanged.
use crate::resource_identity::{same_optional};
use crate::{state::ClientState, MyWm};
use smithay::reexports::wayland_server::Resource;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

const BASE: u64 = 100;
const VISIBLE: u64 = 150;
const FOCUSED: u64 = 200;
const HELPER: &str = "--mywm-managed-app";

// A live window cast is presentation, even when its exact source is off
// the physical workspace. A frozen/parked cast does not supply this bit.
// Only a physically mapped actual keyboard owner can earn FOCUSED.
fn presentation_weight(mapped: bool, captured: bool, buffered: bool, focused: bool) -> Option<u64> {
    if !buffered || !(mapped || captured) { return None; }
    Some(if mapped && focused { FOCUSED } else { VISIBLE })
}

// A physically mapped window is capture-only while the independent raster
// replaces the physical desktop. An ordinary visible cast is already in
// the mapped iterator and must not be submitted twice.
fn capture_only(mapped: bool, desktop_live: bool) -> bool {
    !mapped || !desktop_live
}

fn user_bus(uid: u32) -> bool {
    let runtime = format!("/run/user/{uid}");
    std::env::var_os("XDG_RUNTIME_DIR").as_deref() == Some(OsStr::new(&runtime))
        && std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .is_none_or(|a| {
                a.split(',').next() == Some(format!("unix:path={runtime}/bus").as_str())
            })
        && std::fs::metadata(format!("{runtime}/bus")).is_ok()
}

// A user manager without the CPU controller cannot provide this policy.
// Do not create scopes merely to discover that the controller is absent.
fn delegated_cpu(uid: u32) -> bool {
    let path =
        format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers");
    let mut text = String::new();
    File::open(path)
        .and_then(|f| f.take(4096).read_to_string(&mut text))
        .is_ok()
        && text
            .split_whitespace()
            .any(|controller| controller == "cpu")
}

fn unit_name(unit: &str) -> bool {
    let Some(body) = unit
        .strip_prefix("mywm-app-")
        .and_then(|u| u.strip_suffix(".scope"))
    else {
        return false;
    };
    let Some((nonce, serial)) = body.split_once('-') else {
        return false;
    };
    nonce.len() == 32
        && nonce.bytes().all(|b| b.is_ascii_hexdigit())
        && !serial.is_empty()
        && serial.bytes().all(|b| b.is_ascii_digit())
}

fn scope_path(uid: u32, unit: &str) -> PathBuf {
    PathBuf::from(format!(
        "/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"
    ))
    .join(unit)
}

// Only the unified cgroup path, not v1 controller paths or arbitrary
// descendants, is accepted. Never resolve a path supplied by a client.
fn unified_path(text: &str) -> Option<&Path> {
    let path = Path::new(text.lines().find_map(|l| l.strip_prefix("0::"))?);
    path.is_absolute().then_some(path)
}

fn proc_scope(pid: u32) -> Option<PathBuf> {
    let mut text = String::new();
    File::open(format!("/proc/{pid}/cgroup"))
        .ok()?
        .take(16384)
        .read_to_string(&mut text)
        .ok()?;
    unified_path(&text).map(Path::to_owned)
}

struct Identity {
    pid: u32,
    fd: OwnedFd,
}
impl Identity {
    fn alive(&self) -> bool {
        let mut p = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // An interrupted or failed check is not an authenticated live PID.
        unsafe { libc::poll(&mut p, 1, 0) == 0 }
    }
    fn path(&self) -> Option<PathBuf> {
        if !self.alive() {
            return None;
        }
        let path = proc_scope(self.pid)?;
        self.alive().then_some(path)
    }
    fn direct(pid: u32) -> Option<Self> {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
        (fd >= 0).then(|| Self {
            pid,
            fd: unsafe { OwnedFd::from_raw_fd(fd as i32) },
        })
    }
}

// Capture the kernel peer pidfd at accept time, not a PID extracted from
// app-id/title/environment or a later /proc lookup. On old kernels ignore
// this optional optimization rather than risk a recycled PID.
pub(crate) struct Peer {
    identity: Identity,
}
impl Peer {
    pub(crate) fn pid_if_alive(&self)->Option<u32>{
        self.identity.alive().then_some(self.identity.pid)
    }
    /// Group only two independently kernel-pinned live peers. Checking both
    /// pidfds again after matching numeric PIDs closes the exit/reuse window;
    /// a bare PID, app-id, executable path, or claimed environment is never
    /// a group identity. Failure means a fresh independent domain.
    pub(crate) fn same_live_process(&self,other:&Self)->bool {
        let Some(pid)=self.pid_if_alive() else{return false;};
        other.pid_if_alive()==Some(pid)&&self.pid_if_alive()==Some(pid)&&other.pid_if_alive()==Some(pid)
    }
    // Only use for an already authenticated descendant whose kernel start
    // identity is verified immediately before and after acquiring pidfd.
    pub(crate) fn pin_pid(pid:u32)->Option<Arc<Self>>{
        Some(Arc::new(Self{identity:Identity::direct(pid)?}))
    }

    pub(crate) fn from_socket(socket: &std::os::unix::net::UnixStream) -> Option<Arc<Self>> {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        } != 0
            || len as usize != std::mem::size_of_val(&cred)
            || cred.pid <= 0
            || cred.uid != unsafe { libc::getuid() }
        {
            return None;
        }
        let mut fd = -1i32;
        let mut len = std::mem::size_of_val(&fd) as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERPIDFD,
                (&mut fd as *mut i32).cast(),
                &mut len,
            )
        } != 0
            || fd < 0
        {
            return None;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if len as usize != std::mem::size_of::<i32>()
            || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0
        {
            return None;
        }
        Some(Arc::new(Self {
            identity: Identity {
                pid: cred.pid as u32,
                fd,
            },
        }))
    }
}

struct Managed {
    unit: String,
    owner: Identity,
}
struct Snapshot {
    scopes: Vec<Arc<Managed>>,
    presented: Vec<(Arc<Peer>, u64)>,
}
#[derive(Default)]
struct Inbox {
    latest: Option<Snapshot>,
    stop: bool,
}
type Mailbox = Arc<(Mutex<Inbox>, Condvar)>;

pub(crate) struct Qos {
    nonce: String,
    serial: u64,
    scopes: HashMap<u32, Arc<Managed>>,
    dirty: bool,
    mailbox: Mailbox,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Qos {
    pub(crate) fn new() -> Option<Self> {
        if !std::env::args_os().any(|a| a == "--native")
            || std::env::var_os("MYWM_DISABLE_FOREGROUND_QOS").is_some()
            || !user_bus(unsafe { libc::getuid() })
            || !delegated_cpu(unsafe { libc::getuid() })
        {
            return None;
        }
        // If the kernel cannot supply the original socket peer pidfd,
        // do not move applications into scopes we could never verify.
        let (sock, _peer) = std::os::unix::net::UnixStream::pair().ok()?;
        Peer::from_socket(&sock)?;
        let mut bytes = [0u8; 16];
        if unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), libc::GRND_NONBLOCK) }
            != bytes.len() as isize
        {
            return None;
        }
        let nonce: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mailbox = Mailbox::default();
        let input = mailbox.clone();
        let worker = mywm::worker::spawn_named("mywm-app-qos", move || run_worker(input)).ok()?;
        Some(Self {
            nonce,
            serial: 0,
            scopes: HashMap::new(),
            dirty: false,
            mailbox,
            worker: Some(worker),
        })
    }
    pub(crate) fn changed(&mut self) {
        self.dirty = true;
    }

    // The helper is just the app's original process before exec. It tries
    // moving *itself* into a user scope; even a bus failure never results in
    // a second copy of the application. The compositor's normal child
    // launch path still controls inherited priority and pidfd reaping.
    pub(crate) fn wrap(&mut self, cmd: &Command) -> Option<(String, Command)> {
        self.serial = self.serial.checked_add(1)?;
        let unit = format!("mywm-app-{}-{}.scope", self.nonce, self.serial);
        let mut helper = Command::new("/proc/self/exe");
        helper
            .arg(HELPER)
            .arg(&unit)
            .arg(cmd.get_program())
            .args(cmd.get_args())
            .stdin(std::process::Stdio::null());
        for (key, value) in cmd.get_envs() {
            if let Some(value) = value {
                helper.env(key, value);
            } else {
                helper.env_remove(key);
            }
        }
        if let Some(cwd) = cmd.get_current_dir() {
            helper.current_dir(cwd);
        }
        Some((unit, helper))
    }
    pub(crate) fn launched(&mut self, pid: u32, unit: String) {
        if let Some(owner) = Identity::direct(pid) {
            self.scopes.insert(pid, Arc::new(Managed { unit, owner }));
            self.changed();
        }
    }
    pub(crate) fn exited(&mut self, pid: u32) {
        if self.scopes.remove(&pid).is_some() {
            self.changed();
        }
    }
    fn submit(&mut self, presented: Vec<(Arc<Peer>, u64)>) {
        let (lock, wake) = &*self.mailbox;
        lock.lock().unwrap().latest = Some(Snapshot {
            scopes: self.scopes.values().cloned().collect(),
            presented,
        });
        wake.notify_one();
        self.dirty = false;
    }
}
impl Drop for Qos {
    fn drop(&mut self) {
        let (lock, wake) = &*self.mailbox;
        lock.lock().unwrap().stop = true;
        wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// The helper has already passed the compositor's ordinary child nice-reset
// and runs as its normal user, never in the display event loop. A transient
// systemd request moves only this PID; if it fails, exec the original command
// directly. No shell interpolation, inherited privileges, or duplicate exec.
pub(crate) fn launch_helper() -> Option<io::Result<()>> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(HELPER)) {
        return None;
    }
    Some((|| {
        let unit = args
            .next()
            .and_then(|s| s.into_string().ok())
            .filter(|u| unit_name(u))
            .ok_or_else(|| io::Error::other("Invalid managed app scope"))?;
        let program = args
            .next()
            .ok_or_else(|| io::Error::other("Missing managed app command"))?;
        let uid = unsafe { libc::getuid() };
        if user_bus(uid) && delegated_cpu(uid) && try_start_scope(&unit) {
            // The returned job can finish after StartTransientUnit returns.
            // Bound this launch-only wait so the original command is never
            // stuck behind an unavailable resource manager.
            let expected = scope_path(uid, &unit);
            let deadline = Instant::now() + Duration::from_millis(100);
            while proc_scope(std::process::id()).as_ref() != Some(&expected)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Err(Command::new(program).args(args).exec())
    })())
}
fn try_start_scope(unit: &str) -> bool {
    // D-Bus method_timeout does not cover every connection/authentication
    // failure. This launch-only thread bounds even those failures; exec
    // replaces the helper (and any still-blocked worker) with the original
    // program exactly once. A submitted request contains a pidfd, so a late
    // manager decision cannot target a reused numeric PID.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let unit = unit.to_owned();
    if std::thread::Builder::new()
        .name("mywm-app-scope".into())
        .spawn(move || {
            let _ = tx.send(start_scope(&unit).is_ok());
        })
        .is_err()
    {
        return false;
    }
    rx.recv_timeout(Duration::from_millis(450)).unwrap_or(false)
}
fn start_scope(unit: &str) -> zbus::Result<()> {
    use zbus::zvariant::{Fd, OwnedObjectPath, Value};
    let pidfd = Identity::direct(std::process::id())
        .ok_or_else(|| io::Error::other("Unable to identify managed app process"))?
        .fd;
    // Modern systemd supports the PIDFDs transient-scope property. Do not
    // fall back to the legacy numeric PIDs property, since a delayed job
    // could otherwise move a different process after PID reuse.
    let conn = zbus::blocking::connection::Builder::session()?
        .method_timeout(Duration::from_millis(350))
        .build()?;
    let proxy = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )?;
    let props = vec![
        ("Description", Value::new("MyWm application")),
        ("Slice", Value::new("app.slice")),
        ("PIDFDs", Value::new(vec![Fd::from(pidfd)])),
        ("CPUWeight", Value::new(BASE)),
        ("CollectMode", Value::new("inactive-or-failed")),
    ];
    let auxiliary: Vec<(&str, Vec<(&str, Value<'_>)>)> = vec![];
    let _: OwnedObjectPath = proxy.call("StartTransientUnit", &(unit, "fail", props, auxiliary))?;
    Ok(())
}

struct Weight {
    file: File,
    last: u64,
}
impl Weight {
    fn open(path: &Path) -> io::Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(
                Path::new("/sys/fs/cgroup")
                    .join(path.strip_prefix("/").map_err(io::Error::other)?)
                    .join("cpu.weight"),
            )?;
        // Preserve any manually tuned value. We own only the baseline
        // transient scope created with CPUWeight=100.
        if read_weight(&mut file)? != BASE {
            return Err(io::Error::other("Non-default CPU weight"));
        }
        Ok(Self { file, last: BASE })
    }
    fn set(&mut self, want: u64) -> io::Result<()> {
        if want == self.last {
            return Ok(());
        }
        if read_weight(&mut self.file)? != self.last {
            return Err(io::Error::other("CPU weight changed externally"));
        }
        self.file.seek(SeekFrom::Start(0))?;
        let value = format!("{want}\n");
        if self.file.write(value.as_bytes())? != value.len() {
            return Err(io::Error::other("Incomplete CPU weight write"));
        }
        self.last = want;
        Ok(())
    }
}
impl Drop for Weight {
    fn drop(&mut self) {
        let _ = self.set(BASE);
    }
}
fn read_weight(file: &mut File) -> io::Result<u64> {
    file.seek(SeekFrom::Start(0))?;
    let mut text = String::new();
    file.take(32).read_to_string(&mut text)?;
    text.trim().parse().map_err(io::Error::other)
}
fn merge_weight(
    desired: &mut HashMap<String, (PathBuf, u64)>,
    unit: &str,
    path: PathBuf,
    weight: u64,
) {
    desired
        .entry(unit.to_owned())
        .and_modify(|(_, w)| *w = (*w).max(weight))
        .or_insert((path, weight));
}
fn run_worker(mailbox: Mailbox) {
    let uid = unsafe { libc::getuid() };
    let mut boosted = HashMap::<String, Weight>::new();
    let mut rejected = HashSet::<String>::new();
    loop {
        let snapshot = {
            let (lock, wake) = &*mailbox;
            let mut inbox = lock.lock().unwrap();
            while inbox.latest.is_none() && !inbox.stop {
                inbox = wake.wait(inbox).unwrap();
            }
            if inbox.stop {
                break;
            }
            inbox.latest.take().unwrap()
        };
        rejected.retain(|u| snapshot.scopes.iter().any(|s| &s.unit == u));
        // A scope is ours only if the still-live process actually launched
        // by this compositor has entered that exact user cgroup.
        let mut desired = HashMap::<String, (PathBuf, u64)>::new();
        for (peer, weight) in &snapshot.presented {
            let Some(path) = peer.identity.path() else {
                continue;
            };
            let Some(unit) = path
                .file_name()
                .and_then(OsStr::to_str)
                .filter(|u| unit_name(u))
            else {
                continue;
            };
            if path != scope_path(uid, unit) || rejected.contains(unit) {
                continue;
            }
            let Some(scope) = snapshot.scopes.iter().find(|s| s.unit == unit) else {
                continue;
            };
            if scope.owner.path().as_ref() != Some(&path) {
                continue;
            }
            merge_weight(&mut desired, &scope.unit, path, *weight);
        }
        // Drop restores baseline on focus loss, unmap, lock, process exit.
        boosted.retain(|unit, _| desired.contains_key(unit));
        for (unit, (path, want)) in desired {
            if !boosted.contains_key(&unit) {
                let opened = Weight::open(&path);
                let still_owned = snapshot
                    .scopes
                    .iter()
                    .find(|s| s.unit == unit)
                    .is_some_and(|s| s.owner.path().as_ref() == Some(&path));
                if let Ok(weight) = opened {
                    if still_owned {
                        boosted.insert(unit.clone(), weight);
                    }
                }
            }
            if boosted
                .get_mut(&unit)
                .is_some_and(|weight| weight.set(want).is_err())
            {
                boosted.remove(&unit);
                rejected.insert(unit);
            }
        }
    }
}
impl MyWm {
    pub(crate) fn qos_changed(&mut self) {
        if let Some(qos) = self.foreground_qos.as_mut() {
            qos.changed();
        }
    }
    pub(crate) fn sync_foreground_qos(&mut self) {
        if !self.foreground_qos.as_ref().is_some_and(|q| q.dirty) {
            return;
        }
        let mut presented = Vec::new();
        if !self.locked && self.visibility.is_output_active() {
            let focus = self
                .popup_keyboard_root()
                .or_else(|| self.seat.get_keyboard()?.current_focus());
            // Display casts are frozen when their bank is parked. Only an
            // unblocked exact window cast can add a hidden presentation
            // source today. Do not scan unrelated inactive workspaces on
            // every keyboard-focus transition.
            let desktop_live = !self.frozen_desktop_presented();
            let captured = self.share.window().filter(|w|
                capture_only(self.space.element_location(w).is_some(), desktop_live) && self.window_order.contains(w));
            let presented_windows = self.space.elements().filter(|_| desktop_live).map(|w| (w, true))
                .chain(captured.into_iter().map(|w| (w, false)));
            for (w, mapped) in presented_windows {
                let Some(t) = w.toplevel().filter(|t| t.alive()) else {
                    continue;
                };
                let Some(weight) = presentation_weight(mapped, !mapped,
                    !w.geometry().size.is_empty() && crate::transient::client_mapped(w),
                    same_optional(focus.as_ref(),Some(t.wl_surface())))
                else { continue; };
                let Some(client) = t.wl_surface().client() else {
                    continue;
                };
                let Some(peer) = client
                    .get_data::<ClientState>()
                    .and_then(|s| s.qos_peer.clone())
                else {
                    continue;
                };
                presented.push((peer, weight));
            }
        }
        if let Some(qos) = self.foreground_qos.as_mut() {
            qos.submit(presented);
        }
    }
    pub(crate) fn spawn_application(&mut self, cmd: &mut Command) -> io::Result<()> {
        if let Some((unit, mut helper)) = self.foreground_qos.as_mut().and_then(|q| q.wrap(cmd)) {
            // The helper itself has not exec'd if spawn returns an error,
            // so falling back here cannot start a second application.
            if self.spawn_client(&mut helper).is_ok() {
                if let (Some(qos), Some((_, child, _))) =
                    (self.foreground_qos.as_mut(), self.children.last())
                {
                    qos.launched(child.id(), unit);
                }
                return Ok(());
            }
        }
        self.spawn_client(cmd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_weight_requires_real_buffer_and_exact_live_capture() {
        for mapped in [false, true] {
            for captured in [false, true] {
                for buffered in [false, true] {
                    for focused in [false, true] {
                        let expected = match (mapped, captured, buffered, focused) {
                            (_, _, false, _) | (false, false, _, _) => None,
                            (true, _, true, true) => Some(FOCUSED),
                            _ => Some(VISIBLE),
                        };
                        assert_eq!(presentation_weight(mapped, captured, buffered, focused), expected);
                    }
                }
            }
        }
        // A captured hidden window never acquires keyboard-owner weight.
        assert_eq!(presentation_weight(false,true,true,true), Some(VISIBLE));
    }
    #[test]
    fn frozen_raster_retains_only_exact_live_window_capture_without_focus_weight() {
        // Production routing: mapped windows are filtered by desktop_live;
        // only the exact live window cast can add a capture-only entry.
        let mapped=[1,2];
        for (live,capture,expected) in [
            (true,Some(1),vec![(1,FOCUSED),(2,VISIBLE)]),
            (true,Some(3),vec![(1,FOCUSED),(2,VISIBLE),(3,VISIBLE)]),
            (false,None,vec![]),
            (false,Some(1),vec![(1,VISIBLE)]),
            (false,Some(3),vec![(3,VISIBLE)]),
            (true,None,vec![(1,FOCUSED),(2,VISIBLE)]),
        ] {
            let capture=capture.filter(|w|capture_only(mapped.contains(w),live));
            let actual=mapped.into_iter().filter(|_|live).map(|w|(w,true))
                .chain(capture.into_iter().map(|w|(w,false)))
                .filter_map(|(w,mapped)| presentation_weight(mapped,!mapped,true,w==1).map(|weight|(w,weight)))
                .collect::<Vec<_>>();
            assert_eq!(actual,expected);
        }
    }
    #[test]
    fn focused_scope_keeps_max_weight_across_visible_windows() {
        let mut desired = HashMap::new();
        let path = PathBuf::from("/owned.scope");
        merge_weight(&mut desired, "owned.scope", path.clone(), VISIBLE);
        merge_weight(&mut desired, "owned.scope", path.clone(), FOCUSED);
        merge_weight(&mut desired, "owned.scope", path.clone(), VISIBLE);
        assert_eq!(desired.len(), 1);
        assert_eq!(desired["owned.scope"], (path, FOCUSED));
    }
    #[test]
    fn systemd_pidfd_property_uses_fd_array_not_numeric_pids() {
        use zbus::zvariant::{Fd, Value};
        let fd: OwnedFd = tempfile::tempfile().unwrap().into();
        let v = Value::new(vec![Fd::from(fd)]);
        assert_eq!(v.value_signature().to_string(), "ah");
    }
    #[test]
    fn weight_changes_restore_and_respect_external_override() {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"100\n").unwrap();
        let mut inspect = file.try_clone().unwrap();
        {
            let mut weight = Weight { file, last: BASE };
            weight.set(VISIBLE).unwrap();
            assert_eq!(read_weight(&mut inspect).unwrap(), VISIBLE);
            weight.set(FOCUSED).unwrap();
            assert_eq!(read_weight(&mut inspect).unwrap(), FOCUSED);
        }
        assert_eq!(read_weight(&mut inspect).unwrap(), BASE);
        {
            let mut weight = Weight {
                file: inspect.try_clone().unwrap(),
                last: BASE,
            };
            weight.set(FOCUSED).unwrap();
            inspect.seek(SeekFrom::Start(0)).unwrap();
            inspect.write_all(b"300\n").unwrap();
            assert!(weight.set(VISIBLE).is_err());
        }
        assert_eq!(read_weight(&mut inspect).unwrap(), 300);
    }
    #[test]
    fn only_exact_generated_scope_names_and_unified_paths() {
        let unit = "mywm-app-0123456789abcdef0123456789abcdef-4.scope";
        assert!(unit_name(unit));
        for bad in [
            "app-other.scope",
            "mywm-app-aa-1.scope",
            "./mywm-app-aa.scope",
            "mywm-app-0123456789abcdef0123456789abcdef-../4.scope",
        ] {
            assert!(!unit_name(bad));
        }
        let path = scope_path(1000, unit);
        assert_eq!(
            unified_path(&format!("0::{}\n", path.display())),
            Some(path.as_path())
        );
        assert!(unified_path("2:cpu:/foreign\n").is_none());
        assert!(unified_path("0::relative\n").is_none());
    }
}
