//! Desktop entries and executable PATH search.
use std::{collections::BTreeSet, os::unix::fs::PermissionsExt, path::PathBuf};

pub fn commands(path: &std::ffi::OsStr) -> Vec<String> {
    let mut names = BTreeSet::new();
    for dir in std::env::split_paths(path) {
        if !dir.is_absolute() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            {
                if let Ok(name) = entry.file_name().into_string() {
                    names.insert(name);
                }
            }
        }
    }
    names.into_iter().collect()
}

pub fn search<'a>(commands: &'a [String], query: &str) -> Vec<&'a str> {
    let query = query.to_lowercase();
    commands
        .iter()
        .filter(|name| name.to_lowercase().contains(&query))
        .map(String::as_str)
        .collect()
}

pub fn resolve(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    std::env::split_paths(path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn case_insensitive_search() {
        assert_eq!(
            search(&["kitty".into(), "brave".into()], "KIT"),
            vec!["kitty"]
        );
    }
    #[test]
    fn no_path_traversal() {
        assert!(resolve("../bin/sh", std::ffi::OsStr::new("/usr/bin")).is_none());
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    counts: std::collections::BTreeMap<String, u32>,
}
impl Usage {
    pub fn record(&mut self, name: &str) {
        let n = self.counts.entry(name.into()).or_default();
        *n = n.saturating_add(1);
    }
    pub fn search<'a>(&self, commands: &'a [String], query: &str) -> Vec<&'a str> {
        let q = query.to_lowercase();
        let mut results = search(commands, &q);
        results.sort_by_cached_key(|name| {
            let lower = name.to_lowercase();
            let relevance = if q.is_empty() {
                0
            } else if lower == q {
                0
            } else if lower.starts_with(&q) {
                1
            } else {
                2
            };
            let count = self.counts.get(*name).copied().unwrap_or(0);
            // Each promotion requires twice as many launches as the preceding one.
            let tier = (count / 3 + 1).ilog2();
            (relevance, std::cmp::Reverse(tier), lower)
        });
        results
    }
}
#[cfg(test)]
mod usage_tests {
    use super::*;
    #[test]
    fn gradual_and_relevant() {
        let commands = vec!["alpha".into(), "beta".into(), "alphabet".into()];
        let mut u = Usage::default();
        u.record("beta");
        u.record("beta");
        assert_eq!(u.search(&commands, "")[0], "alpha");
        u.record("beta");
        assert_eq!(u.search(&commands, "")[0], "beta");
        for _ in 0..100 {
            u.record("alphabet");
        }
        assert_eq!(u.search(&commands, "alpha")[0], "alpha");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        crate::storage::save(&path, &u).unwrap();
        let restored: Usage = crate::storage::load(&path).unwrap();
        assert_eq!(restored.search(&commands, ""), u.search(&commands, ""));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub file: PathBuf,
    pub icon: String,
}
pub fn parse_app(file: PathBuf, s: &str) -> Option<App> {
    if file.file_name().is_some_and(|n| n == "lstopo.desktop") {
        return None;
    }
    let mut section = false;
    let mut name = "";
    let mut icon = "";
    let mut hidden = false;
    let mut app = false;
    let mut exec = false;
    for l in s.lines() {
        if l.starts_with('[') {
            section = l == "[Desktop Entry]";
            continue;
        }
        if !section {
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            let v = v.trim();
            match k.trim() {
                "Name" => name = v,
                "Icon" => icon = v,
                "Type" => app = v == "Application",
                "NoDisplay" | "Hidden" => hidden |= v == "true",
                "Exec" => exec |= !v.is_empty(),
                "DBusActivatable" => exec |= v == "true",
                _ => {}
            }
        }
    }
    if !app || hidden || !exec || name.is_empty() {
        return None;
    }
    Some(App {
        name: name.into(),
        file,
        icon: icon.into(),
    })
}
fn data_dirs() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute());
    if let Some(data) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|p| p.join(".local/share")))
    {
        roots.push(data);
    }
    if let Some(h) = home {
        roots.push(h.join(".local/share/flatpak/exports/share"));
    }
    if let Some(paths) = std::env::var_os("XDG_DATA_DIRS") {
        roots.extend(std::env::split_paths(&paths).filter(|p| p.is_absolute()));
    }
    for root in [
        "/usr/local/share",
        "/usr/share",
        "/var/lib/flatpak/exports/share",
        "/var/lib/snapd/desktop",
    ] {
        roots.push(root.into());
    }
    let mut seen = BTreeSet::new();
    roots.retain(|p| seen.insert(p.clone()));
    roots
}
fn scan_apps(roots: &[PathBuf]) -> Vec<App> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for root in roots {
        let base = root.join("applications");
        let mut dirs = vec![base.clone()];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    dirs.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ext| ext != "desktop") || !path.is_file() {
                    continue;
                }
                let id = path
                    .strip_prefix(&base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('/', "-");
                // Hidden overrides still shadow the lower-priority entry with this ID.
                if !seen.insert(id) {
                    continue;
                }
                if let Ok(contents) = std::fs::read_to_string(&path) {
                    if let Some(app) = parse_app(path, &contents) {
                        out.push(app);
                    }
                }
            }
        }
    }
    out.sort_by_cached_key(|a| (a.name.to_lowercase(), a.file.clone()));
    out
}
pub fn apps() -> Vec<App> {
    scan_apps(&data_dirs())
}
#[test]
fn nested_apps_and_overrides() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = [tmp.path().join("user"), tmp.path().join("system")];
    for root in &roots {
        std::fs::create_dir_all(root.join("applications/vendor")).unwrap();
    }
    let write = |i: usize, name: &str, body: &str| {
        std::fs::write(
            roots[i].join("applications").join(name),
            format!("[Desktop Entry]\nType=Application\nName={name}\n{body}"),
        )
        .unwrap()
    };
    write(0, "vendor/app.desktop", "Exec=browser --app-id=example");
    write(1, "vendor-app.desktop", "Exec=old");
    write(1, "masked.desktop", "Exec=old");
    write(0, "masked.desktop", "Hidden=true");
    write(1, "bus.desktop", "DBusActivatable=true");
    let found = scan_apps(&roots);
    assert_eq!(
        found.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["bus.desktop", "vendor/app.desktop"]
    );
}
// Keep compositor GPU overrides local. GLVND must select the Wayland client driver.
pub fn client(
    program: impl AsRef<std::ffi::OsStr>,
    socket: &std::ffi::OsStr,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.env("WAYLAND_DISPLAY", socket)
        .stdin(std::process::Stdio::null());
    for name in [
        "DISPLAY",
        "WAYLAND_SOCKET",
        "__EGL_VENDOR_LIBRARY_FILENAMES",
        "DRI_PRIME",
        "__NV_PRIME_RENDER_OFFLOAD",
        "__GLX_VENDOR_LIBRARY_NAME",
        "VK_DRIVER_FILES",
        "VK_ICD_FILENAMES",
        "__VK_LAYER_NV_optimus",
    ] {
        cmd.env_remove(name);
    }
    cmd
}
#[test]
fn explicit_socket_and_driver_selection() {
    let cmd = client("kitty", "wayland-qa".as_ref());
    let mut env = cmd.get_envs();
    assert!(cmd
        .get_envs()
        .any(|(k, v)| k == "WAYLAND_DISPLAY" && v == Some("wayland-qa".as_ref())));
    assert!(env.any(|(k, v)| k == "__EGL_VENDOR_LIBRARY_FILENAMES" && v.is_none()));
}
#[test]
fn desktop_entry() {
    let s = "[Desktop Entry]\nType=Application\nName=Browser\nExec=browser %U\nIcon=browser\n";
    assert_eq!(parse_app("a.desktop".into(), s).unwrap().name, "Browser");
    assert!(parse_app("lstopo.desktop".into(), s).is_none());
    assert!(parse_app("a.desktop".into(), &format!("{s}NoDisplay=true")).is_none());
}
pub fn icon_bytes(name: &str) -> Option<Vec<u8>> {
    if name.is_empty() {
        return None;
    }
    let p = PathBuf::from(name);
    if p.is_absolute() {
        return std::fs::read(p).ok();
    }
    if name.contains('/') {
        return None;
    }
    for root in data_dirs() {
        for theme in ["hicolor", "Adwaita", "breeze", "breeze-dark"] {
            for size in [128, 256, 512, 96, 64, 48, 32, 24, 16] {
                let path = root.join(format!("icons/{theme}/{size}x{size}/apps/{name}.png"));
                if let Ok(bytes) = std::fs::read(path) {
                    return Some(bytes);
                }
            }
        }
        if let Ok(bytes) = std::fs::read(root.join(format!("pixmaps/{name}.png"))) {
            return Some(bytes);
        }
    }
    None
}
pub fn cached_icon(name: &str, size: u32) -> Option<tiny_skia::Pixmap> {
    thread_local! {static ICONS:std::cell::RefCell<std::collections::HashMap<(String,u32),Option<tiny_skia::Pixmap>>>=Default::default();}
    ICONS.with(|cache| {
        let mut c = cache.borrow_mut();
        let key = (name.to_owned(), size);
        if let Some(v) = c.get(&key) {
            return v.clone();
        }
        let mut icon = icon_bytes(name).and_then(|b| crate::ui::thumbnail(&b, size));
        if icon.is_none() && !name.contains('/') && !name.is_empty() {
            'roots: for root in data_dirs() {
                for theme in ["hicolor", "breeze", "Adwaita"] {
                    for sub in ["scalable/apps", "apps/48", "apps/32"] {
                        let path = root.join(format!("icons/{theme}/{sub}/{name}.svg"));
                        if std::path::Path::new(&path).is_file() {
                            if let Ok(o) = std::process::Command::new("rsvg-convert")
                                .args(["-w", &size.to_string(), "-h", &size.to_string()])
                                .arg(path)
                                .output()
                            {
                                if o.status.success() {
                                    icon = crate::ui::thumbnail(&o.stdout, size);
                                }
                            }
                            if icon.is_some() {
                                break;
                            }
                        }
                    }
                    if icon.is_some() {
                        break 'roots;
                    }
                }
            }
        }
        if c.len() >= 256 {
            c.clear();
        }
        c.insert(key, icon.clone());
        icon
    })
}
