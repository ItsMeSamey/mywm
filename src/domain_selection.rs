//! The independent display's logical selection is not the physical desktop
//! selection. Mirror only its MIME manifest. A permitted receive forwards the
//! original caller's fd to the actual current source, without copying bytes.
use crate::{MyWm, domain_seats::DomainSeats, session_domain::DomainId};
use smithay::wayland::selection::{
    SelectionSource, SelectionTarget as Target, data_device, primary_selection,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::fd::OwnedFd,
    sync::{Arc, Weak},
};

#[derive(Clone)]
pub enum SelectionPayload {
    Bytes(Arc<Vec<u8>>),
    Mirror(Weak<Record>),
}
pub struct Record {
    pub(crate) origin: Option<DomainId>,
    target: Target,
    mimes: Vec<String>,
    bytes: Option<Arc<Vec<u8>>>,
    source: Option<SelectionSource>,
}
#[derive(Default)]
pub(crate) struct SelectionBroker {
    current: [Option<Arc<Record>>; 2],
    installed: BTreeMap<(DomainId, usize), Option<Weak<Record>>>,
    retire: BTreeSet<(DomainId, usize)>,
    scoped_domains: BTreeSet<DomainId>,
    dirty: bool,
}
fn index(t: Target) -> usize {
    match t {
        Target::Clipboard => 0,
        Target::Primary => 1,
    }
}
fn target(i: usize) -> Target {
    if i == 0 {
        Target::Clipboard
    } else {
        Target::Primary
    }
}
fn matches(a: Option<&Weak<Record>>, b: Option<&Arc<Record>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.as_ptr() == Arc::as_ptr(b),
        _ => false,
    }
}
impl SelectionBroker {
    fn replace(&mut self, t: Target, value: Option<Arc<Record>>) {
        self.dirty = true;
        let i = index(t);
        if let Some(old) = std::mem::replace(&mut self.current[i], value) {
            if let Some(origin) = old.origin {
                self.retire.insert((origin, i));
            }
        }
    }
    fn observe(
        &mut self,
        domain: DomainId,
        t: Target,
        mimes: Option<Vec<String>>,
        source: Option<SelectionSource>,
        active: bool,
    ) {
        let i = index(t);
        self.installed.remove(&(domain, i));
        // A hidden source change is never a new desktop selection. It can
        // destroy the previous global origin; never read its replacement.
        if !active {
            if self.current[i]
                .as_ref()
                .is_some_and(|r| r.origin == Some(domain))
            {
                self.replace(t, None);
            }
            self.retire.insert((domain, i));
            self.dirty = true;
            return;
        }
        let record = mimes.map(|mimes| {
            Arc::new(Record {
                origin: Some(domain),
                target: t,
                mimes,
                bytes: None,
                source,
            })
        });
        self.replace(t, record.clone());
        self.retire.remove(&(domain, i));
        // Smithay installs this local source immediately after callback.
        self.installed
            .insert((domain, i), record.as_ref().map(Arc::downgrade));
    }
    fn publish(&mut self, t: Target, mimes: Vec<String>, bytes: Arc<Vec<u8>>) {
        self.replace(
            t,
            Some(Arc::new(Record {
                origin: None,
                target: t,
                mimes,
                bytes: Some(bytes),
                source: None,
            })),
        );
    }
    fn owns(&self, r: &Arc<Record>, t: Target, mime: &str) -> bool {
        r.target == t
            && self.current[index(t)]
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(c, r))
            && r.mimes.iter().any(|m| m == mime)
    }
    fn retire_dead_origin(&mut self, d: DomainId) -> bool {
        let mut changed = false;
        for i in 0..2 {
            if self.current[i].as_ref().is_some_and(|r| {
                r.origin == Some(d) && r.source.as_ref().is_some_and(|source| !source.is_alive())
            }) {
                self.replace(target(i), None);
                changed = true;
            }
        }
        changed
    }
    fn remove_domain(&mut self, d: DomainId) {
        for i in 0..2 {
            if self.current[i]
                .as_ref()
                .is_some_and(|r| r.origin == Some(d))
            {
                self.replace(target(i), None);
            }
        }
        self.scoped_domains.remove(&d);
        self.installed.retain(|(owner, _), _| *owner != d);
        self.retire.retain(|(owner, _)| *owner != d);
    }
}
impl MyWm {
    pub(crate) fn observe_domain_selection(
        &mut self,
        seat: &smithay::input::Seat<Self>,
        t: Target,
        source: Option<&SelectionSource>,
        scoped: bool,
    ) {
        if !self.isolation_enabled() {
            return;
        }
        let Some(domain) = DomainSeats::owner(seat) else {
            return;
        };
        if t == Target::Clipboard
            && self
                .pending_clipboard
                .as_ref()
                .is_some_and(|(pending, _, _)| DomainSeats::owner(pending) == Some(domain))
        {
            self.pending_clipboard = None;
        }
        self.domain_selection.observe(
            domain,
            t,
            source.map(SelectionSource::mime_types),
            source.cloned(),
            !self.locked && (domain == self.domain_seats.active_domain() || scoped),
        );
    }
    fn scoped_domain_member(
        &self,
        seat: &smithay::input::Seat<Self>,
        client: &smithay::reexports::wayland_server::Client,
    ) -> Option<DomainId> {
        let domain = DomainSeats::owner(seat)?;
        if crate::session_domain::client_id(client)?.domain != domain {
            return None;
        }
        Some(domain)
    }
    /// Called solely after Smithay's existing real scoped grant is valid.
    /// No fake focus or arbitrary child-domain grouping.
    pub(crate) fn prepare_domain_scoped_device(
        &mut self,
        seat: &smithay::input::Seat<Self>,
        client: &smithay::reexports::wayland_server::Client,
    ) {
        if !self.isolation_enabled() || self.locked {
            return;
        }
        let Some(domain) = self.scoped_domain_member(seat, client) else {
            return;
        };
        self.domain_selection.scoped_domains.insert(domain);
        self.sync_domain_selection();
    }
    pub(crate) fn scoped_domain_allowed(
        &self,
        seat: &smithay::input::Seat<Self>,
        client: &smithay::reexports::wayland_server::Client,
    ) -> bool {
        if self.locked {
            return false;
        }
        if !self.isolation_enabled() {
            return true;
        }
        self.scoped_domain_member(seat, client)
            .is_some_and(|domain| {
                domain == self.domain_seats.active_domain()
                    || self.domain_selection.scoped_domains.contains(&domain)
            })
    }
    pub(crate) fn scoped_domain_source_current(
        &self,
        t: Target,
        source: &SelectionSource,
        seat: &smithay::input::Seat<Self>,
        client: &smithay::reexports::wayland_server::Client,
    ) -> bool {
        if !self.scoped_domain_allowed(seat, client) {
            return false;
        }
        if !self.isolation_enabled() {
            return true;
        }
        self.domain_selection.current[index(t)]
            .as_ref()
            .is_some_and(|r| {
                r.origin == DomainSeats::owner(seat)
                    && r.source
                        .as_ref()
                        .is_some_and(|actual| actual.same_source(source))
            })
    }
    /// Existing focus/pane lease changes revoke only actually admitted
    /// helper domains. Passive committed sources remain on their own seat
    /// and may serve the global ticket until replaced.
    pub(crate) fn revoke_domain_scoped_devices(&mut self) {
        for domain in std::mem::take(&mut self.domain_selection.scoped_domains) {
            if domain != self.domain_seats.active_domain() {
                if let Some(seat) = self.domain_seats.seat(domain) {
                    smithay::wayland::selection::revoke_scoped_data_control(seat);
                }
            }
        }
    }
    pub(crate) fn sync_dispatched_domain_selection(&mut self) {
        if self.domain_selection.dirty {
            self.sync_domain_selection();
        }
    }
    pub(crate) fn publish_domain_selection(
        &mut self,
        t: Target,
        mimes: Vec<String>,
        bytes: Arc<Vec<u8>>,
    ) {
        self.domain_selection.publish(t, mimes, bytes);
        self.sync_domain_selection();
    }
    pub(crate) fn retire_dispatched_selection_sources(&mut self, domain: DomainId) -> bool {
        if !self.isolation_enabled() || !self.domain_selection.retire_dead_origin(domain) {
            return false;
        }
        self.sync_domain_selection()
    }
    pub(crate) fn retire_domain_selection(&mut self, domain: DomainId) {
        self.domain_selection.remove_domain(domain);
    }
    /// Run outside a selection callback: the originating SeatData RefCell
    /// may still be borrowed while handling its request.
    pub(crate) fn sync_domain_selection(&mut self) -> bool {
        if !self.isolation_enabled() || self.locked {
            return false;
        }
        self.domain_selection.dirty = false;
        let active = self.domain_seats.active_domain();
        let mut changed = false;
        for (domain, i) in std::mem::take(&mut self.domain_selection.retire) {
            if self.domain_selection.current[i]
                .as_ref()
                .is_some_and(|r| r.origin == Some(domain))
            {
                continue;
            }
            if let (Some(seat), Some(dh)) = (
                self.domain_seats.seat(domain),
                self.domain_displays.handle(domain),
            ) {
                match target(i) {
                    Target::Clipboard => data_device::clear_data_device_selection(dh, seat),
                    Target::Primary => primary_selection::clear_primary_selection(dh, seat),
                }
                self.domain_selection.installed.insert((domain, i), None);
                self.domain_displays.flush_domain(domain);
                changed = true;
            }
        }
        changed |= self.sync_domain_selection_mirror(active);
        // Usually no helper; only currently admitted scoped logical seats.
        // No traversal/flush of unrelated background application displays.
        let scoped: Vec<_> = self
            .domain_selection
            .scoped_domains
            .iter()
            .copied()
            .filter(|d| *d != active)
            .collect();
        for domain in scoped {
            changed |= self.sync_domain_selection_mirror(domain);
        }
        changed
    }
    fn sync_domain_selection_mirror(&mut self, domain: DomainId) -> bool {
        let (Some(seat), Some(dh)) = (
            self.domain_seats.seat(domain),
            self.domain_displays.handle(domain),
        ) else {
            return false;
        };
        let mut changed = false;
        for i in 0..2 {
            let record = self.domain_selection.current[i].clone();
            if self
                .domain_selection
                .installed
                .get(&(domain, i))
                .is_some_and(|old| matches(old.as_ref(), record.as_ref()))
            {
                continue;
            }
            match &record {
                Some(r) if r.origin == Some(domain) => {} // exact real source already installed
                Some(r) => {
                    let data = SelectionPayload::Mirror(Arc::downgrade(r));
                    match target(i) {
                        Target::Clipboard => {
                            data_device::set_data_device_selection(dh, seat, r.mimes.clone(), data)
                        }
                        Target::Primary => primary_selection::set_primary_selection(
                            dh,
                            seat,
                            r.mimes.clone(),
                            data,
                        ),
                    }
                }
                None => match target(i) {
                    Target::Clipboard => data_device::clear_data_device_selection(dh, seat),
                    Target::Primary => primary_selection::clear_primary_selection(dh, seat),
                },
            }
            self.domain_selection
                .installed
                .insert((domain, i), record.as_ref().map(Arc::downgrade));
            changed = true;
        }
        if changed {
            self.domain_displays.flush_domain(domain);
        }
        changed
    }
    /// Return either ordinary byte-backed authorized payload or a real
    /// cross-display receive. Never route a stale ticket, MIME or target.
    pub(crate) fn resolve_domain_selection(
        &mut self,
        t: Target,
        mime: String,
        fd: OwnedFd,
        seat: &smithay::input::Seat<Self>,
        payload: &SelectionPayload,
        scoped: bool,
    ) -> Option<(OwnedFd, Arc<Vec<u8>>)> {
        if self.locked
            || (!scoped && DomainSeats::owner(seat) != Some(self.domain_seats.active_domain()))
        {
            return None;
        }
        match payload {
            SelectionPayload::Bytes(bytes) => Some((fd, bytes.clone())),
            SelectionPayload::Mirror(record) => {
                let record = record.upgrade()?;
                if !self.domain_selection.owns(&record, t, &mime)
                    || record
                        .source
                        .as_ref()
                        .is_some_and(|source| !source.is_alive())
                {
                    return None;
                }
                if let Some(bytes) = &record.bytes {
                    return Some((fd, bytes.clone()));
                }
                let origin = record.origin?;
                if Some(origin) == DomainSeats::owner(seat) {
                    return None;
                } // avoid borrowing receiving SeatData
                let origin_seat = self.domain_seats.seat(origin)?;
                let sent = match t {
                    Target::Clipboard => {
                        data_device::request_data_device_client_selection(origin_seat, mime, fd)
                            .is_ok()
                    }
                    Target::Primary => {
                        primary_selection::request_primary_client_selection(origin_seat, mime, fd)
                            .is_ok()
                    }
                };
                if sent {
                    // The receive may be synchronous in the other client.
                    // Flush the real origin now, not on a future repaint.
                    self.domain_displays.flush_domain(origin);
                } else {
                    self.domain_selection.replace(t, None);
                }
                None
            }
        }
    }
}

#[test]
fn remote_selection_is_exact_source_target_and_generation() {
    let mut b = SelectionBroker::default();
    let a = DomainId::INITIAL;
    b.observe(
        a,
        Target::Clipboard,
        Some(vec!["image/png".into()]),
        None,
        true,
    );
    let ticket = b.current[0].as_ref().unwrap().clone();
    assert!(b.owns(&ticket, Target::Clipboard, "image/png"));
    assert!(!b.owns(&ticket, Target::Primary, "image/png"));
    assert!(!b.owns(&ticket, Target::Clipboard, "text/plain"));
    b.observe(
        a,
        Target::Clipboard,
        Some(vec!["image/png".into()]),
        None,
        false,
    );
    assert!(!b.owns(&ticket, Target::Clipboard, "image/png"));
    assert!(b.current[0].is_none());
    b.observe(
        a,
        Target::Clipboard,
        Some(vec!["image/png".into()]),
        None,
        true,
    );
    assert!(!b.owns(&ticket, Target::Clipboard, "image/png"));
    let current = b.current[0].as_ref().unwrap().clone();
    b.remove_domain(a);
    assert!(!b.owns(&current, Target::Clipboard, "image/png"));
}
