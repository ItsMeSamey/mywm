//! Advertised session background/tray items, not installed applications or
//! arbitrary process enumeration. A StatusNotifierWatcher/Host is the
//! standard interface used by Qt, KDE, AppIndicator and other clients.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use zbus::{
    blocking::{connection::Builder, Connection, MessageIterator, Proxy},
    fdo,
    message::Header,
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MAX_ITEMS: usize = 64;
const MAX_ADDRESS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Endpoint {
    owner: String,
    path: String,
}
impl Endpoint {
    fn key(&self) -> String {
        format!("{}{}", self.owner, self.path)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    endpoint: Endpoint,
    pub title: String,
    menu: bool,
}
#[derive(Clone, Debug)]
pub struct Activation {
    item: Item,
    pub x: i32,
    pub y: i32,
}
impl Item {
    pub fn activation(&self, x: i32, y: i32) -> Activation {
        Activation {
            item: self.clone(),
            x,
            y,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Registration {
    service: String,
    endpoint: Endpoint,
}
#[derive(Default)]
struct Registry {
    items: Vec<(u64, bool, Registration)>,
    next_generation: u64,
}
impl Registry {
    fn insert(&mut self, registration: Registration) -> Result<Option<u64>, ()> {
        if let Some((_, ready, _)) = self
            .items
            .iter()
            .find(|(_, _, r)| r.endpoint == registration.endpoint)
        {
            return if *ready { Ok(None) } else { Err(()) };
        }
        if self.items.len() >= MAX_ITEMS {
            return Err(());
        }
        self.next_generation = self.next_generation.checked_add(1).ok_or(())?;
        self.items.push((self.next_generation, false, registration));
        Ok(Some(self.next_generation))
    }
    fn validate(&mut self, generation: u64) -> bool {
        let Some((_, ready, _)) = self.items.iter_mut().find(|(g, _, _)| *g == generation) else {
            return false;
        };
        *ready = true;
        true
    }
    fn rollback(&mut self, generation: u64) {
        self.items.retain(|(g, _, _)| *g != generation);
    }
    fn remove_owner(&mut self, name: &str, old: &str) -> Vec<String> {
        let mut removed = Vec::new();
        self.items.retain(|(_, ready, r)| {
            let dead = r.endpoint.owner == old && (name == old || r.service == name);
            if dead && *ready {
                removed.push(r.endpoint.key());
            }
            !dead
        });
        removed
    }
    fn keys(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|(_, ready, _)| *ready)
            .map(|(_, _, r)| r.endpoint.key())
            .collect()
    }
}
fn registered_address(value: &str) -> Option<(&str, &str)> {
    if value.len() > MAX_ADDRESS {
        return None;
    }
    let (service, path) = value
        .split_once('/')
        .map(|(name, _)| (name, &value[name.len()..]))
        .unwrap_or((value, "/StatusNotifierItem"));
    if service.is_empty()
        || zbus::names::BusName::try_from(service).is_err()
        || zbus::zvariant::ObjectPath::try_from(path).is_err()
    {
        return None;
    }
    Some((service, path))
}
// A bare service and that same service with its default item path are
// one registration, not two independent aliases. Never canonicalize
// different bus names to the same address merely because they resolve to
// the same unique endpoint.
fn canonical_address(mut value: String) -> Option<String> {
    registered_address(&value)?;
    if !value.contains('/') {
        value.push_str("/StatusNotifierItem");
    }
    Some(value)
}
fn watcher_item_signal(
    interface: &str,
    member: &str,
    sender: &str,
    owner: &str,
    path: Option<&str>,
) -> bool {
    interface == WATCHER
        && sender == owner
        && path == Some(WATCHER_PATH)
        && matches!(
            member,
            "StatusNotifierItemRegistered" | "StatusNotifierItemUnregistered"
        )
}
fn title(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(96)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[derive(Clone, Default)]
struct Watcher {
    registry: Arc<Mutex<Registry>>,
    owns: Arc<AtomicBool>,
}
impl Watcher {
    fn locked(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }
}
fn invalid() -> fdo::Error {
    fdo::Error::InvalidArgs("Invalid StatusNotifier registration".into())
}
#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    // KDE clients register their service, AppIndicator clients register an
    // object path. Resolve both to the authenticated unique bus owner.
    async fn register_status_notifier_item(
        &self,
        service: &str,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        if !self.owns.load(Ordering::Acquire) {
            return Err(invalid());
        }
        let sender = header.sender().ok_or_else(invalid)?.as_str();
        if service.len() > MAX_ADDRESS {
            return Err(invalid());
        }
        let (name, path) = if service.starts_with('/') {
            (sender, service)
        } else {
            (service, "/StatusNotifierItem")
        };
        if zbus::zvariant::ObjectPath::try_from(path).is_err() {
            return Err(invalid());
        }
        let dbus = fdo::DBusProxy::new(bus).await?;
        let owner = dbus
            .get_name_owner(name.try_into().map_err(|_| invalid())?)
            .await?;
        if owner.as_str() != sender {
            // Some KDE libraries register an item using a second bus
            // connection in the same process. Never accept another PID.
            let original = dbus
                .get_connection_unix_process_id(sender.try_into().map_err(|_| invalid())?)
                .await?;
            let item = dbus
                .get_connection_unix_process_id(owner.as_str().try_into().map_err(|_| invalid())?)
                .await?;
            if original != item {
                return Err(invalid());
            }
        }
        let endpoint = Endpoint {
            owner: owner.to_string(),
            path: path.to_owned(),
        };
        let key = endpoint.key();
        let added = self
            .locked()
            .insert(Registration {
                service: name.to_owned(),
                endpoint,
            })
            .map_err(|_| fdo::Error::LimitsExceeded("StatusNotifier item limit".into()))?;
        if let Some(generation) = added {
            // NameOwnerChanged is consumed by a different worker. An
            // endpoint can disappear between the initial owner lookup and
            // insertion, before that worker has anything to remove. Verify
            // after insertion as well; rollback only this generation.
            let still_owned = dbus
                .get_name_owner(name.try_into().map_err(|_| invalid())?)
                .await
                .is_ok_and(|current| current == owner);
            if !still_owned || !self.owns.load(Ordering::Acquire) {
                self.locked().rollback(generation);
                return Err(invalid());
            }
            if !self.locked().validate(generation) {
                return Err(invalid());
            }
            bus.emit_signal(
                None::<&str>,
                WATCHER_PATH,
                WATCHER,
                "StatusNotifierItemRegistered",
                &(key,),
            )
            .await?;
        }
        Ok(())
    }
    async fn register_status_notifier_host(
        &self,
        service: &str,
        #[zbus(connection)] bus: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        if !self.owns.load(Ordering::Acquire) || service.len() > MAX_ADDRESS {
            return Err(invalid());
        }
        let sender = header.sender().ok_or_else(invalid)?.as_str();
        let dbus = fdo::DBusProxy::new(bus).await?;
        let owner = dbus
            .get_name_owner(service.try_into().map_err(|_| invalid())?)
            .await?;
        if owner.as_str() != sender {
            return Err(invalid());
        }
        // MyWM itself is a host for the whole watcher lifetime.
        bus.emit_signal(
            None::<&str>,
            WATCHER_PATH,
            WATCHER,
            "StatusNotifierHostRegistered",
            &(),
        )
        .await?;
        Ok(())
    }
    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        item: &str,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        item: &str,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn status_notifier_host_registered(
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::Result<()>;
    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.locked().keys()
    }
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        self.owns.load(Ordering::Acquire)
    }
    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}
fn watcher_proxy<'a>(bus: &Connection, owner: &'a str) -> zbus::Result<Proxy<'a>> {
    zbus::blocking::proxy::Builder::<Proxy>::new(bus)
        .destination(owner)?
        .path(WATCHER_PATH)?
        .interface(WATCHER)?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
}
fn item_proxy<'a>(bus: &Connection, endpoint: &'a Endpoint) -> zbus::Result<Proxy<'a>> {
    zbus::blocking::proxy::Builder::<Proxy>::new(bus)
        .destination(endpoint.owner.as_str())?
        .path(endpoint.path.as_str())?
        .interface(ITEM)?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
}
fn metadata(bus: &Connection, endpoint: Endpoint) -> Option<Item> {
    let p = item_proxy(bus, &endpoint).ok()?;
    // Never GetAll: remote pixmap properties may be very large. Read only
    // bounded display text and the standard click affordance.
    let name = title(&p.get_property::<String>("Title").unwrap_or_default());
    let title = if name.is_empty() {
        title(&p.get_property::<String>("Id").ok()?)
    } else {
        name
    };
    if title.is_empty() {
        return None;
    }
    let menu = p.get_property::<bool>("ItemIsMenu").unwrap_or(false);
    let title = if matches!(
        p.get_property::<String>("Status").as_deref(),
        Ok("NeedsAttention")
    ) {
        format!("! {title}")
    } else {
        title
    };
    drop(p);
    Some(Item {
        endpoint,
        title,
        menu,
    })
}
fn resolve(dbus: &zbus::blocking::fdo::DBusProxy<'_>, value: &str) -> Option<Endpoint> {
    let (name, path) = registered_address(value)?;
    let owner = dbus.get_name_owner(name.try_into().ok()?).ok()?;
    Some(Endpoint {
        owner: owner.to_string(),
        path: path.to_owned(),
    })
}
fn acquire(bus: &Connection, watcher: &Watcher) -> zbus::Result<Option<String>> {
    use fdo::{RequestNameFlags, RequestNameReply};
    let own = match bus.request_name_with_flags(WATCHER, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => true,
        Err(zbus::Error::NameTaken) => false,
        Ok(_) => false,
        Err(e) => return Err(e),
    };
    watcher.owns.store(own, Ordering::Release);
    let dbus = zbus::blocking::fdo::DBusProxy::new(bus)?;
    Ok(dbus
        .get_name_owner(WATCHER.try_into().unwrap())
        .ok()
        .map(|s| s.to_string()))
}
fn publish(items: &[Item], last: &mut Vec<Item>, notify: &impl Fn(Vec<Item>)) {
    if items != last.as_slice() {
        *last = items.to_vec();
        notify(last.clone());
    }
}
#[derive(Default)]
struct Roster {
    // Keep admitted addresses even if the item has not exported its
    // metadata yet. Only these endpoints can cause metadata requests.
    registered: Vec<(String, Endpoint)>,
    blocked: Vec<String>,
    items: Vec<Item>,
}
impl Roster {
    fn clear(&mut self) {
        self.registered.clear();
        self.blocked.clear();
        self.items.clear();
    }
    fn admitted_addresses(&mut self, addresses: Vec<String>) -> Vec<String> {
        // The input window and all tombstones are bounded by MAX_ITEMS.
        // Canonicalize before deduplication and filtering, so a stale
        // watcher cannot re-admit a withdrawn default path just by
        // spelling it as a bare service.
        let mut unique = Vec::with_capacity(addresses.len().min(MAX_ITEMS));
        for address in addresses.into_iter().take(MAX_ITEMS).filter_map(canonical_address) {
            if !unique.contains(&address) {
                unique.push(address);
            }
        }
        self.blocked.retain(|address| unique.contains(address));
        unique.retain(|address| !self.blocked.contains(address));
        unique
    }
    fn register_address(&mut self, address: &str) {
        self.blocked.retain(|blocked| blocked != address);
    }
    fn unregister_address(&mut self, address: &str) {
        // Only an already admitted canonical address creates a tombstone.
        // Unknown or repeated signals cannot expand the bounded roster.
        let before = self.registered.len();
        self.registered.retain(|(known, _)| known != address);
        if self.registered.len() == before {
            return;
        }
        if !self.blocked.iter().any(|blocked| blocked == address) {
            self.blocked.push(address.to_owned());
        }
        // Distinct aliases can refer to the same endpoint; keep its item
        // until the last admitted registration disappears.
        self.retain_registered_items();
    }
    fn replace(
        &mut self,
        registered: Vec<(String, Endpoint)>,
        mut read: impl FnMut(Endpoint) -> Option<Item>,
    ) {
        let mut next = Vec::with_capacity(registered.len());
        for (_, endpoint) in &registered {
            if next.iter().any(|i: &Item| &i.endpoint == endpoint) {
                continue;
            }
            if let Some(old) = self.items.iter().find(|old| &old.endpoint == endpoint) {
                next.push(old.clone());
                continue;
            }
            if let Some(item) = read(endpoint.clone()) {
                next.push(item);
            }
        }
        self.registered = registered;
        self.items = next;
    }
    fn owner_lost(&mut self, name: &str, old: &str) {
        // A foreign watcher can lag an alias transfer. Never keep its
        // old owner clickable, or implicitly retarget it to the new owner.
        self.registered.retain(|(address, endpoint)| {
            let loss = endpoint.owner == old
                && (name == old
                    || registered_address(address).is_some_and(|(service, _)| service == name));
            if loss && !self.blocked.contains(address) {
                self.blocked.push(address.clone());
            }
            !loss
        });
        self.retain_registered_items();
    }
    fn retain_registered_items(&mut self) {
        self.items.retain(|item| {
            self.registered
                .iter()
                .any(|(_, endpoint)| *endpoint == item.endpoint)
        });
    }
    fn update(&mut self, sender: &str, path: &str, read: impl FnOnce(Endpoint) -> Option<Item>) {
        let endpoint = self
            .registered
            .iter()
            .find(|(_, e)| e.owner == sender && e.path == path)
            .map(|(_, e)| e.clone());
        let Some(endpoint) = endpoint else { return };
        if let Some(updated) = read(endpoint.clone()) {
            if let Some(item) = self.items.iter_mut().find(|i| i.endpoint == endpoint) {
                *item = updated;
            } else {
                self.items.push(updated);
            }
        }
    }
}
fn refresh(
    bus: &Connection,
    dbus: &zbus::blocking::fdo::DBusProxy<'_>,
    watcher: &Watcher,
    owner: &str,
    roster: &mut Roster,
) {
    let addresses = if watcher.owns.load(Ordering::Acquire) {
        watcher.locked().keys()
    } else {
        let Ok(addresses) = watcher_proxy(bus, owner)
            .and_then(|p| p.get_property::<Vec<String>>("RegisteredStatusNotifierItems"))
        else {
            // A timed-out foreign watcher has not authoritatively changed
            // its registrations. Keep the roster (including lost aliases)
            // until a real update or owner replacement.
            return;
        };
        addresses
    };
    let addresses = roster.admitted_addresses(addresses);
    let mut registered = Vec::with_capacity(addresses.len());
    for value in addresses {
        let Some(endpoint) = resolve(dbus, &value) else {
            continue;
        };
        registered.push((value, endpoint));
    }
    roster.replace(registered, |endpoint| metadata(bus, endpoint));
}
fn signal_rule(dbus: &zbus::blocking::fdo::DBusProxy<'_>, rule: &'static str) -> zbus::Result<()> {
    dbus.add_match_rule(rule.try_into()?)?;
    Ok(())
}
fn run(
    notify: impl Fn(Vec<Item>),
    actions: async_channel::Receiver<Activation>,
) -> zbus::Result<()> {
    // Independent worker: even an unresponsive client never blocks render.
    let watcher = Watcher::default();
    let bus = Builder::session()?
        .method_timeout(std::time::Duration::from_millis(750))
        .serve_at(WATCHER_PATH, watcher.clone())?
        .build()?;
    let dbus = zbus::blocking::fdo::DBusProxy::new(&bus)?;
    let mut messages = MessageIterator::from(&bus);
    signal_rule(&dbus,"type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'")?;
    signal_rule(
        &dbus,
        "type='signal',interface='org.kde.StatusNotifierWatcher',path='/StatusNotifierWatcher'",
    )?;
    signal_rule(
        &dbus,
        "type='signal',interface='org.kde.StatusNotifierItem',member='NewTitle'",
    )?;
    signal_rule(
        &dbus,
        "type='signal',interface='org.kde.StatusNotifierItem',member='NewStatus'",
    )?;
    signal_rule(&dbus,"type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='org.kde.StatusNotifierItem'")?;
    let own_host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
    let host = match bus
        .request_name_with_flags(own_host.as_str(), fdo::RequestNameFlags::DoNotQueue.into())
    {
        Ok(fdo::RequestNameReply::PrimaryOwner | fdo::RequestNameReply::AlreadyOwner) => own_host,
        _ => bus
            .unique_name()
            .ok_or(zbus::Error::Failure("missing bus name".into()))?
            .to_string(),
    };
    let mut current = acquire(&bus, &watcher)?;
    let mark_host = |owner: &str| {
        if !watcher.owns.load(Ordering::Acquire) {
            if let Ok(p) = watcher_proxy(&bus, owner) {
                let _: zbus::Result<()> = p.call("RegisterStatusNotifierHost", &(host.as_str(),));
            }
        }
    };
    let action_bus = bus.inner().clone();
    // Execute only explicit user clicks, never shell commands. The unique
    // bus owner cannot be recycled, even if an item exits before dispatch.
    bus.inner()
        .executor()
        .spawn(
            async move {
                while let Ok(action) = actions.recv().await {
                    let item = &action.item;
                    if let Ok(proxy) = zbus::proxy::Builder::<zbus::Proxy>::new(&action_bus)
                        .destination(item.endpoint.owner.as_str())
                        .and_then(|p| p.path(item.endpoint.path.as_str()))
                        .and_then(|p| p.interface(ITEM))
                    {
                        if let Ok(p) = proxy
                            .cache_properties(zbus::proxy::CacheProperties::No)
                            .build()
                            .await
                        {
                            let _ = p
                                .call_noreply(
                                    if item.menu { "ContextMenu" } else { "Activate" },
                                    &(action.x, action.y),
                                )
                                .await;
                        }
                    }
                }
            },
            "mywm-status-notifier-actions",
        )
        .detach();
    let mut roster = Roster::default();
    let mut last = Vec::new();
    if let Some(owner) = &current {
        mark_host(owner);
        refresh(&bus, &dbus, &watcher, owner, &mut roster);
        publish(&roster.items, &mut last, &notify);
    }
    while let Some(Ok(message)) = messages.next() {
        let h = message.header();
        if h.message_type() != zbus::message::Type::Signal {
            continue;
        }
        let interface = h.interface().map(|x| x.as_str()).unwrap_or("");
        let member = h.member().map(|x| x.as_str()).unwrap_or("");
        let sender = h.sender().map(|x| x.as_str()).unwrap_or("");
        if interface == "org.freedesktop.DBus"
            && member == "NameOwnerChanged"
            && sender == "org.freedesktop.DBus"
        {
            let Ok((name, old, new)) = message.body().deserialize::<(String, String, String)>()
            else {
                continue;
            };
            if name == WATCHER {
                let next = acquire(&bus, &watcher)?;
                if next != current {
                    roster.clear();
                    publish(&roster.items, &mut last, &notify);
                    current = next;
                    if let Some(owner) = &current {
                        mark_host(owner);
                        refresh(&bus, &dbus, &watcher, owner, &mut roster);
                        publish(&roster.items, &mut last, &notify);
                    }
                }
            } else if !old.is_empty() && old != new {
                let removed = watcher.locked().remove_owner(&name, &old);
                for key in removed {
                    roster.registered.retain(|(address, _)| address != &key);
                    let _ = bus.emit_signal(
                        None::<&str>,
                        WATCHER_PATH,
                        WATCHER,
                        "StatusNotifierItemUnregistered",
                        &(key,),
                    );
                }
                // Owner loss is immediate, even if a foreign watcher delays
                // its registration signal.
                roster.owner_lost(&name, &old);
                publish(&roster.items, &mut last, &notify);
            }
            continue;
        }
        let Some(owner) = &current else {
            continue;
        };
        if watcher_item_signal(
            interface,
            member,
            sender,
            owner,
            h.path().map(|path| path.as_str()),
        ) {
            let Ok(address) = message.body().deserialize::<String>() else {
                continue;
            };
            let Some(address) = canonical_address(address) else {
                continue;
            };
            // A foreign watcher's explicit withdrawal is already an
            // authoritative event. Retire its admitted address before
            // asking for a property that may be stale or time out. Our
            // own watcher is instead backed by its authoritative registry.
            if member == "StatusNotifierItemRegistered" {
                roster.register_address(&address);
            } else if !watcher.owns.load(Ordering::Acquire) {
                roster.unregister_address(&address);
                publish(&roster.items, &mut last, &notify);
            }
            refresh(&bus, &dbus, &watcher, owner, &mut roster);
            publish(&roster.items, &mut last, &notify);
        } else if (interface == ITEM && matches!(member, "NewTitle" | "NewStatus"))
            || (interface == "org.freedesktop.DBus.Properties" && member == "PropertiesChanged")
        {
            if let Some(path) = h.path() {
                // No calls for unregistered senders; this is not a process scan.
                roster.update(sender, path.as_str(), |endpoint| metadata(&bus, endpoint));
                publish(&roster.items, &mut last, &notify);
            }
        }
    }
    Ok(())
}
pub fn start(notify: impl Fn(Vec<Item>) + Send + 'static) -> async_channel::Sender<Activation> {
    let (tx, rx) = async_channel::bounded(8);
    mywm::worker::spawn(move || {
        if let Err(e) = run(&notify, rx.clone()) {
            eprintln!("background status notifier unavailable: {e}");
        }
        rx.close();
        notify(Vec::new());
    });
    tx
}
/// Isolated integration host; never admitted on the user's session bus.
#[cfg(debug_assertions)]
pub fn fixture_host() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::var("MYWM_SNI_FIXTURE_DIR")?;
    let root = std::path::Path::new(&dir);
    let canonical = root.canonicalize()?;
    if canonical != root
        || !root
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("status-notifier-test."))
        || root
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            != Some(".tmp")
    {
        return Err("private StatusNotifier fixture directory required".into());
    }
    let expected = format!("unix:path={}/bus", root.display());
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
    if address.split(',').next() != Some(expected.as_str()) {
        return Err("private StatusNotifier fixture bus required".into());
    }
    let _actions = start(|items| {
        let labels = items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>();
        println!("SNI {}", serde_json::to_string(&labels).unwrap_or_default());
    });
    loop {
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn registration(service: &str, owner: &str, path: &str) -> Registration {
        Registration {
            service: service.into(),
            endpoint: Endpoint {
                owner: owner.into(),
                path: path.into(),
            },
        }
    }
    #[test]
    fn owner_loss_during_pending_registration_does_not_resurrect_endpoint() {
        let mut r = Registry::default();
        let entry = registration("org.app.One", ":1.1", "/StatusNotifierItem");
        let stale = r.insert(entry.clone()).unwrap().unwrap();
        assert!(r.keys().is_empty());
        assert!(r.remove_owner("org.app.One", ":1.1").is_empty());
        assert!(!r.validate(stale));
        let fresh = r.insert(entry).unwrap().unwrap();
        assert!(r.validate(fresh));
        r.rollback(stale);
        assert_eq!(r.keys(), [":1.1/StatusNotifierItem"]);
    }

    #[test]
    fn late_metadata_can_appear_only_for_admitted_endpoint() {
        let endpoint = registration("org.app.One", ":1.1", "/StatusNotifierItem").endpoint;
        let mut r = Roster::default();
        r.replace(vec![("org.app.One".into(), endpoint)], |_| None);
        assert!(r.items.is_empty());
        r.update(":1.2", "/StatusNotifierItem", |_| {
            panic!("unregistered peer touched")
        });
        r.update(":1.1", "/Other", |_| panic!("unregistered path touched"));
        r.update(":1.1", "/StatusNotifierItem", |endpoint| {
            Some(Item {
                endpoint,
                title: "Late".into(),
                menu: false,
            })
        });
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].title, "Late");
        r.owner_lost(":1.1", ":1.1");
        r.update(":1.1", "/StatusNotifierItem", |_| {
            panic!("stale endpoint touched")
        });
        assert!(r.items.is_empty());
    }

    #[test]
    fn foreign_alias_loss_blocks_stale_address_but_not_other_registration() {
        let endpoint = registration("org.app.One", ":1.1", "/StatusNotifierItem").endpoint;
        let mut r = Roster {
            registered: vec![
                ("org.app.One/StatusNotifierItem".into(), endpoint.clone()),
                (":1.1/StatusNotifierItem".into(), endpoint.clone()),
            ],
            items: vec![Item {
                endpoint,
                title: "Item".into(),
                menu: false,
            }],
            ..Roster::default()
        };
        r.owner_lost("org.app.One", ":1.1");
        assert_eq!(r.blocked, ["org.app.One/StatusNotifierItem"]);
        assert_eq!(r.registered.len(), 1);
        assert_eq!(r.items.len(), 1);
        r.owner_lost(":1.1", ":1.1");
        assert_eq!(r.blocked.len(), 2);
        assert!(r.registered.is_empty());
        assert!(r.items.is_empty());
    }

    #[test]
    fn watcher_item_signals_require_current_owner_exact_path_and_valid_address() {
        let member = "StatusNotifierItemUnregistered";
        assert!(watcher_item_signal(WATCHER, member, ":1.2", ":1.2", Some(WATCHER_PATH)));
        assert!(!watcher_item_signal(WATCHER, member, ":1.3", ":1.2", Some(WATCHER_PATH)));
        assert!(!watcher_item_signal(WATCHER, member, ":1.2", ":1.2", Some("/Other")));
        assert!(!watcher_item_signal(WATCHER, member, ":1.2", ":1.2", None));
        assert!(!watcher_item_signal(ITEM, member, ":1.2", ":1.2", Some(WATCHER_PATH)));
        assert!(!watcher_item_signal(WATCHER, "Other", ":1.2", ":1.2", Some(WATCHER_PATH)));
        assert_eq!(canonical_address("org.app.One".into()).as_deref(), Some("org.app.One/StatusNotifierItem"));
        assert_eq!(canonical_address("org.app.One/Other".into()).as_deref(), Some("org.app.One/Other"));
        assert!(canonical_address("/no-owner".into()).is_none());
        assert!(canonical_address("org.app.One/not-a-path".into()).is_none());
    }

    #[test]
    fn foreign_unregister_retires_exact_alias_and_blocks_stale_snapshot() {
        let endpoint = registration("org.app.One", ":1.1", "/StatusNotifierItem").endpoint;
        let alias = ":1.1/StatusNotifierItem";
        let first = canonical_address("org.app.One".into()).unwrap();
        let snapshot = || vec!["org.app.One".into(), first.clone(), alias.into()];
        let mut r = Roster::default();
        assert_eq!(r.admitted_addresses(snapshot()), [first.as_str(), alias]);
        r.replace(
            vec![(first.clone(), endpoint.clone()), (alias.into(), endpoint.clone())],
            |endpoint| Some(Item { endpoint, title: "Item".into(), menu: false }),
        );
        r.unregister_address(&first);
        assert_eq!(r.blocked, [first.as_str()]);
        assert_eq!(r.registered.len(), 1);
        assert_eq!(r.items.len(), 1);
        // Even a property reply that predates the unregister cannot
        // re-admit its alternate default-path spelling.
        assert_eq!(r.admitted_addresses(snapshot()), [alias]);
        r.unregister_address(alias);
        assert!(r.registered.is_empty());
        assert!(r.items.is_empty());
        assert!(r.admitted_addresses(snapshot()).is_empty());
        r.register_address(&canonical_address("org.app.One".into()).unwrap());
        assert_eq!(r.admitted_addresses(snapshot()), [first.as_str()]);
        assert_eq!(r.blocked, [alias]);
        r.clear(); // watcher owner replacement must not inherit tombstones
        assert_eq!(r.admitted_addresses(snapshot()), [first.as_str(), alias]);
    }

    #[test]
    fn foreign_unregister_tombstones_are_bounded_by_admitted_window() {
        let addresses: Vec<_> = (0..MAX_ITEMS)
            .map(|i| format!("org.app.Item{i}/StatusNotifierItem"))
            .collect();
        let mut r = Roster::default();
        let endpoint = registration("org.app.One", ":1.1", "/StatusNotifierItem").endpoint;
        let admitted = r.admitted_addresses(addresses.clone());
        r.replace(admitted.into_iter().map(|a| (a, endpoint.clone())).collect(), |_| None);
        for address in &addresses {
            r.unregister_address(address);
            r.unregister_address(address);
            assert!(r.blocked.len() + r.registered.len() <= MAX_ITEMS);
        }
        for i in 0..MAX_ITEMS * 4 {
            r.unregister_address(&format!("org.unknown.Item{i}/StatusNotifierItem"));
        }
        assert_eq!(r.blocked.len(), MAX_ITEMS);
        assert!(r.admitted_addresses(addresses).is_empty());
        assert!(r.admitted_addresses(Vec::new()).is_empty());
        assert!(r.blocked.is_empty());
    }

    #[test]
    fn only_registered_runtime_endpoints_and_owner_loss() {
        let mut r = Registry::default();
        assert!(r.keys().is_empty());
        assert_eq!(
            r.insert(registration("org.app.One", ":1.1", "/StatusNotifierItem")),
            Ok(Some(1))
        );
        assert!(r.keys().is_empty());
        assert!(r.validate(1));
        assert_eq!(
            r.insert(registration("org.app.Alias", ":1.1", "/StatusNotifierItem")),
            Ok(None)
        );
        assert_eq!(
            r.insert(registration(":1.1", ":1.1", "/Other")),
            Ok(Some(2))
        );
        assert!(r.validate(2));
        assert_eq!(
            r.insert(registration("org.app.Two", ":1.2", "/StatusNotifierItem")),
            Ok(Some(3))
        );
        assert!(r.validate(3));
        assert!(r.remove_owner(":1.9", ":1.9").is_empty());
        assert_eq!(
            r.remove_owner("org.app.One", ":1.1"),
            [":1.1/StatusNotifierItem"]
        );
        assert_eq!(r.remove_owner(":1.1", ":1.1"), [":1.1/Other"]);
        assert_eq!(r.keys(), [":1.2/StatusNotifierItem"]);
        assert_eq!(
            registered_address(":1.2/org/ayatana/NotificationItem"),
            Some((":1.2", "/org/ayatana/NotificationItem"))
        );
        assert!(registered_address("/no-owner").is_none());
        assert!(registered_address("org.app.One/not-a-path").is_none());
        assert_eq!(title("a\n\0b"), "ab");
        for i in 0..MAX_ITEMS - 1 {
            assert_eq!(
                r.insert(registration(":1.5", ":1.5", &format!("/N{i}"))),
                Ok(Some(i as u64 + 4))
            );
        }
        assert_eq!(r.insert(registration(":1.5", ":1.5", "/extra")), Err(()));
    }
}
