//! Desktop application discovery and launch.
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{atomic::{AtomicU64, Ordering}, Arc},
};

/// A menu-open refresh is authoritative only after its own list scan arrives.
/// A bounded wake channel can coalesce requests; the worker reads the latest
/// wanted generation rather than treating a queued wake as an old snapshot.
#[derive(Default)]
pub struct RefreshFence {
    wanted: Arc<AtomicU64>,
    shown: u64,
}
impl RefreshFence {
    pub fn worker_generation(&self) -> Arc<AtomicU64> {
        self.wanted.clone()
    }
    pub fn ready(&self) -> bool {
        self.wanted.load(Ordering::Acquire) == self.shown
    }
    /// Returns true when a previously visible catalog becomes non-actionable.
    pub fn request(&self) -> bool {
        let was_ready = self.ready();
        self.wanted.fetch_add(1, Ordering::Release);
        was_ready
    }
    pub fn publish(&mut self, generation: u64) -> bool {
        if generation != self.wanted.load(Ordering::Acquire) {
            return false;
        }
        self.shown = generation;
        true
    }
    pub fn accepts_icons(&self, generation: u64) -> bool {
        self.ready() && generation == self.shown
    }
    /// Never expose a previous snapshot while the new request is pending.
    pub fn items<'a, T>(&self, items: &'a [T]) -> &'a [T] {
        if self.ready() { items } else { &[] }
    }
}

/// Built-in unmodified Super-key application launch targets.
pub fn shortcut_program(keysym: u32) -> Option<&'static str> {
    match keysym {
        0x71 => Some("myterm"),
        0x62 => Some("brave"),
        0x65 => Some("myfm"),
        0x76 => Some("myvid"),
        0x6e => Some("myted"),
        _ => None,
    }
}

#[test]
fn native_application_shortcuts() {
    for (key, expected) in [
        (b'q', "myterm"),
        (b'e', "myfm"),
        (b'v', "myvid"),
        (b'n', "myted"),
        (b'b', "brave"),
    ] {
        let program = shortcut_program(u32::from(key)).unwrap();
        assert_eq!(program, expected);
        let command = client(program, "wayland-test".as_ref());
        assert_eq!(command.get_program(), expected);
    }
    assert_eq!(shortcut_program(u32::from(b'Q')), None);
    assert_eq!(shortcut_program(0x20), None);
}

pub fn matching<'a>(apps: &'a [App], query: &str) -> impl Iterator<Item = &'a App> {
    let needle = query.to_lowercase();
    apps.iter()
        .filter(move |a| needle.is_empty() || a.name.to_lowercase().contains(&needle))
}

#[test]
fn only_display_names_are_searchable() {
    let apps = [parse_app(
        "tool.desktop".into(),
        "[Desktop Entry]\nType=Application\nName=Photo Viewer\nExec=hidden-binary",
    )
    .unwrap()];
    assert_eq!(matching(&apps, "VIEW").count(), 1);
    assert_eq!(matching(&apps, "hidden-binary").count(), 0);
    assert_eq!(matching(&apps, "tool.desktop").count(), 0);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub file: PathBuf,
    pub icon: String,
}
pub fn parse_app(file: PathBuf, s: &str) -> Option<App> {
    parse_app_for_desktop(file, s, &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}
// Desktop Entry Specification: consider colon-separated session desktop
// tokens in order; the first matching OnlyShowIn/NotShowIn token decides.
// Both key lists are semicolon-separated, case-sensitive desktop names.
fn show_for_desktop(only: Option<&str>, not: Option<&str>, desktops: &str) -> bool {
    let contains = |list: Option<&str>, desktop: &str| {
        list.is_some_and(|list| list.split(';').any(|name| name == desktop))
    };
    for desktop in desktops.split(':').filter(|name| !name.is_empty()) {
        // A desktop name appearing in both lists is invalid; fail closed.
        if contains(not, desktop) { return false; }
        if contains(only, desktop) { return true; }
    }
    only.is_none()
}

fn parse_app_for_desktop(file: PathBuf, s: &str, desktop: &str) -> Option<App> {
    if file.file_name().is_some_and(|n| n == "lstopo.desktop") {
        return None;
    }
    let mut section = false;
    let mut name = "";
    let mut icon = "";
    let mut hidden = false;
    let mut app = false;
    let mut exec = false;
    let mut only = None;
    let mut not = None;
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
                "OnlyShowIn" => only = Some(v),
                "NotShowIn" => not = Some(v),
                "Exec" => exec |= !v.is_empty(),
                "DBusActivatable" => exec |= v == "true",
                _ => {}
            }
        }
    }
    if !app || hidden || !exec || name.is_empty() || !show_for_desktop(only, not, desktop) {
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
fn scan_apps(roots: &[PathBuf], desktop: &str) -> Vec<App> {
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
                    if let Some(app) = parse_app_for_desktop(path, &contents, desktop) {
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
    scan_apps(&data_dirs(), &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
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
    let found = scan_apps(&roots, "mywm");
    assert_eq!(
        found.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["bus.desktop", "vendor/app.desktop"]
    );
}
#[test]
fn desktop_visibility_and_refresh_fence() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = [tmp.path().join("xdg-user"), tmp.path().join("xdg-system")];
    for root in &roots {
        std::fs::create_dir_all(root.join("applications")).unwrap();
    }
    let write = |root: usize, name: &str, body: &str| {
        std::fs::write(
            roots[root].join("applications").join(name),
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=fixture-never-run\n{body}"),
        ).unwrap();
    };
    write(1, "ordinary.desktop", "");
    write(1, "later-hidden.desktop", "");
    write(1, "native.desktop", "OnlyShowIn=mywm;Other;");
    write(1, "other.desktop", "OnlyShowIn=Other;");
    write(1, "case.desktop", "OnlyShowIn=MYWM;");
    write(1, "excluded.desktop", "NotShowIn=mywm;");
    write(1, "empty.desktop", "OnlyShowIn=;");
    write(1, "ordered.desktop", "OnlyShowIn=Other;\nNotShowIn=mywm;");
    let names = |apps: &[App]| apps.iter().map(|a| a.name.clone()).collect::<Vec<_>>();
    let mut catalog = scan_apps(&roots, "mywm:Other");
    assert_eq!(names(&catalog), ["later-hidden.desktop", "native.desktop", "ordinary.desktop", "other.desktop"]);
    assert!(names(&scan_apps(&roots, "Other:mywm")).contains(&"ordered.desktop".into()));
    assert!(names(&scan_apps(&roots, "MYWM")).contains(&"case.desktop".into()));
    assert!(!names(&scan_apps(&roots, "")).contains(&"native.desktop".into()));

    let mut fence = RefreshFence::default();
    let generation = fence.worker_generation();
    assert!(fence.items(&catalog).iter().any(|a| a.name == "later-hidden.desktop"));
    // The user override changes after the old scan. On reopen, no stale
    // row may be matched/activated while the worker has not returned.
    write(0, "later-hidden.desktop", "Hidden=true");
    write(0, "ordinary.desktop", "OnlyShowIn=Other;");
    assert!(fence.request());
    let old = generation.load(Ordering::Acquire);
    assert!(fence.items(&catalog).is_empty());
    assert!(!fence.request()); // another reopen coalesces while pending
    assert!(!fence.publish(old));
    assert!(fence.items(&catalog).is_empty());
    catalog = scan_apps(&roots, "mywm");
    let current = generation.load(Ordering::Acquire);
    assert!(fence.publish(current));
    assert_eq!(names(fence.items(&catalog)), ["native.desktop"]);
    assert!(!fence.accepts_icons(old));
    assert!(fence.accepts_icons(current));
    // A catalog that did not change must still acknowledge a new request.
    assert!(fence.request());
    assert!(fence.items(&catalog).is_empty());
    assert!(fence.publish(generation.load(Ordering::Acquire)));
    assert_eq!(names(fence.items(&catalog)), ["native.desktop"]);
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
        let icon = load_icon(name, size);
        if c.len() >= 256 {
            c.clear();
        }
        c.insert(key, icon.clone());
        icon
    })
}

pub fn load_icon(name: &str, size: u32) -> Option<tiny_skia::Pixmap> {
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
    icon
}
