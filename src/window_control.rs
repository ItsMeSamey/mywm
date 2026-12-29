//! Narrow local window management. A Wayland app-id is a label, not proof
//! of process ownership. Use only the pidfd pinned at actual client admission,
//! and an opaque window id scoped to one compositor invocation.
use crate::{foreground_qos::Peer, state::ClientState, MyWm};
use serde_json::{json, Value};
use smithay::{
    desktop::Window,
    reexports::wayland_server::Resource,
    wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData},
};
use std::{os::unix::net::UnixStream, path::Path, sync::Arc, time::{Duration, Instant}};

const REQUEST_LIFETIME: Duration = Duration::from_secs(3);
const MAX_LABEL: usize = 1024;
const MAX_PATH: usize = 4096;

pub(crate) fn generation() -> Option<String> {
    let mut bytes = [0u8; 16];
    if unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), libc::GRND_NONBLOCK) }
        != bytes.len() as isize { return None; }
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) struct RequestAuth {
    caller: Arc<Peer>,
    deadline: Instant,
}
impl RequestAuth {
    pub(crate) fn admit(stream: &UnixStream) -> Option<Self> {
        // Peer validates SO_PEERCRED same uid and SO_PEERPIDFD, never a
        // caller-supplied numeric PID or app label.
        let caller = Peer::from_socket(stream)?;
        caller.pid_if_alive()?;
        Some(Self { caller, deadline: Instant::now() + REQUEST_LIFETIME })
    }
    fn current(&self) -> bool {
        Instant::now() < self.deadline && self.caller.pid_if_alive().is_some()
    }
}

pub(crate) fn is_action(v: &Value) -> bool {
    matches!(v["action"].as_str(), Some("window_identity" | "close_verified"))
}

fn valid_label(label: &str) -> bool {
    label.len() <= MAX_LABEL && !label.chars().any(char::is_control)
}
fn valid_generation(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, PartialEq, Eq)]
struct Selector<'a> {
    pid: u32,
    // None means don't filter the label; Some(None) means exactly no label.
    label: Option<Option<&'a str>>,
    expected_exe: Option<&'a str>,
}

impl<'a> Selector<'a> {
    fn parse(v: &'a Value, close: bool) -> Result<Self, String> {
        let obj = v.as_object().ok_or("invalid window management request")?;
        let allowed = |k: &str| match k {
            "action" | "pid" | "app_id" | "expected_exe" => true,
            "generation" | "id" | "mapping_epoch" => close,
            _ => false,
        };
        if !obj.keys().all(|k| allowed(k)) { return Err("unexpected window management field".into()); }
        let pid = v["pid"].as_u64().and_then(|n| u32::try_from(n).ok())
            .filter(|&pid| pid > 0).ok_or("invalid target pid")?;
        let label = match v.get("app_id") {
            None if !close => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(label)) if valid_label(label) => Some(Some(label.as_str())),
            _ => return Err("invalid or missing app_id label".into()),
        };
        let expected_exe = match v.get("expected_exe") {
            None => None,
            Some(Value::String(exe)) if exe.len() <= MAX_PATH && Path::new(exe).is_absolute()
                && !exe.chars().any(char::is_control) && !exe.ends_with(" (deleted)") => Some(exe.as_str()),
            _ => return Err("invalid expected executable".into()),
        };
        Ok(Self { pid, label, expected_exe })
    }
    fn matches_label(&self, label: Option<&str>) -> bool {
        self.label.is_none_or(|expected| expected == label)
    }
}

fn exact_close_id(v: &Value, generation: &str) -> Result<u64, String> {
    if !valid_generation(generation) || v["generation"].as_str() != Some(generation) {
        return Err("window management generation changed".into());
    }
    v["id"].as_u64().filter(|id| *id > 0).ok_or_else(|| "invalid exact window id".into())
}

// A retained role may unmap and remap with the same legacy IPC id. Only
// management lookups allocate this tiny state, invalidated on a real null
// root commit, never on an ordinary workspace hide or render frame.
struct MappingEpoch(std::cell::Cell<u64>);
fn published_mapping_epoch(window: &Window) -> Option<u64> {
    window.user_data().get::<MappingEpoch>().map(|epoch| epoch.0.get())
}
// Called only after a complete successful lookup preflight, never by close.
fn publish_mapping_epoch(window: &Window) -> u64 {
    let data=window.user_data();
    data.insert_if_missing(|| MappingEpoch(std::cell::Cell::new(1)));
    data.get::<MappingEpoch>().expect("published window mapping epoch").0.get()
}
pub(crate) fn retire_mapping(window: &Window) {
    if let Some(epoch)=window.user_data().get::<MappingEpoch>() {
        epoch.0.set(epoch.0.get().saturating_add(1));
    }
}
fn check_mapping_epoch(v: &Value, epoch: Option<u64>) -> Result<(), String> {
    let epoch=epoch.ok_or("original mapping receipt unavailable")?;
    if v["mapping_epoch"].as_u64()!=Some(epoch) || epoch==u64::MAX {
        return Err("original mapping retired".into());
    }
    Ok(())
}

struct Matched {
    peer: Arc<Peer>,
    pid: u32,
    label: Option<String>,
    executable_verified: bool,
}

fn verify_executable(peer: &Peer, pid: u32, expected: Option<&str>) -> Result<bool, String> {
    if peer.pid_if_alive() != Some(pid) { return Err("target process retired".into()); }
    if let Some(expected) = expected {
        // Don't return actual paths or read process contents. If /proc is
        // inaccessible, deleted, or mismatched, strict matching fails closed.
        let actual = std::fs::read_link(format!("/proc/{pid}/exe"))
            .map_err(|_| "target executable not verified")?;
        if actual.as_os_str() != Path::new(expected).as_os_str() {
            return Err("target executable not verified".into());
        }
    }
    if peer.pid_if_alive() != Some(pid) { return Err("target process retired".into()); }
    Ok(expected.is_some())
}

fn matching(w: &Window, selector: &Selector<'_>) -> Result<Option<Matched>, String> {
    if !crate::transient::client_mapped(w) { return Ok(None); }
    let Some(toplevel) = w.toplevel().filter(|t| t.alive()) else { return Ok(None); };
    let surface = toplevel.wl_surface();
    let Some(peer) = surface.client().and_then(|client|
        client.get_data::<ClientState>().and_then(|data| data.qos_peer.clone())) else { return Ok(None); };
    if peer.pid_if_alive() != Some(selector.pid) { return Ok(None); }
    let label = with_states(surface, |states| {
        let metadata = states.data_map.get::<XdgToplevelSurfaceData>()?;
        let metadata = metadata.lock().ok()?;
        Some(metadata.app_id.clone())
    }).ok_or("target app_id unavailable")?;
    if label.as_deref().is_some_and(|s| !valid_label(s)) { return Err("target app_id invalid".into()); }
    if !selector.matches_label(label.as_deref()) { return Ok(None); }
    let executable_verified = verify_executable(&peer, selector.pid, selector.expected_exe)?;
    Ok(Some(Matched { peer, pid: selector.pid, label, executable_verified }))
}

pub(crate) fn dispatch(s: &MyWm, v: &Value, auth: Option<&RequestAuth>, generation: Option<&str>) -> Result<Value, String> {
    // The ordinary IPC dispatcher and input_sequence never call this
    // function; only the authenticated original socket's event is eligible.
    let auth = auth.filter(|a| a.current()).ok_or("window management caller retired")?;
    if s.locked { return Err("session locked".into()); }
    let generation = generation.filter(|g| valid_generation(g)).ok_or("window management unavailable")?;
    match v["action"].as_str() {
        Some("window_identity") => {
            let selector = Selector::parse(v, false)?;
            // Preflight the entire filtered set before publishing any
            // mapping receipt. An error or expired caller allocates none.
            let mut matched = Vec::new();
            for (window, id) in &s.ipc_ids {
                if !s.window_order.contains(window) { continue; }
                if let Some(owner) = matching(window, &selector)? {
                    if matched.len()>=256 { return Err("too many exact process windows".into()); }
                    if published_mapping_epoch(window)==Some(u64::MAX) { return Err("mapping epoch exhausted".into()); }
                    matched.push((window,id,owner));
                }
            }
            if !auth.current() || s.locked { return Err("window management caller retired".into()); }
            if matched.iter().any(|(_,_,owner)| owner.peer.pid_if_alive()!=Some(owner.pid)) {
                return Err("target process retired".into());
            }
            // Same event thread, no intervening Wayland dispatch. Publish
            // only now; close can never initialise or revive this epoch.
            let rows: Vec<_>=matched.into_iter().map(|(window,id,owner)|
                json!({"id":id,"mapping_epoch":publish_mapping_epoch(window),"pid":owner.pid,
                    "app_id":owner.label,"executable_verified":owner.executable_verified})).collect();
            // Never auto-select an ambiguous PID, return filtered IDs only.
            Ok(json!({"generation":generation,"windows":rows}))
        }
        Some("close_verified") => {
            let selector = Selector::parse(v, true)?;
            let id = exact_close_id(v, generation)?;
            let window = s.ipc_ids.iter()
                .find(|(w, n)| *n == id && s.window_order.contains(w))
                .map(|(w, _)| w).ok_or("unknown exact window")?;
            let owner = matching(window, &selector)?.ok_or("original window identity changed")?;
            check_mapping_epoch(v,published_mapping_epoch(window))?;
            // Same event thread, exact still mapped role and current process;
            // do not retarget an adjacent window or a restarted compositor.
            if !auth.current() || s.locked || !crate::transient::client_mapped(window) {
                return Err("window management no longer current".into());
            }
            verify_executable(&owner.peer, owner.pid, selector.expected_exe)?;
            if !auth.current() { return Err("window management caller retired".into()); }
            let toplevel = window.toplevel().filter(|t| t.alive()).ok_or("original toplevel retired")?;
            // The app decides whether and when to close (including pending
            // operation prompts). No focus, input, kill, unmap, or completion.
            toplevel.send_close();
            Ok(json!({"requested":true,"id":id,"generation":generation}))
        }
        _ => Err("unsupported window management action".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_same_uid_socket_peer_and_deadline_if_supported() {
        let (socket, _peer)=UnixStream::pair().unwrap();
        // Older kernels without SO_PEERPIDFD intentionally cannot use
        // management. On supported kernels check the genuine sender.
        let Some(mut auth)=RequestAuth::admit(&socket) else { return; };
        assert_eq!(auth.caller.pid_if_alive(),Some(std::process::id()));
        assert!(auth.current());
        auth.deadline=Instant::now();
        assert!(!auth.current());
    }

    #[test]
    fn lookup_is_strict_filtered_and_close_needs_id_generation_exact_label() {
        let any = json!({"action":"window_identity","pid":7});
        let selector = Selector::parse(&any,false).unwrap();
        assert!(selector.matches_label(Some("app")));
        let label = json!({"action":"window_identity","pid":7,"app_id":"app"});
        assert!(!Selector::parse(&label,false).unwrap().matches_label(Some("other")));
        assert!(Selector::parse(&label,true).is_ok());
        let none = json!({"action":"close_verified","pid":7,"id":1,"mapping_epoch":2,"generation":"0123456789abcdef0123456789abcdef","app_id":null});
        assert!(Selector::parse(&none,true).unwrap().matches_label(None));
        assert!(!Selector::parse(&none,true).unwrap().matches_label(Some("app")));
        assert_eq!(exact_close_id(&none,"0123456789abcdef0123456789abcdef").unwrap(),1);
        assert!(exact_close_id(&none,"1123456789abcdef0123456789abcdef").is_err());
        assert!(check_mapping_epoch(&none,Some(2)).is_ok());
        assert!(check_mapping_epoch(&none,Some(3)).is_err());
        assert!(check_mapping_epoch(&any,Some(2)).is_err());
        assert!(check_mapping_epoch(&none,None).is_err());
        assert!(Selector::parse(&any,true).is_err());
        assert!(exact_close_id(&any,"0123456789abcdef0123456789abcdef").is_err());
        for bad in [json!({"pid":0}), json!({"pid":-1}), json!({"pid":7,"title":"secret"}),
            json!({"pid":7,"app_id":"a\n"}),json!({"pid":7,"expected_exe":"relative"}),
            json!({"pid":7,"expected_exe":"/bin/foo (deleted)"})] {
            assert!(Selector::parse(&bad,false).is_err());
        }
    }
}
