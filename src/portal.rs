use std::collections::HashMap;
use zbus::zvariant::OwnedValue;
struct Settings;
fn setting(namespace: &str, key: &str) -> Option<OwnedValue> {
    match (namespace, key) {
        ("org.freedesktop.appearance", "color-scheme") => Some(1u32.into()),
        ("org.freedesktop.appearance", "contrast") => Some(0u32.into()),
        ("org.freedesktop.appearance", "accent-color") => {
            OwnedValue::try_from(zbus::zvariant::Value::from((150. / 255., 184. / 255., 1.0))).ok()
        }
        _ => None,
    }
}
#[zbus::interface(name = "org.freedesktop.impl.portal.Settings")]
impl Settings {
    #[zbus(property, name = "version")]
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
                ["color-scheme", "contrast", "accent-color"]
                    .into_iter()
                    .filter_map(|key| setting(ns, key).map(|value| (key.into(), value)))
                    .collect(),
            )])
        } else {
            HashMap::new()
        }
    }
}
pub fn serve(cast: crate::cast::Portal) -> zbus::Result<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session()?
        .name("org.freedesktop.impl.portal.desktop.my_wm")?
        .serve_at("/org/freedesktop/portal/desktop", Settings)?
        .serve_at("/org/freedesktop/portal/desktop", cast)?
        .build()
}

#[test]
fn appearance_matches_panel() {
    let values = Settings.read_all(vec!["org.freedesktop.*".into()]);
    let ns = "org.freedesktop.appearance";
    let accent = values[ns]["accent-color"].try_clone().unwrap();
    assert_eq!(
        <(f64, f64, f64)>::try_from(accent).unwrap(),
        (150. / 255., 184. / 255., 1.)
    );
    assert_eq!(u32::try_from(&values[ns]["color-scheme"]).unwrap(), 1);
}
