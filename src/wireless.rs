use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
#[derive(Clone, Debug)]
pub struct Device {
    pub label: String,
    pub path: OwnedObjectPath,
    pub adapter: OwnedObjectPath,
    pub connected: bool,
    pub paired: bool,
    pub trusted: bool,
    pub battery: Option<u8>,
}
fn battery(interfaces: &HashMap<String, HashMap<String, OwnedValue>>) -> Option<u8> {
    let value = u8::try_from(interfaces.get("org.bluez.Battery1")?.get("Percentage")?).ok()?;
    (value <= 100).then_some(value)
}
pub fn bluetooth() -> zbus::Result<Vec<Device>> {
    let c = Connection::system()?;
    let p = Proxy::new(&c, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager")?;
    let objects: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> =
        p.call("GetManagedObjects", &())?;
    let mut out = vec![];
    for (path, ifs) in objects {
        if let Some(d) = ifs.get("org.bluez.Device1") {
            let get = |k: &str| {
                d.get(k)
                    .and_then(|v| bool::try_from(v).ok())
                    .unwrap_or(false)
            };
            let label = d
                .get("Alias")
                .and_then(|v| <&str>::try_from(v).ok())
                .unwrap_or(path.as_str())
                .to_owned();
            if let Some(adapter) = d
                .get("Adapter")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| OwnedObjectPath::try_from(v).ok())
            {
                out.push(Device {
                    label,
                    path,
                    adapter,
                    connected: get("Connected"),
                    paired: get("Paired"),
                    trusted: get("Trusted"),
                    battery: battery(&ifs),
                });
            }
        }
    }
    out.sort_by_key(|d| (!d.connected, !d.paired, d.label.to_lowercase()));
    Ok(out)
}
pub fn bluetooth_action(d: &Device, pin: String) -> zbus::Result<()> {
    if d.connected || d.paired {
        let c = Connection::system()?;
        let p = Proxy::new(&c, "org.bluez", d.path.as_str(), "org.bluez.Device1")?;
        return p.call(if d.connected { "Disconnect" } else { "Connect" }, &());
    }
    let c = zbus::blocking::connection::Builder::system()?
        .serve_at("/org/mywm/Agent", Agent { pin })?
        .build()?;
    let manager = Proxy::new(&c, "org.bluez", "/org/bluez", "org.bluez.AgentManager1")?;
    let agent = zbus::zvariant::ObjectPath::try_from("/org/mywm/Agent").unwrap();
    manager.call::<_, _, ()>("RegisterAgent", &(&agent, "KeyboardOnly"))?;
    let p = Proxy::new(&c, "org.bluez", d.path.as_str(), "org.bluez.Device1")?;
    if d.connected {
        p.call::<_, _, ()>("Disconnect", &())?;
    } else {
        if !d.paired {
            p.call::<_, _, ()>("Pair", &())?;
        }
        p.call::<_, _, ()>("Connect", &())?;
    }
    Ok(())
}
pub fn discover() -> zbus::Result<()> {
    let c = Connection::system()?;
    let p = Proxy::new(&c, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager")?;
    let objects: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> =
        p.call("GetManagedObjects", &())?;
    for (path, ifs) in objects {
        if ifs.contains_key("org.bluez.Adapter1") {
            let p = Proxy::new(&c, "org.bluez", path.as_str(), "org.bluez.Adapter1")?;
            p.call::<_, _, ()>("StartDiscovery", &())?;
            std::thread::sleep(std::time::Duration::from_secs(5));
            p.call::<_, _, ()>("StopDiscovery", &())?;
        }
    }
    Ok(())
}
const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
type Settings = HashMap<String, HashMap<String, OwnedValue>>;
fn wifi_devices(c: &Connection) -> zbus::Result<Vec<OwnedObjectPath>> {
    let p = Proxy::new(c, NM, NM_PATH, NM)?;
    let paths: Vec<OwnedObjectPath> = p.call("GetDevices", &())?;
    Ok(paths
        .into_iter()
        .filter(|path| {
            Proxy::new(
                c,
                NM,
                path.as_str(),
                "org.freedesktop.NetworkManager.Device",
            )
            .and_then(|p| p.get_property::<u32>("DeviceType"))
            .ok()
                == Some(2)
        })
        .collect())
}
fn access_points(
    c: &Connection,
) -> zbus::Result<Vec<(OwnedObjectPath, OwnedObjectPath, Vec<u8>, u32, u32, u32, u8)>> {
    let mut out = vec![];
    for dev in wifi_devices(c)? {
        let p = Proxy::new(
            c,
            NM,
            dev.as_str(),
            "org.freedesktop.NetworkManager.Device.Wireless",
        )?;
        let aps: Vec<OwnedObjectPath> = p.call("GetAllAccessPoints", &())?;
        for ap in aps {
            let p = Proxy::new(
                c,
                NM,
                ap.as_str(),
                "org.freedesktop.NetworkManager.AccessPoint",
            )?;
            let ssid: Vec<u8> = p.get_property("Ssid")?;
            if !ssid.is_empty() {
                out.push((
                    dev.clone(),
                    ap.clone(),
                    ssid,
                    p.get_property("Flags")?,
                    p.get_property("WpaFlags")?,
                    p.get_property("RsnFlags")?,
                    p.get_property("Strength")?,
                ));
            }
        }
    }
    Ok(out)
}
#[derive(Clone, Debug)]
pub struct WifiNetwork {
    pub saved: bool,
    pub ssid: String,
    pub strength: u8,
    pub secured: bool,
    pub connected: bool,
}
pub fn wifi() -> zbus::Result<Vec<WifiNetwork>> {
    let c = Connection::system()?;
    for dev in wifi_devices(&c)? {
        let p = Proxy::new(
            &c,
            NM,
            dev.as_str(),
            "org.freedesktop.NetworkManager.Device.Wireless",
        )?;
        let before = p.get_property::<i64>("LastScan").unwrap_or(-1);
        if p.call::<_, _, ()>("RequestScan", &(HashMap::<String, OwnedValue>::new(),))
            .is_ok()
        {
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                if p.get_property::<i64>("LastScan").is_ok_and(|v| v > before) {
                    break;
                }
            }
        }
    }
    wifi_rows(&c)
}
fn wifi_rows(c: &Connection) -> zbus::Result<Vec<WifiNetwork>> {
    let mut active = std::collections::HashSet::new();
    for dev in wifi_devices(c)? {
        let p = Proxy::new(
            c,
            NM,
            dev.as_str(),
            "org.freedesktop.NetworkManager.Device.Wireless",
        )?;
        if let Ok(ap) = p.get_property::<OwnedObjectPath>("ActiveAccessPoint") {
            active.insert(ap);
        }
    }
    let profiles = profiles(c).unwrap_or_default();
    let mut rows: Vec<WifiNetwork> = Vec::new();
    for (_, ap, raw, flags, wpa, rsn, strength) in access_points(c)? {
        let Ok(ssid) = String::from_utf8(raw) else {
            continue;
        };
        let secured = flags & 1 != 0 || wpa != 0 || rsn != 0;
        let connected = active.contains(&ap);
        let saved = profiles
            .iter()
            .any(|(_, s)| matches_ssid(s, &ssid) && compatible(s, flags, wpa, rsn));
        if let Some(row) = rows.iter_mut().find(|r| r.ssid == ssid) {
            if connected || (!row.connected && strength > row.strength) {
                *row = WifiNetwork {
                    ssid,
                    saved,
                    strength,
                    secured,
                    connected,
                };
            }
        } else {
            rows.push(WifiNetwork {
                ssid,
                saved,
                strength,
                secured,
                connected,
            });
        }
    }
    rows.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.strength.cmp(&a.strength))
            .then(a.ssid.cmp(&b.ssid))
    });
    Ok(rows)
}

fn wifi_settings(
    ssid: &[u8],
    password: &str,
    flags: u32,
    wpa: u32,
    rsn: u32,
) -> Result<Settings, String> {
    let mut s = Settings::new();
    let val = |s: &str| OwnedValue::from(zbus::zvariant::Str::from(s));
    s.insert(
        "connection".into(),
        HashMap::from([
            ("type".into(), val("802-11-wireless")),
            ("id".into(), val(&String::from_utf8_lossy(ssid))),
        ]),
    );
    s.insert(
        "802-11-wireless".into(),
        HashMap::from([(
            "ssid".into(),
            OwnedValue::try_from(zbus::zvariant::Value::from(ssid.to_vec()))
                .map_err(|e| e.to_string())?,
        )]),
    );
    if flags & 1 != 0 || wpa != 0 || rsn != 0 {
        let key = if (wpa | rsn) & 0x100 != 0 {
            "wpa-psk"
        } else if rsn & 0x400 != 0 {
            "sae"
        } else {
            return Err("Unsupported Wi-Fi authentication".into());
        };
        if password.is_empty() {
            return Err("Password required".into());
        }
        s.insert(
            "802-11-wireless-security".into(),
            HashMap::from([("key-mgmt".into(), val(key)), ("psk".into(), val(password))]),
        );
    }
    Ok(s)
}
fn saved_profiles(c: &Connection, ssid: &str) -> zbus::Result<Vec<(OwnedObjectPath, Settings)>> {
    Ok(profiles(c)?
        .into_iter()
        .filter(|(_, s)| matches_ssid(s, ssid))
        .collect())
}
fn profiles(c: &Connection) -> zbus::Result<Vec<(OwnedObjectPath, Settings)>> {
    let p = Proxy::new(
        c,
        NM,
        "/org/freedesktop/NetworkManager/Settings",
        "org.freedesktop.NetworkManager.Settings",
    )?;
    let paths: Vec<OwnedObjectPath> = p.call("ListConnections", &())?;
    let mut out = Vec::new();
    for path in paths {
        let p = Proxy::new(
            c,
            NM,
            path.as_str(),
            "org.freedesktop.NetworkManager.Settings.Connection",
        )?;
        let settings: Settings = p.call("GetSettings", &())?;
        out.push((path.clone(), settings));
    }
    Ok(out)
}
fn compatible(settings: &Settings, flags: u32, wpa: u32, rsn: u32) -> bool {
    let key = settings
        .get("802-11-wireless-security")
        .and_then(|s| s.get("key-mgmt"))
        .and_then(|v| <&str>::try_from(v).ok());
    match key {
        None => flags & 1 == 0 && wpa == 0 && rsn == 0,
        Some("wpa-psk") => (wpa | rsn) & 0x100 != 0,
        Some("sae") => rsn & 0x400 != 0,
        Some("wpa-eap") => (wpa | rsn) & 0x200 != 0,
        _ => false,
    }
}
pub fn wifi_connect(ssid: &str, password: &str) -> Result<(), String> {
    let c = Connection::system().map_err(|e| e.to_string())?;
    wifi_connect_on(&c, ssid, password)
}
fn wifi_connect_on(c: &Connection, ssid: &str, password: &str) -> Result<(), String> {
    let profiles = saved_profiles(c, ssid).map_err(|e| e.to_string())?;
    let (dev, ap, raw, flags, wpa, rsn, _) = access_points(c)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|a| a.2 == ssid.as_bytes())
        .filter(|a| {
            if password.is_empty() && !profiles.is_empty() {
                profiles.iter().any(|(_, s)| compatible(s, a.3, a.4, a.5))
            } else if !password.is_empty() {
                (a.4 | a.5) & 0x500 != 0
            } else {
                true
            }
        })
        .max_by_key(|a| a.6)
        .ok_or("No compatible network visible")?;
    let p = Proxy::new(c, NM, NM_PATH, NM).map_err(|e| e.to_string())?;
    let active: OwnedObjectPath = if password.is_empty() {
        if let Some((path, _)) = profiles
            .iter()
            .find(|(_, s)| compatible(s, flags, wpa, rsn))
        {
            p.call("ActivateConnection", &(path, &dev, &ap))
                .map_err(|e| e.to_string())?
        } else {
            let settings = wifi_settings(&raw, password, flags, wpa, rsn)?;
            let (_, active): (OwnedObjectPath, OwnedObjectPath) = p
                .call("AddAndActivateConnection", &(settings, &dev, &ap))
                .map_err(|e| e.to_string())?;
            active
        }
    } else {
        let settings = wifi_settings(&raw, password, flags, wpa, rsn)?;
        let (_, active): (OwnedObjectPath, OwnedObjectPath) = p
            .call("AddAndActivateConnection", &(settings, &dev, &ap))
            .map_err(|e| e.to_string())?;
        active
    };
    let p = zbus::blocking::proxy::Builder::<Proxy>::new(c)
        .destination(NM)
        .map_err(|e| e.to_string())?
        .path(active.as_str())
        .map_err(|e| e.to_string())?
        .interface("org.freedesktop.NetworkManager.Connection.Active")
        .map_err(|e| e.to_string())?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .map_err(|e| e.to_string())?;
    for _ in 0..60 {
        match p.get_property::<u32>("State").map_err(|e| e.to_string())? {
            2 => return Ok(()),
            3 | 4 => return Err("Connection failed".into()),
            _ => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
    Err("Connection timed out".into())
}
#[test]
fn wifi_security() {
    assert!(!wifi_settings(b"open", "", 0, 0, 0)
        .unwrap()
        .contains_key("802-11-wireless-security"));
    assert!(wifi_settings(b"secure", "", 1, 0, 0x100).is_err());
    assert!(wifi_settings(b"enterprise", "secret", 1, 0, 0x200).is_err());
    assert_eq!(
        <&str>::try_from(
            &wifi_settings(b"secure", "secret", 1, 0, 0x100).unwrap()["802-11-wireless-security"]
                ["key-mgmt"]
        )
        .unwrap(),
        "wpa-psk"
    );
}

#[derive(Clone, Debug)]
pub enum Entry {
    Wifi(WifiNetwork),
    Bluetooth(Device),
}
impl Entry {
    pub fn row(&self) -> (String, String) {
        match self {
            Self::Wifi(s) => (
                s.ssid.clone(),
                format!(
                    "{}  ·  {}%",
                    if s.connected {
                        "Connected"
                    } else if s.saved {
                        "Saved"
                    } else if s.secured {
                        "Secured"
                    } else {
                        "Open"
                    },
                    s.strength
                ),
            ),
            Self::Bluetooth(d) => (
                d.label.clone(),
                format!(
                    "{}{}{}",
                    if d.connected {
                        "Connected"
                    } else if d.paired {
                        "Paired"
                    } else {
                        "New device"
                    },
                    d.battery
                        .filter(|_| d.connected)
                        .map(|p| format!("  ·  {p}% battery"))
                        .unwrap_or_default(),
                    if d.trusted { "  ·  Trusted" } else { "" }
                ),
            ),
        }
    }
}
pub struct Jobs(pub [std::sync::mpsc::SyncSender<Job>; 2]);
impl Jobs {
    pub fn try_send(&self, job: Job) -> Result<(), std::sync::mpsc::TrySendError<Job>> {
        self.0[job.bluetooth() as usize].try_send(job)
    }
}
pub struct Menu {
    pub first: usize,
    pub bluetooth: bool,
    pub rows: Vec<Entry>,
    pub selected: usize,
    pub password: Option<String>,
    pub status: String,
    pub busy: bool,
}
pub enum Job {
    KnownDevices,
    Trust(Device),
    Scan(bool),
    Power(bool, bool),
    Forget(Entry),
    DisconnectWifi(String),
    Connect(Entry, String),
}
pub type Reply = Result<Vec<Entry>, String>;
pub fn run(job: Job) -> Reply {
    match job {
        Job::KnownDevices => bluetooth()
            .map(|v| v.into_iter().map(Entry::Bluetooth).collect())
            .map_err(|e| e.to_string()),
        Job::Trust(d) => {
            let c = Connection::system().map_err(|e| e.to_string())?;
            Proxy::new(&c, "org.bluez", d.path.as_str(), "org.bluez.Device1")
                .map_err(|e| e.to_string())?
                .set_property("Trusted", !d.trusted)
                .map_err(|e| e.to_string())?;
            bluetooth()
                .map(|v| v.into_iter().map(Entry::Bluetooth).collect())
                .map_err(|e| e.to_string())
        }
        Job::Power(bt, on) => {
            if bt {
                bluetooth_power(on).map_err(|e| e.to_string())?;
            } else {
                let c = Connection::system().map_err(|e| e.to_string())?;
                Proxy::new(&c, NM, NM_PATH, NM)
                    .and_then(|p| p.set_property("WirelessEnabled", on).map_err(Into::into))
                    .map_err(|e| e.to_string())?;
            }
            if on {
                run(if bt {
                    Job::KnownDevices
                } else {
                    Job::Scan(false)
                })
            } else {
                Ok(vec![])
            }
        }
        Job::Forget(Entry::Bluetooth(d)) => {
            let c = Connection::system().map_err(|e| e.to_string())?;
            let p = Proxy::new(&c, "org.bluez", d.adapter.as_str(), "org.bluez.Adapter1")
                .map_err(|e| e.to_string())?;
            p.call::<_, _, ()>("RemoveDevice", &(&d.path,))
                .map_err(|e| e.to_string())?;
            bluetooth()
                .map(|v| v.into_iter().map(Entry::Bluetooth).collect())
                .map_err(|e| e.to_string())
        }
        Job::Forget(Entry::Wifi(s)) => {
            wifi_remove(&s.ssid, true)?;
            run(Job::Scan(false))
        }
        Job::DisconnectWifi(s) => {
            wifi_remove(&s, false)?;
            run(Job::Scan(false))
        }
        Job::Scan(true) => {
            discover().map_err(|e| e.to_string())?;
            bluetooth()
                .map(|v| v.into_iter().map(Entry::Bluetooth).collect())
                .map_err(|e| e.to_string())
        }
        Job::Scan(false) => wifi()
            .map(|v| v.into_iter().map(Entry::Wifi).collect())
            .map_err(|e| e.to_string()),
        Job::Connect(Entry::Bluetooth(d), pin) => {
            bluetooth_action(&d, pin).map_err(|e| e.to_string())?;
            bluetooth()
                .map(|v| v.into_iter().map(Entry::Bluetooth).collect())
                .map_err(|e| e.to_string())
        }
        Job::Connect(Entry::Wifi(s), p) => {
            wifi_connect(&s.ssid, &p).map_err(|e| e.to_string())?;
            wifi()
                .map(|v| v.into_iter().map(Entry::Wifi).collect())
                .map_err(|e| e.to_string())
        }
    }
}

struct Agent {
    pin: String,
}
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    Rejected(String),
}
#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}
    fn cancel(&self) {}
    fn request_pin_code(
        &self,
        _device: zbus::zvariant::ObjectPath<'_>,
    ) -> Result<String, AgentError> {
        if self.pin.is_empty() || self.pin.len() > 16 {
            Err(AgentError::Rejected("PIN required".into()))
        } else {
            Ok(self.pin.clone())
        }
    }
    fn request_passkey(&self, _device: zbus::zvariant::ObjectPath<'_>) -> Result<u32, AgentError> {
        self.pin
            .parse::<u32>()
            .ok()
            .filter(|p| *p <= 999999)
            .ok_or_else(|| AgentError::Rejected("Passkey required".into()))
    }
    fn request_confirmation(
        &self,
        _device: zbus::zvariant::ObjectPath<'_>,
        passkey: u32,
    ) -> Result<(), AgentError> {
        if self.pin.len() == 6 && self.pin.parse::<u32>().ok() == Some(passkey) {
            Ok(())
        } else {
            Err(AgentError::Rejected(
                "Confirm the displayed passkey and retry".into(),
            ))
        }
    }
    fn request_authorization(
        &self,
        _device: zbus::zvariant::ObjectPath<'_>,
    ) -> Result<(), AgentError> {
        Err(AgentError::Rejected("Unsolicited pairing".into()))
    }
    fn authorize_service(
        &self,
        _device: zbus::zvariant::ObjectPath<'_>,
        _uuid: &str,
    ) -> Result<(), AgentError> {
        Err(AgentError::Rejected("Unsolicited service".into()))
    }
}
#[test]
fn pairing_pin() {
    let a = Agent {
        pin: "123456".into(),
    };
    let d = zbus::zvariant::ObjectPath::try_from("/test").unwrap();
    assert_eq!(a.request_passkey(d.clone()).unwrap(), 123456);
    assert!(a.request_confirmation(d.clone(), 123456).is_ok());
    assert!(a.request_confirmation(d, 123457).is_err());
}

fn matches_ssid(settings: &Settings, ssid: &str) -> bool {
    settings
        .get("802-11-wireless")
        .and_then(|s| s.get("ssid"))
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<u8>::try_from(v).ok())
        .is_some_and(|v| v == ssid.as_bytes())
}
fn wifi_remove(ssid: &str, forget: bool) -> Result<(), String> {
    let c = Connection::system().map_err(|e| e.to_string())?;
    let result = (|| -> zbus::Result<bool> {
        let root = Proxy::new(&c, NM, NM_PATH, NM)?;
        let mut found = false;
        if forget {
            let p = Proxy::new(
                &c,
                NM,
                "/org/freedesktop/NetworkManager/Settings",
                "org.freedesktop.NetworkManager.Settings",
            )?;
            let paths: Vec<OwnedObjectPath> = p.call("ListConnections", &())?;
            for path in paths {
                let p = Proxy::new(
                    &c,
                    NM,
                    path.as_str(),
                    "org.freedesktop.NetworkManager.Settings.Connection",
                )?;
                let settings: Settings = p.call("GetSettings", &())?;
                if matches_ssid(&settings, ssid) {
                    p.call::<_, _, ()>("Delete", &())?;
                    found = true;
                }
            }
        } else {
            let paths: Vec<OwnedObjectPath> = root.get_property("ActiveConnections")?;
            for path in paths {
                let p = Proxy::new(
                    &c,
                    NM,
                    path.as_str(),
                    "org.freedesktop.NetworkManager.Connection.Active",
                )?;
                let profile: OwnedObjectPath = p.get_property("Connection")?;
                let p = Proxy::new(
                    &c,
                    NM,
                    profile.as_str(),
                    "org.freedesktop.NetworkManager.Settings.Connection",
                )?;
                let settings: Settings = p.call("GetSettings", &())?;
                if matches_ssid(&settings, ssid) {
                    root.call::<_, _, ()>("DeactivateConnection", &(&path,))?;
                    found = true;
                }
            }
        }
        Ok(found)
    })()
    .map_err(|e| e.to_string())?;
    if result {
        Ok(())
    } else {
        Err("No matching Wi-Fi connection".into())
    }
}
#[test]
fn exact_wifi_identity() {
    let s = wifi_settings(b"network", "", 0, 0, 0).unwrap();
    assert!(matches_ssid(&s, "network"));
    assert!(!matches_ssid(&s, "Network"));
    assert!(!matches_ssid(&s, "net"));
    assert!(!matches_ssid(&Settings::new(), "network"));
}
fn bluetooth_power(on: bool) -> zbus::Result<()> {
    let c = Connection::system()?;
    let p = Proxy::new(&c, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager")?;
    let objects: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> =
        p.call("GetManagedObjects", &())?;
    for (path, ifs) in objects {
        if ifs.contains_key("org.bluez.Adapter1") {
            let p = Proxy::new(&c, "org.bluez", path.as_str(), "org.bluez.Adapter1")?;
            p.set_property("Powered", on)?;
        }
    }
    Ok(())
}

#[test]
fn saved_wifi_security() {
    let s = wifi_settings(b"test", "secret", 1, 0, 0x100).unwrap();
    assert!(compatible(&s, 1, 0, 0x100));
    assert!(!compatible(&s, 0, 0, 0));
    assert!(!compatible(&s, 1, 0, 0x400));
    let open = wifi_settings(b"test", "", 0, 0, 0).unwrap();
    assert!(compatible(&open, 0, 0, 0));
    assert!(!compatible(&open, 1, 0, 0x100));
}

#[cfg(test)]
mod nm_test {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    const DEV: &str = "/org/freedesktop/NetworkManager/Devices/1";
    const AP: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";
    const PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/1";
    const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
    fn path(s: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(s).unwrap()
    }
    struct Root(Arc<AtomicUsize>);
    #[zbus::interface(name = "org.freedesktop.NetworkManager")]
    impl Root {
        fn get_devices(&self) -> Vec<OwnedObjectPath> {
            vec![path(DEV)]
        }
        fn activate_connection(
            &self,
            profile: OwnedObjectPath,
            device: OwnedObjectPath,
            ap: OwnedObjectPath,
        ) -> OwnedObjectPath {
            assert_eq!(profile, path(PROFILE));
            assert_eq!(device, path(DEV));
            assert_eq!(ap, path(AP));
            self.0.fetch_add(1, Ordering::SeqCst);
            path(ACTIVE)
        }
    }
    struct Device;
    #[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
    impl Device {
        #[zbus(property)]
        fn device_type(&self) -> u32 {
            2
        }
    }
    struct Wireless;
    #[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
    impl Wireless {
        #[zbus(property)]
        fn active_access_point(&self) -> OwnedObjectPath {
            path(AP)
        }
        fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
            vec![path(AP)]
        }
    }
    struct AccessPoint;
    #[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
    impl AccessPoint {
        #[zbus(property)]
        fn ssid(&self) -> Vec<u8> {
            b"test".to_vec()
        }
        #[zbus(property)]
        fn flags(&self) -> u32 {
            1
        }
        #[zbus(property)]
        fn wpa_flags(&self) -> u32 {
            0
        }
        #[zbus(property)]
        fn rsn_flags(&self) -> u32 {
            0x100
        }
        #[zbus(property)]
        fn strength(&self) -> u8 {
            80
        }
    }
    struct Profiles;
    #[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
    impl Profiles {
        fn list_connections(&self) -> Vec<OwnedObjectPath> {
            vec![path(PROFILE)]
        }
    }
    struct Profile;
    #[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
    impl Profile {
        fn get_settings(&self) -> Settings {
            wifi_settings(b"test", "secret", 1, 0, 0x100).unwrap()
        }
    }
    struct Active(Arc<AtomicUsize>);
    #[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
    impl Active {
        #[zbus(property)]
        fn state(&self) -> u32 {
            self.0.load(Ordering::SeqCst) as u32
        }
    }
    #[test]
    fn saved_profile_activation() {
        if std::env::var_os("MY_WM_TEST_NM").is_none() {
            return;
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let state = Arc::new(AtomicUsize::new(2));
        let _service = zbus::blocking::connection::Builder::session()
            .unwrap()
            .name(NM)
            .unwrap()
            .serve_at(NM_PATH, Root(calls.clone()))
            .unwrap()
            .serve_at(DEV, Device)
            .unwrap()
            .serve_at(DEV, Wireless)
            .unwrap()
            .serve_at(AP, AccessPoint)
            .unwrap()
            .serve_at("/org/freedesktop/NetworkManager/Settings", Profiles)
            .unwrap()
            .serve_at(PROFILE, Profile)
            .unwrap()
            .serve_at(ACTIVE, Active(state.clone()))
            .unwrap()
            .build()
            .unwrap();
        let c = Connection::session().unwrap();
        let rows = wifi_rows(&c).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].connected && rows[0].secured);
        assert_eq!(rows[0].strength, 80);
        wifi_connect_on(&c, "test", "").unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(wifi_connect_on(&c, "missing", "").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        state.store(4, Ordering::SeqCst);
        assert_eq!(
            wifi_connect_on(&c, "test", "").unwrap_err(),
            "Connection failed"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn host_wireless_read_only() {
    if std::env::var_os("MY_WM_TEST_HOST_WIRELESS").is_none() {
        return;
    }
    let c = Connection::system().unwrap();
    let devices = wifi_devices(&c).unwrap();
    let rows = wifi_rows(&c).unwrap();
    let bt = bluetooth().unwrap();
    eprintln!("Wi-Fi adapters: {}, visible networks: {}, connected networks: {}, Bluetooth devices: {}, connected Bluetooth: {}",devices.len(),rows.len(),rows.iter().filter(|r|r.connected).count(),bt.len(),bt.iter().filter(|d|d.connected).count());
    assert!(!devices.is_empty());
    assert!(rows.iter().all(|r| r.strength <= 100));
    for row in rows.iter().filter(|r| r.connected) {
        let profiles = saved_profiles(&c, &row.ssid).unwrap();
        eprintln!("Connected network saved profiles: {}", profiles.len());
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Radio {
    pub batteries: HashMap<OwnedObjectPath, u8>,
    pub on: Option<bool>,
    pub label: String,
}
impl Radio {
    fn from_names(on: bool, names: Vec<String>) -> Self {
        let label = if !on {
            "Off".into()
        } else {
            match names.len() {
                0 => "Not connected".into(),
                1 => names[0].clone(),
                n => format!("{n} connected"),
            }
        };
        Self {
            on: Some(on),
            batteries: Default::default(),
            label,
        }
    }
}
pub fn radios() -> [Radio; 2] {
    let unavailable = || Radio {
        batteries: Default::default(),
        on: None,
        label: "Unavailable".into(),
    };
    let Ok(c) = Connection::system() else {
        return [unavailable(), unavailable()];
    };
    let wifi = (|| -> zbus::Result<Radio> {
        let on = Proxy::new(&c, NM, NM_PATH, NM)?.get_property::<bool>("WirelessEnabled")?;
        let mut names = vec![];
        if on {
            for dev in wifi_devices(&c)? {
                let ap: OwnedObjectPath = Proxy::new(
                    &c,
                    NM,
                    dev.as_str(),
                    "org.freedesktop.NetworkManager.Device.Wireless",
                )?
                .get_property("ActiveAccessPoint")?;
                if ap.as_str() != "/" {
                    let ssid: Vec<u8> = Proxy::new(
                        &c,
                        NM,
                        ap.as_str(),
                        "org.freedesktop.NetworkManager.AccessPoint",
                    )?
                    .get_property("Ssid")?;
                    names.push(String::from_utf8_lossy(&ssid).into_owned());
                }
            }
        }
        Ok(Radio::from_names(on, names))
    })()
    .unwrap_or_else(|_| unavailable());
    let bt = (|| -> zbus::Result<Radio> {
        let objects: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> =
            Proxy::new(&c, "org.bluez", "/", "org.freedesktop.DBus.ObjectManager")?
                .call("GetManagedObjects", &())?;
        let mut on = None;
        let mut names = vec![];
        let mut batteries = HashMap::new();
        for (path, obj) in &objects {
            if let Some(a) = obj.get("org.bluez.Adapter1") {
                on = Some(
                    on.unwrap_or(false)
                        || a.get("Powered")
                            .and_then(|v| bool::try_from(v).ok())
                            .unwrap_or(false),
                );
            }
            if let Some(d) = obj.get("org.bluez.Device1") {
                if d.get("Connected").and_then(|v| bool::try_from(v).ok()) == Some(true) {
                    let name = d
                        .get("Alias")
                        .and_then(|v| <&str>::try_from(v).ok())
                        .unwrap_or("Connected");
                    if let Some(level) = battery(obj) {
                        batteries.insert(path.clone(), level);
                        names.push(format!("{level}% · {name}"));
                    } else {
                        names.push(name.to_owned());
                    }
                }
            }
        }
        Ok(on
            .map(|on| {
                let count = names.len();
                let mut radio = Radio::from_names(on, names);
                if on && count > 1 && !batteries.is_empty() {
                    let mut levels = batteries.values().copied().collect::<Vec<_>>();
                    levels.sort_unstable();
                    radio.label = format!(
                        "{count} · {}",
                        levels
                            .iter()
                            .take(3)
                            .map(|p| format!("{p}%"))
                            .collect::<Vec<_>>()
                            .join(" / ")
                    );
                }
                radio.batteries = batteries;
                radio
            })
            .unwrap_or_else(unavailable))
    })()
    .unwrap_or_else(|_| unavailable());
    [wifi, bt]
}
impl Job {
    pub fn bluetooth(&self) -> bool {
        match self {
            Self::Scan(b) | Self::Power(b, _) => *b,
            Self::KnownDevices
            | Self::Trust(_)
            | Self::Connect(Entry::Bluetooth(_), _)
            | Self::Forget(Entry::Bluetooth(_)) => true,
            _ => false,
        }
    }
}
#[test]
fn radio_summary() {
    assert_eq!(Radio::from_names(true, vec!["Buds".into()]).label, "Buds");
    assert_eq!(
        Radio::from_names(true, vec!["A".into(), "B".into()]).label,
        "2 connected"
    );
    assert_eq!(Radio::from_names(false, vec![]).label, "Off");
}

#[test]
#[ignore = "starts real BlueZ discovery for five seconds"]
fn host_bluetooth_discovery() {
    discover().unwrap();
    let devices = bluetooth().unwrap();
    let radios = radios();
    for d in devices.iter().filter(|d| d.connected) {
        if let Some(p) = d.battery {
            assert!(Entry::Bluetooth(d.clone())
                .row()
                .1
                .contains(&format!("{p}% battery")));
            assert!(radios[1].batteries.contains_key(&d.path));
            eprintln!("Connected Bluetooth battery: {p}%");
        }
    }
}

#[test]
fn battery_rows() {
    let mut interfaces = HashMap::new();
    assert_eq!(battery(&interfaces), None);
    for value in [0u8, 62, 100, 101, 255] {
        interfaces.insert(
            "org.bluez.Battery1".into(),
            HashMap::from([("Percentage".into(), OwnedValue::from(value))]),
        );
        assert_eq!(battery(&interfaces), (value <= 100).then_some(value));
    }
    let mut d = Device {
        label: "Test".into(),
        path: OwnedObjectPath::try_from("/test").unwrap(),
        adapter: OwnedObjectPath::try_from("/adapter").unwrap(),
        connected: true,
        trusted: true,
        paired: true,
        battery: Some(0),
    };
    assert_eq!(
        Entry::Bluetooth(d.clone()).row().1,
        "Connected  ·  0% battery  ·  Trusted"
    );
    d.connected = false;
    assert!(!Entry::Bluetooth(d).row().1.contains('%'));
}
