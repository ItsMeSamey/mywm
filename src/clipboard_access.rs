//! Revocable, focused-terminal-pane data-control authority.
//! No clipboard bytes, process arguments or environment are inspected.
use crate::{foreground_qos::Peer, state::ClientState, MyWm};
use smithay::reexports::{
    calloop::{generic::Generic, Interest, Mode, PostAction, RegistrationToken},
    wayland_server::{Client, Resource},
};
use std::{
    fs,
    io::{self, Read},
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd},
        unix::{fs::MetadataExt, net::UnixStream},
    },
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProcStat {
    pid: u32,
    parent: u32,
    group: i32,
    session: i32,
    tty: i32,
    foreground: i32,
    start: u64,
}
fn parse_stat(pid: u32, line: &str) -> Option<ProcStat> {
    // comm may contain spaces/parentheses; only numeric kernel fields are used.
    let body = line.rsplit_once(')')?.1;
    let mut fields = body.split_whitespace();
    let _state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    let session = fields.next()?.parse().ok()?;
    let tty = fields.next()?.parse().ok()?;
    let foreground = fields.next()?.parse().ok()?;
    let start = fields.nth(13)?.parse().ok()?; // field 22 after field 8
    Some(ProcStat {
        pid,
        parent,
        group,
        session,
        tty,
        foreground,
        start,
    })
}
fn process(pid: u32) -> Option<ProcStat> {
    if pid == 0 {
        return None;
    }
    let path = format!("/proc/{pid}");
    if fs::metadata(&path).ok()?.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let mut line = String::new();
    fs::File::open(format!("{path}/stat"))
        .ok()?
        .take(4096)
        .read_to_string(&mut line)
        .ok()?;
    parse_stat(pid, &line)
}
fn live(peer: &Peer) -> Option<ProcStat> {
    let pid = peer.pid_if_alive()?;
    let stat = process(pid)?;
    (peer.pid_if_alive() == Some(pid)).then_some(stat)
}
fn descendant(mut child: ProcStat, ancestor: &ProcStat) -> bool {
    for _ in 0..64 {
        if child.pid == ancestor.pid {
            return child.start == ancestor.start;
        }
        if child.parent == 0 || child.parent == child.pid {
            return false;
        }
        let Some(parent) = process(child.parent) else {
            return false;
        };
        if parent.start > child.start {
            return false;
        }
        child = parent;
    }
    false
}
/// A clipboard helper launched by a foreground TUI may be its own
/// session leader (e.g. Neovim's libuv process spawn). It has no controlling
/// tty itself, so the exact immediate live foreground parent delegates the
/// capability. No daemon/reparented or same-session background job inherits it.
fn foreground_in_pane(stat: &ProcStat, shell: &ProcStat) -> bool {
    stat.tty != 0 && stat.tty == shell.tty && stat.session == shell.session
        && stat.group > 0 && stat.group == stat.foreground && descendant(stat.clone(), shell)
}
fn detached_session_leader(stat: &ProcStat) -> bool {
    stat.tty == 0 && stat.foreground == -1 && stat.group > 0
        && stat.group as u32 == stat.pid && stat.session == stat.group
}
#[derive(Clone)]
pub(crate) struct DetachedClipboardParent {
    peer: Arc<Peer>,
    stat: ProcStat,
}
fn delegated_foreground_parent(client: &ClientState, child: &ProcStat, shell: &ProcStat) -> Option<DetachedClipboardParent> {
    if !detached_session_leader(child) || child.parent == 0 || child.parent == child.pid {
        return None;
    }
    if let Some(parent) = client.clipboard_detached_parent.get() {
        // Never rebind a detached client's authority to a different parent,
        // even if the new parent is itself a foreground subreaper.
        if child.parent != parent.stat.pid { return None; }
        let stat=live(&parent.peer)?;
        if stat.start != parent.stat.start || stat.session != parent.stat.session
            || stat.tty != parent.stat.tty || stat.group != parent.stat.group
            || !foreground_in_pane(&stat,shell) { return None; }
        return Some(parent.clone());
    }
    let before = process(child.parent)?;
    // Pin before using this parent as an authority; never let PID reuse or
    // a detached process with a detached/reparented parent satisfy the grant.
    let peer = Peer::pin_pid(before.pid)?;
    let stat = live(&peer)?;
    if before.start != stat.start || stat.start > child.start || !foreground_in_pane(&stat, shell) {
        return None;
    }
    let parent=DetachedClipboardParent{peer,stat};
    if client.clipboard_detached_parent.set(parent.clone()).is_err(){return None;}
    Some(parent)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExeIdentity {
    device: u64,
    inode: u64,
}
impl ExeIdentity {
    fn root_owned(meta: &fs::Metadata) -> Option<Self> {
        (meta.is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0).then_some(Self {
            device: meta.dev(),
            inode: meta.ino(),
        })
    }
}
fn running_executable(peer: &Peer, pid: u32) -> Option<ExeIdentity> {
    if peer.pid_if_alive() != Some(pid) {
        return None;
    }
    let meta = fs::metadata(format!("/proc/{pid}/exe")).ok()?;
    let exe = ExeIdentity::root_owned(&meta)?;
    (peer.pid_if_alive() == Some(pid)).then_some(exe)
}
fn authenticated_client(client: &Client) -> Option<(Arc<Peer>, ProcStat, ExeIdentity)> {
    let state = client.get_data::<ClientState>()?;
    let peer = state.qos_peer.as_ref()?;
    let stat = live(peer)?;
    let exe = running_executable(peer, stat.pid)?;
    // First verification must match the installed root-owned executable.
    // Thereafter this exact Wayland client retains only its authenticated
    // executable identity (not clipboard authority). Package replacement
    // cannot invalidate old running inode; in-place exec cannot gain trust.
    if let Some(verified) = state.clipboard_terminal_exe.get() {
        if *verified != exe {
            return None;
        }
    } else {
        let installed = ExeIdentity::root_owned(&fs::metadata("/usr/bin/myterm").ok()?)?;
        if exe != installed {
            return None;
        }
        let _ = state.clipboard_terminal_exe.set(exe);
        if state.clipboard_terminal_exe.get() != Some(&exe) {
            return None;
        }
    }
    Some((peer.clone(), stat, exe))
}
#[derive(Clone)]
pub(crate) struct Lease(Arc<UnixStream>);
impl Lease {
    pub(crate) fn new(stream: UnixStream) -> Self {
        Self(Arc::new(stream))
    }
    fn alive(&self) -> bool {
        let mut byte = 0u8;
        // No blocking or consumption; a closed lease or extra unsolicited
        // bytes are invalid. The client shuts down old socket synchronously.
        let n = unsafe {
            libc::recv(
                self.0.as_raw_fd(),
                (&mut byte as *mut u8).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        n < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EAGAIN)
    }
}
impl AsFd for Lease {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
struct Focus {
    peer: Arc<Peer>,
    stat: ProcStat,
    exe: ExeIdentity,
    last_seq: u64,
}
#[derive(Clone)]
struct Pane {
    shell: Arc<Peer>,
    stat: ProcStat,
    lease: Lease,
}
struct State {
    focus: Option<Focus>,
    gui: Option<(Arc<Peer>, ProcStat)>,
    pane: Option<Pane>,
    epoch: u64,
}
#[derive(Clone)]
pub(crate) struct Gate(Arc<Mutex<State>>);
impl Gate {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            focus: None,
            gui: None,
            pane: None,
            epoch: 1,
        })))
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn focus(&self, authenticated: Option<(Arc<Peer>, ProcStat, ExeIdentity)>) -> bool {
        let mut s = self.lock();
        // Callers have already checked the live executable and pidfd on
        // this focus transition. Keep the active pane only for exact same
        // verified Wayland client instance.
        if s.focus
            .as_ref()
            .zip(authenticated.as_ref())
            .is_some_and(|(old, (peer, stat, exe))| {
                Arc::ptr_eq(&old.peer, peer) && old.stat.start == stat.start && old.exe == *exe
            })
            || (s.focus.is_none() && authenticated.is_none())
        {
            return false;
        }
        s.focus = authenticated.map(|(peer, stat, exe)| Focus {
            peer,
            stat,
            exe,
            last_seq: 0,
        });
        s.pane = None;
        s.epoch = s.epoch.wrapping_add(1);
        true
    }
    fn gui_focus(&self, next: Option<(Arc<Peer>, ProcStat)>) -> bool {
        let mut s = self.lock();
        let same = s.gui.as_ref().zip(next.as_ref()).is_some_and(|((old, a), (new, b))| {
            Arc::ptr_eq(old,new) && a.pid == b.pid && a.start == b.start
        }) || (s.gui.is_none() && next.is_none());
        if same { return false; }
        s.gui = next;
        s.epoch = s.epoch.wrapping_add(1);
        true
    }
    fn accept(
        &self,
        peer: &Arc<Peer>,
        seq: u64,
        shell_pid: u32,
        lease: Lease,
    ) -> Result<u64, String> {
        if seq == 0 || shell_pid == 0 || !lease.alive() {
            return Err("invalid or closed clipboard pane lease".into());
        }
        let actual = live(peer).ok_or("untrusted terminal")?;
        let exe = running_executable(peer, actual.pid).ok_or("untrusted terminal executable")?;
        let mut s = self.lock();
        let focus = s.focus.as_mut().ok_or("no focused terminal")?;
        if focus.stat.pid != actual.pid
            || focus.stat.start != actual.start
            || focus.exe != exe
            || focus.peer.pid_if_alive() != Some(actual.pid)
            || seq <= focus.last_seq
        {
            return Err("stale or unfocused clipboard pane lease".into());
        }
        // Pin the root process only after the authenticated terminal request,
        // then check the exact identity around the ancestry walk.
        let shell_before = process(shell_pid).ok_or("pane root gone")?;
        if shell_before.pid == actual.pid
            || shell_before.tty == 0
            || !descendant(shell_before.clone(), &actual)
        {
            return Err("pane root is not an owned controlling terminal".into());
        }
        let shell = Peer::pin_pid(shell_pid).ok_or("cannot pin pane root")?;
        let stat = live(&shell).ok_or("pane root gone")?;
        if stat.start != shell_before.start
            || stat.tty != shell_before.tty
            || peer.pid_if_alive() != Some(actual.pid)
            || !lease.alive()
        {
            return Err("pane identity changed".into());
        }
        focus.last_seq = seq;
        s.epoch = s.epoch.wrapping_add(1);
        s.pane = Some(Pane { shell, stat, lease });
        Ok(s.epoch)
    }
    fn revoke(&self, epoch: u64) -> bool {
        let mut s = self.lock();
        if s.epoch != epoch || s.pane.is_none() {
            return false;
        }
        s.pane = None;
        s.epoch = s.epoch.wrapping_add(1);
        true
    }
    pub(crate) fn access(&self, client: &Client) -> Option<smithay::wayland::selection::ScopedAccessEpoch> {
        use smithay::wayland::selection::ScopedAccessEpoch;
        let peer = client.get_data::<ClientState>()?.qos_peer.as_ref()?;
        let gui = {
            let s = self.lock();
            s.gui.as_ref().map(|(owner, stat)| (owner.clone(),stat.clone(),s.epoch))
        };
        if let Some((owner, stat, epoch)) = gui {
            // Same live kernel process, not app-id, executable, or descendants.
            let requester = live(peer)?;
            if requester.pid != stat.pid || requester.start != stat.start || owner.pid_if_alive() != Some(stat.pid) {
                return None;
            }
            let s = self.lock();
            return (s.epoch == epoch && s.gui.as_ref().is_some_and(|(current, _)| Arc::ptr_eq(current,&owner)))
                .then_some(ScopedAccessEpoch::Gui(epoch));
        }
        self.terminal_access(client).map(ScopedAccessEpoch::Terminal)
    }
    fn terminal_access(&self, client: &Client) -> Option<u64> {
        let client=client.get_data::<ClientState>()?;
        let peer = client.qos_peer.as_ref()?;
        // Only a currently leased focused terminal instance. No lookup of
        // every process or polling; checks occur solely on protocol access.
        let (epoch, pane, terminal, terminal_stat, terminal_exe) = {
            let s = self.lock();
            let focus = s.focus.as_ref()?;
            (
                s.epoch,
                s.pane.as_ref()?.clone(),
                focus.peer.clone(),
                focus.stat.clone(),
                focus.exe,
            )
        };
        if !pane.lease.alive() {
            return None;
        }
        let shell = live(&pane.shell)?;
        let child = live(peer)?;
        if shell.start != pane.stat.start
            || shell.tty != pane.stat.tty
            || shell.session != pane.stat.session
            || !descendant(shell.clone(), &terminal_stat)
            || peer.pid_if_alive() != Some(child.pid)
            || pane.shell.pid_if_alive() != Some(shell.pid)
            || running_executable(&terminal, terminal_stat.pid) != Some(terminal_exe)
            || !pane.lease.alive()
        {
            return None;
        }
        let delegated = if foreground_in_pane(&child, &shell) { None }
            else { Some(delegated_foreground_parent(client,&child, &shell)?) };
        // Recheck the requesting pidfd, process identity, and foreground
        // authority after ancestry walks. A detached child never inherits a
        // lease from a parent that exited, changed tty/group or lost focus.
        let current = live(peer)?;
        if current.start != child.start
            || current.parent != child.parent
            || current.tty != child.tty
            || current.session != child.session
            || current.group != child.group
        {
            return None;
        }
        if let Some(DetachedClipboardParent{peer:parent_peer,stat:parent}) = delegated {
            if !detached_session_leader(&current) || current.parent != parent.pid { return None; }
            let now=live(&parent_peer)?;
            if now.start != parent.start || now.parent != parent.parent
                || now.tty != parent.tty || now.session != parent.session || now.group != parent.group
                || now.group != now.foreground || !foreground_in_pane(&now,&shell)
                || peer.pid_if_alive()!=Some(current.pid) || parent_peer.pid_if_alive()!=Some(now.pid)
            { return None; }
        } else if current.foreground != current.group { return None; }
        (self.lock().epoch == epoch && pane.lease.alive()).then_some(epoch)
    }
}
impl MyWm {
    fn finish_clipboard_lease(&mut self) {
        if let Some(token) = self.clipboard_lease_token.take() {
            self.loop_handle.remove(token);
        }
        self.revoke_domain_scoped_devices();
        smithay::wayland::selection::revoke_scoped_data_control(&self.seat);
    }
    pub(crate) fn clipboard_focus(&mut self, client: Option<&Client>) {
        let authenticated = client.and_then(authenticated_client);
        let gui = if authenticated.is_none() {
            client.and_then(|client| {
                let peer = client.get_data::<ClientState>()?.qos_peer.as_ref()?.clone();
                let stat = live(&peer)?;
                Some((peer,stat))
            })
        } else { None };
        let terminal_changed = self.clipboard_access.focus(authenticated);
        let gui_changed = self.clipboard_access.gui_focus(gui);
        if terminal_changed || gui_changed {
            self.finish_clipboard_lease();
        }
    }
    pub(crate) fn clipboard_pane(
        &mut self,
        peer: Arc<Peer>,
        seq: u64,
        shell_pid: u32,
        lease: Lease,
    ) -> Result<(), String> {
        if self.locked {
            return Err("locked".into());
        }
        // The control socket is not an authorization by itself. Compare
        // kernel peer to the focused client again at dispatch time.
        let current = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|s| s.client())
            .and_then(|c| c.get_data::<ClientState>().and_then(|d| d.qos_peer.clone()))
            .ok_or("no focused terminal")?;
        if current.pid_if_alive() != peer.pid_if_alive() || peer.pid_if_alive().is_none() {
            return Err("unfocused clipboard pane".into());
        }
        let epoch = self
            .clipboard_access
            .accept(&peer, seq, shell_pid, lease.clone())?;
        self.finish_clipboard_lease();
        let token: RegistrationToken = self
            .loop_handle
            .insert_source(
                Generic::new(lease, Interest::READ, Mode::Level),
                move |_, _, data| {
                    if data.state.clipboard_access.revoke(epoch) {
                        data.state.clipboard_lease_token = None;
                        smithay::wayland::selection::revoke_scoped_data_control(&data.state.seat);
                    }
                    Ok(PostAction::Remove)
                },
            )
            .map_err(|e| {
                self.clipboard_access.revoke(epoch);
                smithay::wayland::selection::revoke_scoped_data_control(&self.seat);
                e.error.to_string()
            })?;
        self.clipboard_lease_token = Some(token);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_lease_hup_cannot_revoke_new_generation() {
        let gate = Gate::new();
        let peer = Peer::pin_pid(std::process::id()).expect("test pidfd");
        let stat = live(&peer).expect("test identity");
        let (server, client) = UnixStream::pair().unwrap();
        let old = Lease::new(server);
        {
            let mut state = gate.lock();
            state.focus = Some(Focus {
                peer: peer.clone(),
                stat: stat.clone(),
                exe: ExeIdentity {
                    device: 0,
                    inode: 0,
                },
                last_seq: 1,
            });
            state.pane = Some(Pane {
                shell: peer.clone(),
                stat: stat.clone(),
                lease: old.clone(),
            });
            state.epoch = 7;
        }
        client.shutdown(std::net::Shutdown::Both).unwrap();
        assert!(!old.alive());
        let (server, _client) = UnixStream::pair().unwrap();
        {
            let mut state = gate.lock();
            state.pane = Some(Pane {
                shell: peer,
                stat,
                lease: Lease::new(server),
            });
            state.epoch = 8;
        }
        assert!(!gate.revoke(7));
        assert!(gate.lock().pane.is_some());
        assert!(gate.revoke(8));
        assert!(gate.lock().pane.is_none());
        assert!(!gate.revoke(8));
        assert!(gate.focus(None));
        assert!(gate.lock().focus.is_none());
    }
    #[test]
    fn proc_identity_parser_and_synchronous_lease_close() {
        // Fields 3..22, including a name with a right parenthesis.
        let s = parse_stat(
            42,
            "42 (odd ) name) S 1 42 42 34818 42 0 0 0 0 0 0 0 0 0 0 0 0 0 1234",
        )
        .unwrap();
        assert_eq!(
            (s.pid, s.parent, s.group, s.session, s.tty, s.foreground, s.start),
            (42, 1, 42, 42, 34818, 42, 1234)
        );
        let (server, client) = UnixStream::pair().unwrap();
        let lease = Lease::new(server);
        assert!(lease.alive());
        client.shutdown(std::net::Shutdown::Both).unwrap();
        assert!(!lease.alive());
        let (server, mut client) = UnixStream::pair().unwrap();
        let lease = Lease::new(server);
        use std::io::Write;
        client.write_all(b"extra").unwrap();
        assert!(!lease.alive());
    }
}
