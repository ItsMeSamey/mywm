use std::collections::HashMap;
use zbus::zvariant::OwnedValue;
struct Settings;
fn setting(namespace: &str, key: &str) -> Option<OwnedValue> {
    match (namespace, key) {
        ("org.freedesktop.appearance", "color-scheme") => Some(1u32.into()),
        ("org.freedesktop.appearance", "contrast") => Some(0u32.into()),
        ("org.freedesktop.appearance", "accent-color") => {
            OwnedValue::try_from(zbus::zvariant::Value::from((136. / 255., 197. / 255., 1.0))).ok()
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
        .name("org.freedesktop.impl.portal.desktop.mywm")?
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
        (136. / 255., 197. / 255., 1.)
    );
    assert_eq!(u32::try_from(&values[ns]["color-scheme"]).unwrap(), 1);
}

// A private dbus-run-session must never change the live desktop's user units.
fn user_bus(address: Option<&str>, runtime: &str) -> bool {
    address.is_none_or(|a| a.split(',').next() == Some(format!("unix:path={runtime}/bus").as_str()))
}
pub fn activate() {
    use std::{env, process::Command};
    let Ok(runtime) = env::var("XDG_RUNTIME_DIR") else {
        return;
    };
    let systemd = user_bus(
        env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref(),
        &runtime,
    );
    let mut update = Command::new("dbus-update-activation-environment");
    if systemd {
        update.arg("--systemd");
    }
    let result = update
        .args(["WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"])
        .args(crate::SESSION_THEME.iter().map(|(key, _)| key))
        .status();
    if !matches!(result,Ok(s) if s.success()) {
        eprintln!("portal environment update failed: {result:?}");
        return;
    }
    if systemd {
        // The broker can outlive the old compositor and retain stale proxies.
        // Restart installed chooser backends before the broker.
        let mut services = Vec::new();
        for (backend, service) in [
            ("gtk", "xdg-desktop-portal-gtk.service"),
            ("kde", "plasma-xdg-desktop-portal-kde.service"),
            ("kde", "xdg-desktop-portal-kde.service"),
        ] {
            if std::path::Path::new(&format!(
                "/usr/share/xdg-desktop-portal/portals/{backend}.portal"
            ))
            .exists()
                && Command::new("systemctl")
                    .args(["--user", "cat", service])
                    .output()
                    .is_ok_and(|o| o.status.success())
            {
                services.push(service);
            }
        }
        services.push("xdg-desktop-portal.service");
        for service in services {
            let result = Command::new("systemctl")
                .args(["--user", "restart", service])
                .status();
            if !matches!(result,Ok(s) if s.success()) {
                eprintln!("portal restart {service}: {result:?}");
            }
        }
    }
}
#[test]
fn private_bus_is_isolated() {
    let r = "/run/user/1000";
    assert!(user_bus(Some("unix:path=/run/user/1000/bus,guid=abc"), r));
    assert!(!user_bus(Some("unix:path=/tmp/dbus-private"), r));
    assert!(!user_bus(Some("unix:path=/run/user/1001/bus"), r));
}
