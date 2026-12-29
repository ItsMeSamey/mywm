//! Resource and client identity scoped to a single Wayland backend lifetime.
//!
//! Separate wayland-server backend instances may allocate exactly equal
//! ObjectId and ClientId values. A raw ID, even if generation-aware within
//! its own backend, must never authorize an operation across domains.
//! Resource ownership is read from the resource's actual backend client.
use crate::state::ClientState;
use smithay::reexports::wayland_server::{
    backend::{ClientId, ObjectId}, Client, Resource,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(crate) struct DomainId(u64);

impl DomainId {
    /// The existing single display. New domains get never-reused IDs.
    pub(crate) const INITIAL: Self = Self(1);
}

#[derive(Debug)]
pub(crate) struct DomainIds {
    last: u64,
}

impl Default for DomainIds {
    fn default() -> Self { Self { last: DomainId::INITIAL.0 } }
}

impl DomainIds {
    /// Exhaustion fails closed; stale identities must never be recycled.
    pub(crate) fn next(&mut self) -> Option<DomainId> {
        self.last = self.last.checked_add(1)?;
        Some(DomainId(self.last))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct DomainObjectId {
    pub(crate) domain: DomainId,
    pub(crate) object: ObjectId,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct DomainClientId {
    pub(crate) domain: DomainId,
    pub(crate) client: ClientId,
}

pub(crate) fn client_id(client: &Client) -> Option<DomainClientId> {
    let data = client.get_data::<ClientState>()?;
    Some(DomainClientId { domain: data.domain, client: client.id() })
}

/// Never look up a resource's numeric ID on the currently visible display.
pub(crate) fn object_id<R: Resource>(resource: &R) -> Option<DomainObjectId> {
    let client = resource.client()?;
    Some(DomainObjectId { domain: client_id(&client)?.domain, object: resource.id() })
}

pub(crate) use crate::resource_identity::{same_object,ScopedResource};

pub(crate) fn same_client<A: Resource, B: Resource>(a: &A, b: &B) -> bool {
    match (a.client().as_ref().and_then(client_id), b.client().as_ref().and_then(client_id)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Display descriptors remain event-loop owned. The registry contains only
/// handles and their registration tokens, never a thread or renderer.
pub(crate) struct DomainDisplays {
    entries: std::collections::BTreeMap<DomainId, (smithay::reexports::wayland_server::DisplayHandle,
        smithay::reexports::calloop::RegistrationToken)>,
}
impl DomainDisplays {
    pub(crate) fn initial(handle: smithay::reexports::wayland_server::DisplayHandle,
        token: smithay::reexports::calloop::RegistrationToken) -> Self {
        Self { entries: [(DomainId::INITIAL, (handle, token))].into() }
    }
    pub(crate) fn handle(&self, domain: DomainId) -> Option<&smithay::reexports::wayland_server::DisplayHandle> {
        self.entries.get(&domain).map(|(handle, _)| handle)
    }
    pub(crate) fn insert(&mut self, domain: DomainId,
        handle: smithay::reexports::wayland_server::DisplayHandle,
        token: smithay::reexports::calloop::RegistrationToken) -> bool {
        use std::collections::btree_map::Entry;
        match self.entries.entry(domain) {
            Entry::Vacant(e) => { e.insert((handle, token)); true },
            Entry::Occupied(_) => false,
        }
    }
    pub(crate) fn retire(&mut self, domain: DomainId,
        event_loop: &smithay::reexports::calloop::LoopHandle<'static, crate::CalloopData>) -> bool {
        if domain == DomainId::INITIAL { return false; }
        let Some((_, token)) = self.entries.remove(&domain) else { return false; };
        event_loop.remove(token);
        true
    }
    pub(crate) fn flush_domain(&mut self,domain:DomainId){
        if let Some((handle,_))=self.entries.get_mut(&domain){
            if let Err(e)=handle.flush_clients(){eprintln!("Wayland flush {:?}: {e}",domain);}
        }
    }
    pub(crate) fn flush_all(&mut self) {
        for (id, (handle, _)) in &mut self.entries {
            if let Err(e) = handle.flush_clients() { eprintln!("Wayland flush {:?}: {e}", id); }
        }
    }
}

/// Admission index for multiple connections from one verified live process.
/// Numeric PID is only an accelerator; both accepted pidfds must still
/// identify the same living kernel process. Missing identity always creates
/// a fresh independent domain. Explicit launch grouping can be added without
/// exposing guessed app-id/path associations to another client.
#[derive(Default)]
pub(crate) struct DomainAdmission {
    ids:DomainIds,
    peers:std::collections::HashMap<u32,(DomainId,Vec<std::sync::Weak<crate::foreground_qos::Peer>>)>,
}
impl DomainAdmission {
    pub(crate) fn existing(&self,peer:Option<&std::sync::Arc<crate::foreground_qos::Peer>>)->Option<DomainId>{
        let peer=peer?;let pid=peer.pid_if_alive()?;
        let (id,owners)=self.peers.get(&pid)?;
        owners.iter().filter_map(std::sync::Weak::upgrade).any(|old|old.same_live_process(peer)).then_some(*id)
    }
    /// Reserve a never-reused ID; publish the process grouping only after all
    /// backend globals, seats and event-loop registration have succeeded.
    pub(crate) fn allocate(&mut self)->Option<DomainId>{self.ids.next()}
    pub(crate) fn commit(&mut self,id:DomainId,peer:Option<&std::sync::Arc<crate::foreground_qos::Peer>>){
        if let Some((pid,peer))=peer.and_then(|p|p.pid_if_alive().map(|pid|(pid,p))){
            let entry=self.peers.entry(pid).or_insert_with(||(id,Vec::new()));
            if entry.0!=id { *entry=(id,Vec::new()); }
            entry.1.retain(|p|p.strong_count()!=0);
            entry.1.push(std::sync::Arc::downgrade(peer));
        }
    }
    pub(crate) fn retire(&mut self,id:DomainId){self.peers.retain(|_,(domain,_)|*domain!=id);}
}

/// Disconnect and its exact GPU fence registrations travel together on one
/// event-loop channel. The receiver removes all fences before considering
/// last-client retirement, rather than racing a second cancellation queue.
pub(crate) struct DomainDisconnect {
    pub(crate) owner:DomainClientId,
    pub(crate) fences:Vec<(u64,smithay::reexports::calloop::RegistrationToken)>,
}

/// Actual admitted connections per domain. A delayed or duplicate backend
/// disconnect can retire only the exact original client and never a domain
/// with another live connection. IDs are never reused across lifetimes.
#[derive(Default)]
pub(crate) struct DomainClients {
    active:std::collections::BTreeMap<DomainId,std::collections::HashSet<ClientId>>,
    retiring:std::collections::BTreeSet<DomainId>,
}
impl DomainClients {
    pub(crate) fn connected(&mut self,id:DomainClientId)->bool{
        if id.domain==DomainId::INITIAL||self.retiring.contains(&id.domain){return false;}
        self.active.entry(id.domain).or_default().insert(id.client)
    }
    /// True only on the last actual connection's first disconnect receipt.
    pub(crate) fn disconnected(&mut self,id:&DomainClientId)->bool{
        let Some(clients)=self.active.get_mut(&id.domain) else{return false;};
        if !clients.remove(&id.client)||!clients.is_empty(){return false;}
        self.active.remove(&id.domain);self.retiring.insert(id.domain);true
    }
    pub(crate) fn is_retiring(&self,id:DomainId)->bool{self.retiring.contains(&id)}
    pub(crate) fn complete_retirement(&mut self,id:DomainId)->bool{self.retiring.remove(&id)}
    pub(crate) fn retiring(&self)->impl Iterator<Item=DomainId>+'_ {self.retiring.iter().copied()}
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::{calloop::channel, wayland_server::Display};
    use std::{os::unix::net::UnixStream, sync::Arc};

    #[test]
    fn domain_allocator_never_reuses_or_wraps() {
        let mut ids = DomainIds::default();
        let a = ids.next().unwrap();
        let b = ids.next().unwrap();
        assert_ne!(a, DomainId::INITIAL);
        assert!(b > a);
        let mut exhausted = DomainIds { last: u64::MAX };
        assert!(exhausted.next().is_none());
        assert!(exhausted.next().is_none());
    }

    #[test]
    fn independent_real_backend_client_ids_are_qualified() {
        let (tx, _rx) = channel::channel();
        let tx = Arc::new(tx);
        let a = Display::<()>::new().unwrap();
        let b = Display::<()>::new().unwrap();
        let mut ids = DomainIds::default();
        let other = ids.next().unwrap();
        let (sa, _pa) = UnixStream::pair().unwrap();
        let (sb, _pb) = UnixStream::pair().unwrap();
        let ca = a.handle().insert_client(sa, Arc::new(ClientState::new_for_domain(
            DomainId::INITIAL, tx.clone()))).unwrap();
        let cb = b.handle().insert_client(sb, Arc::new(ClientState::new_for_domain(
            other, tx))).unwrap();
        // The backend-local first connection IDs can be equal.
        assert_eq!(ca.id(), cb.id());
        assert_ne!(client_id(&ca), client_id(&cb));
        assert_eq!(client_id(&ca).unwrap().domain, DomainId::INITIAL);
        assert_eq!(client_id(&cb).unwrap().domain, other);
    }

    #[test]
    fn actual_disconnect_receipts_are_scoped_and_last_connection_only() {
        let (tx,_rx)=channel::channel();let tx=Arc::new(tx);
        let a=Display::<()>::new().unwrap();let b=Display::<()>::new().unwrap();
        let mut ids=DomainIds::default();let da=ids.next().unwrap();let db=ids.next().unwrap();
        let connect=|d:&Display<()>,domain|{
            let (server,peer)=UnixStream::pair().unwrap();
            (d.handle().insert_client(server,Arc::new(ClientState::new_for_domain(domain,tx.clone()))).unwrap(),peer)
        };
        let (a1,_p1)=connect(&a,da);let (a2,_p2)=connect(&a,da);let (b1,_p3)=connect(&b,db);
        assert_eq!(a1.id(),b1.id());
        let a1=client_id(&a1).unwrap();let a2=client_id(&a2).unwrap();let b1=client_id(&b1).unwrap();
        let mut clients=DomainClients::default();
        assert!(clients.connected(a1.clone()));assert!(clients.connected(a2.clone()));assert!(clients.connected(b1.clone()));
        assert!(!clients.disconnected(&a1));assert!(!clients.disconnected(&a1));assert!(!clients.is_retiring(da));
        assert!(clients.disconnected(&a2));assert!(clients.is_retiring(da));assert!(!clients.is_retiring(db));
        assert!(!clients.connected(a1.clone()));assert!(clients.complete_retirement(da));
        assert!(clients.disconnected(&b1));assert_eq!(clients.retiring().collect::<Vec<_>>(),[db]);
    }

    #[test]
    fn admission_groups_only_kernel_pinned_same_process_and_keeps_live_anchor() {
        use crate::foreground_qos::Peer;
        let (a,_)=UnixStream::pair().unwrap();let (b,_)=UnixStream::pair().unwrap();let (c,_)=UnixStream::pair().unwrap();
        let mut admission=DomainAdmission::default();
        assert!(admission.existing(None).is_none());
        let Some(a)=Peer::from_socket(&a) else {return;};
        let b=Peer::from_socket(&b).unwrap();let c=Peer::from_socket(&c).unwrap();
        let id=admission.allocate().unwrap();admission.commit(id,Some(&a));
        assert_eq!(admission.existing(Some(&b)),Some(id));admission.commit(id,Some(&b));
        drop(a);assert_eq!(admission.existing(Some(&c)),Some(id));
        admission.retire(id);assert!(admission.existing(Some(&c)).is_none());
        assert_ne!(admission.allocate(),Some(id));
    }

    #[test]
    fn unowned_client_has_no_domain_capability() {
        let display = Display::<()>::new().unwrap();
        let (server, _peer) = UnixStream::pair().unwrap();
        let client = display.handle().insert_client(server, Arc::new(())).unwrap();
        assert!(client_id(&client).is_none());
    }
}
