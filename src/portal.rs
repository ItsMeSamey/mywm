use std::collections::HashMap;
use zbus::zvariant::OwnedValue;
struct Settings;
fn setting(namespace: &str, key: &str) -> Option<OwnedValue> {
    match (namespace, key) {
        ("org.freedesktop.appearance", "color-scheme") => Some(1u32.into()),
        _ => None,
    }
}
#[zbus::interface(name = "org.freedesktop.impl.portal.Settings")]
impl Settings {
    #[zbus(property)]
    fn version(&self) -> u32 {
        2
    }
    fn read(&self, namespace: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
        setting(namespace, key)
            .ok_or_else(|| zbus::fdo::Error::UnknownProperty(format!("{namespace}.{key}")))
    }
    fn read_all(&self, namespaces: Vec<String>) -> HashMap<String, HashMap<String, OwnedValue>> {
        let ns = "org.freedesktop.appearance";
        if namespaces.is_empty()
            || namespaces.iter().any(|n| {
                n == ns || n == "*" || n.strip_suffix('*').is_some_and(|p| ns.starts_with(p))
            })
        {
            HashMap::from([(
                ns.into(),
                HashMap::from([("color-scheme".into(), setting(ns, "color-scheme").unwrap())]),
            )])
        } else {
            HashMap::new()
        }
    }
}
pub fn serve() -> zbus::Result<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session()?
        .name("org.freedesktop.impl.portal.desktop.my_wm")?
        .serve_at("/org/freedesktop/portal/desktop", Settings)?
        .build()
}
