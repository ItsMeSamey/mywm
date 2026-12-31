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
        0x64 => Some("/usr/bin/wikidict-gui"),
        _ => None,
    }
}

pub const QUICK_SIZE: &str = "440x320";

pub fn shortcut_command(keysym: u32, socket: &std::ffi::OsStr) -> Option<std::process::Command> {
    let mut command = client(shortcut_program(keysym)?, socket);
    if keysym == 0x64 {
        command.arg("--quick").env("MYWM_LAUNCH_FLOAT", QUICK_SIZE);
    }
    Some(command)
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
        let command = shortcut_command(u32::from(key), "wayland-test".as_ref()).unwrap();
        assert_eq!(command.get_program(), expected);
        assert_eq!(command.get_args().count(), 0);
    }
    let quick = shortcut_command(u32::from(b'd'), "wayland-test".as_ref()).unwrap();
    assert_eq!(quick.get_program(), "/usr/bin/wikidict-gui");
    assert!(quick.get_args().eq(["--quick"]));
    assert!(quick.get_envs().any(|(key, value)|
        key == "MYWM_LAUNCH_FLOAT" && value == Some("440x320".as_ref())));
    assert!(shortcut_command(u32::from(b't'), "wayland-test".as_ref()).is_none());
    assert_eq!(shortcut_program(u32::from(b'Q')), None);
    assert_eq!(shortcut_program(0x20), None);
}

pub fn matching<'a>(apps: &'a [App], query: &str) -> impl Iterator<Item = &'a App> {
    let needle = query.to_lowercase();
    apps.iter().filter(move |a| {
        if needle.is_empty() { return true; }
        // Unicode lowercasing may expand a character or depend on its neighbours.
        if !a.name.is_ascii() { return a.name.to_lowercase().contains(&needle); }
        a.name.as_bytes().windows(needle.len()).any(|part| {
            part[0].to_ascii_lowercase() == needle.as_bytes()[0]
                && part[1..].eq_ignore_ascii_case(&needle.as_bytes()[1..])
        })
    })
}

// Navigation only needs to know whether the requested index exists.
pub fn match_count_up_to(apps: &[App], query: &str, limit: usize) -> usize {
    if query.is_empty() { return apps.len().min(limit); }
    matching(apps, query).take(limit).count()
}

#[test]
fn search_preserves_unicode_case_and_catalog_order() {
    let apps = ["ViEw", "Viewer", "V!ew", "ΣΟΣ", "İmage", "Key", "VIEW", "écran"]
        .map(|name| App { name: name.into(), file: PathBuf::new(), icon: String::new() });
    for query in ["", "v", "VIEW", "eW", "!", "ος", "οσ", "i", "i\u{307}", "K", "K", "É", "longer than any name"] {
        let needle = query.to_lowercase();
        let expected = apps.iter().filter(|app| app.name.to_lowercase().contains(&needle));
        let count = expected.clone().count();
        assert!(matching(&apps, query).eq(expected), "{query:?}");
        for limit in 0..=apps.len()+1 {
            assert_eq!(match_count_up_to(&apps, query, limit), count.min(limit));
        }
    }
}

#[test]
#[ignore = "release launcher search benchmark"]
fn launcher_search_benchmark() {
    use std::{hint::black_box, time::Instant};
    let apps: Vec<_> = (0..1000).map(|i| App {
        name: format!("{} {i}", ["File Viewer", "Terminal", "Settings", "Photo Editor", "Écran"][i % 5]),
        file: PathBuf::new(), icon: String::new(),
    }).collect();
    let measure = |search: fn(&[App], &str) -> usize| {
        let start = Instant::now();
        let mut hits = 0;
        for _ in 0..200 {
            for q in ["v", "VIEW", "term", "zz", "é"] {
                hits += search(black_box(&apps), black_box(q));
            }
        }
        (hits, start.elapsed())
    };
    let old = measure(|apps, q| {
        let needle = q.to_lowercase();
        apps.iter().filter(|a| needle.is_empty() || a.name.to_lowercase().contains(&needle)).count()
    });
    let new = measure(|apps, q| matching(apps, q).count());
    assert_eq!(old.0, new.0);
    eprintln!("1M launcher name checks: baseline {:?}, optimized {:?}", old.1, new.1);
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
fn scan_apps_while(roots: &[PathBuf], desktop: &str, current: impl Fn() -> bool) -> Option<Vec<App>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for root in roots {
        let base = root.join("applications");
        let mut dirs = vec![base.clone()];
        while let Some(dir) = dirs.pop() {
            if !current() { return None; }
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if !current() { return None; }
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
    if !current() { return None; }
    out.sort_by_cached_key(|a| (a.name.to_lowercase(), a.file.clone()));
    current().then_some(out)
}

fn scan_apps(roots: &[PathBuf], desktop: &str) -> Vec<App> {
    scan_apps_while(roots, desktop, || true).unwrap()
}

pub fn apps() -> Vec<App> {
    scan_apps(&data_dirs(), &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

/// Cancel between directory entries. Partial scans cannot establish desktop
/// override precedence and must never replace the published catalog.
pub fn apps_while(current: impl Fn() -> bool) -> Option<Vec<App>> {
    scan_apps_while(&data_dirs(), &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(), current)
}

#[test]
fn superseded_catalog_scan_stops_without_publishing_partial_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = [tmp.path().to_owned()];
    let dir = tmp.path().join("applications");
    std::fs::create_dir(&dir).unwrap();
    for name in ["One", "Two", "Three"] {
        std::fs::write(dir.join(format!("{name}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n")).unwrap();
    }
    let checks = std::cell::Cell::new(0);
    let partial = scan_apps_while(&roots, "mywm", || {
        checks.set(checks.get() + 1);
        checks.get() < 3
    });
    assert!(partial.is_none());
    assert_eq!(checks.get(), 3);
    assert_eq!(scan_apps(&roots, "mywm").len(), 3);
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
// Launcher icons are a separate worker-owned cache. Opening the picker is
// the only refresh trigger; neither the renderer nor the notification cache
// performs filesystem work on a cache hit.
pub type LauncherIcons = Arc<std::collections::HashMap<String, Arc<tiny_skia::Pixmap>>>;
const LAUNCHER_ICON_LIMIT: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    dev: u64, ino: u64, len: u64, mode: u32,
    mtime: (i64, i64), ctime: (i64, i64),
}
impl FileStamp {
    fn read(path: &std::path::Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        Some(Self { dev:m.dev(), ino:m.ino(), len:m.len(), mode:m.mode(),
            mtime:(m.mtime(),m.mtime_nsec()), ctime:(m.ctime(),m.ctime_nsec()) })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IconFormat { Png, Svg }
#[derive(Clone, Debug, PartialEq, Eq)]
struct IconDirectory {
    path: PathBuf,
    format: IconFormat,
    stamp: FileStamp,
}
fn icon_directories(roots: &[PathBuf]) -> Vec<IconDirectory> {
    let mut dirs = Vec::new();
    let mut add = |path:PathBuf, format| {
        if let Some(stamp) = FileStamp::read(&path).filter(|s| s.mode & 0o170000 == 0o040000) {
            dirs.push(IconDirectory {path,format,stamp});
        }
    };
    // Keep the historical resolver's precedence: all raster candidates
    // before SVG fallback, root/theme/size ordering unchanged.
    for root in roots {
        for theme in ["hicolor", "Adwaita", "breeze", "breeze-dark"] {
            for size in [128,256,512,96,64,48,32,24,16] {
                add(root.join(format!("icons/{theme}/{size}x{size}/apps")),IconFormat::Png);
            }
        }
        add(root.join("pixmaps"),IconFormat::Png);
    }
    for root in roots {
        for theme in ["hicolor","breeze","Adwaita"] {
            for sub in ["scalable/apps","apps/48","apps/32"] {
                add(root.join(format!("icons/{theme}/{sub}")),IconFormat::Svg);
            }
        }
    }
    dirs
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct IconCandidate {
    path: PathBuf,
    format: IconFormat,
    stamp: Option<FileStamp>,
}
fn icon_candidates(name:&str, dirs:&[IconDirectory]) -> Vec<IconCandidate> {
    let path=PathBuf::from(name);
    if path.is_absolute() {
        return vec![IconCandidate {stamp:FileStamp::read(&path),path,format:IconFormat::Png}];
    }
    if name.is_empty() || name.contains('/') {return Vec::new();}
    dirs.iter().filter_map(|dir| {
        let ext=match dir.format {IconFormat::Png=>"png", IconFormat::Svg=>"svg"};
        let path=dir.path.join(format!("{name}.{ext}"));
        // Retain a dangling symlink as a candidate too: its target can
        // appear later without changing this directory's metadata.
        std::fs::symlink_metadata(&path).ok()?;
        Some(IconCandidate {stamp:FileStamp::read(&path),path,format:dir.format})
    }).collect()
}
fn refresh_candidates(old:&[IconCandidate]) -> Vec<IconCandidate> {
    old.iter().cloned().map(|mut candidate| {
        candidate.stamp=FileStamp::read(&candidate.path);
        candidate
    }).collect()
}
fn open_icon_file(path:&std::path::Path)->Option<(std::fs::File,usize)>{
    use std::os::unix::fs::OpenOptionsExt;
    let file=std::fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_NONBLOCK|libc::O_CLOEXEC|libc::O_NOCTTY)
        .open(path).ok()?;
    let meta=file.metadata().ok()?;
    (meta.is_file()&&meta.len()<=crate::ui::ICON_INPUT_LIMIT as u64).then_some((file,meta.len() as usize))
}
fn read_icon_bytes(mut source:impl std::io::Read,expected:usize)->Option<Vec<u8>>{
    // The fd's initial size is only a capacity hint. A concurrent grow
    // cannot exceed the explicit read limit or the retained byte budget.
    use std::io::Read;
    let limit=crate::ui::ICON_INPUT_LIMIT;
    let mut limited=source.by_ref().take((limit+1) as u64);
    let mut bytes=Vec::new();
    bytes.try_reserve_exact(expected.min(limit)).ok()?;
    let mut chunk=[0u8;32*1024];
    loop {
        let n=match limited.read(&mut chunk){
            Ok(n)=>n,Err(e) if e.kind()==std::io::ErrorKind::Interrupted=>continue,
            Err(_)=>return None,
        };
        if n==0{return Some(bytes);}
        if n>limit-bytes.len(){return None;}
        if n>bytes.capacity()-bytes.len(){
            let target=bytes.capacity().saturating_mul(2).max(bytes.len()+n).min(limit);
            bytes.try_reserve_exact(target-bytes.len()).ok()?;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
}
fn read_icon_file(path:&std::path::Path)->Option<Vec<u8>>{
    let (file,len)=open_icon_file(path)?;
    read_icon_bytes(file,len)
}
fn convert_svg_icon(path:&std::path::Path,size:u32)->Option<tiny_skia::Pixmap>{
    use std::process::Stdio;
    if size==0||size>512{return None;}
    // Keep the existing converter's path-relative resource semantics. This
    // is size admission, not a sandbox: a local writer can replace the SVG
    // after this check, and the converter has its own parser/resource limits.
    drop(open_icon_file(path)?);
    let dim=size.to_string();
    let mut child=std::process::Command::new("rsvg-convert")
        .args(["-w",&dim,"-h",&dim]).arg(path)
        .stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null())
        .spawn().ok()?;
    // Bound parent storage independently of conversion success. The fixed
    // render extent should be far smaller than the general icon input cap.
    let bytes=child.stdout.take().and_then(|pipe|read_icon_bytes(pipe,(size as usize)*(size as usize)*4));
    if bytes.is_none(){let _=child.kill();}
    let ok=child.wait().ok().is_some_and(|status|status.success());
    if ok{crate::ui::launcher_thumbnail(&bytes?,size)}else{None}
}
fn decode_candidates(candidates:&[IconCandidate],size:u32) -> Option<tiny_skia::Pixmap> {
    // Match the existing loader: first readable PNG shadows further PNGs
    // even if decoding fails; a corrupt PNG still permits SVG fallback.
    // Oversized or nonregular sources are not admitted as readable icons.
    let regular=|c:&IconCandidate| c.stamp.is_some_and(|s|s.mode & 0o170000 == 0o100000);
    if let Some(icon)=candidates.iter().filter(|c|c.format==IconFormat::Png && regular(c))
        .find_map(|c| read_icon_file(&c.path))
        .and_then(|b|crate::ui::launcher_thumbnail(&b,size)) {return Some(icon);}
    candidates.iter().filter(|c|c.format==IconFormat::Svg && regular(c))
        .find_map(|c|convert_svg_icon(&c.path,size))
}

struct CachedLauncherIcon {
    candidates: Vec<IconCandidate>,
    icon: Option<Arc<tiny_skia::Pixmap>>,
}
#[derive(Default)]
pub struct LauncherIconCache {
    dirs: Vec<IconDirectory>,
    entries: std::collections::HashMap<String,CachedLauncherIcon>,
    published: LauncherIcons,
    last_apps: Vec<App>,
    complete: bool,
}
impl LauncherIconCache {
    pub fn refresh(&mut self, apps:&[App], current:impl Fn()->bool) -> Option<LauncherIcons> {
        self.refresh_in(&data_dirs(),apps,current,|c|decode_candidates(c,112))
    }
    fn refresh_in(&mut self, roots:&[PathBuf], apps:&[App], current:impl Fn()->bool,
        mut decode:impl FnMut(&[IconCandidate])->Option<tiny_skia::Pixmap>) -> Option<LauncherIcons> {
        use std::collections::{HashMap,HashSet};
        let dirs=icon_directories(roots);
        let rediscover=dirs!=self.dirs;
        if !rediscover && self.complete && self.last_apps==apps {
            let mut unchanged=true;
            for entry in self.entries.values() {
                if !current(){return None;}
                if entry.candidates.iter().any(|c|FileStamp::read(&c.path)!=c.stamp) {
                    unchanged=false;break;
                }
            }
            if unchanged {return current().then(||self.published.clone());}
        }
        let mut complete=true;
        let mut entries=HashMap::new();
        let mut visible=HashMap::new();
        let mut seen=HashSet::new();
        let mut negative=0;
        for app in apps {
            if !current(){return None;}
            let name=&app.icon;
            if name.is_empty() || !seen.insert(name) {continue;}
            let previous=self.entries.get(name);
            let candidates=match previous {
                Some(old) if !rediscover => refresh_candidates(&old.candidates),
                _ => icon_candidates(name,&dirs),
            };
            let icon=match previous {
                Some(old) if old.candidates==candidates=>old.icon.clone(),
                _=>decode(&candidates).map(Arc::new),
            };
            if let Some(icon)=&icon {
                visible.insert(name.clone(),icon.clone());
            }
            // Bound cached misses separately; the catalog itself remains
            // unaffected and icons later in the list can still be found.
            if icon.is_some() || negative<LAUNCHER_ICON_LIMIT {
                negative+=usize::from(icon.is_none());
                entries.insert(name.clone(),CachedLauncherIcon{candidates,icon});
            } else {complete=false;}
            if visible.len()>=LAUNCHER_ICON_LIMIT {break;}
        }
        if !current(){return None;}
        // A cancelled generation must not advance directory fingerprints
        // and leave old candidate paths falsely marked current.
        self.dirs=dirs;
        self.entries=entries;
        self.complete=complete;
        if self.last_apps!=apps {self.last_apps=apps.to_vec();}
        if self.published.len()!=visible.len() || visible.iter().any(|(name,icon)|
            self.published.get(name).is_none_or(|old|!Arc::ptr_eq(old,icon))) {
            self.published=Arc::new(visible);
        }
        Some(self.published.clone())
    }
}

#[test]
fn launcher_icons_refresh_without_changing_desktop_entries() {
    use std::cell::Cell;
    use std::fs;
    let td=tempfile::tempdir().unwrap();
    let root=td.path().join("theme");
    let roots=[root.clone()];
    let svgdir=root.join("icons/hicolor/scalable/apps");
    let pngdir=root.join("icons/hicolor/128x128/apps");
    fs::create_dir_all(&svgdir).unwrap();
    let svg=|p:&std::path::Path,color:&str|fs::write(p,format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="{color}"/></svg>"#)).unwrap();
    let png=|p:&std::path::Path, color:[u8;3]| {
        let mut e=png::Encoder::new(fs::File::create(p).unwrap(),1,1);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&color).unwrap();
    };
    let one=svgdir.join("one.svg");
    svg(&one,"red");
    svg(&svgdir.join("two.svg"),"blue");
    let apps:Vec<_>=["one","two"].iter().map(|name|App{
        name:name.to_string(),file:root.join(format!("{name}.desktop")),icon:name.to_string()
    }).collect();
    let calls=Cell::new(0);
    let refresh=|cache:&mut LauncherIconCache|cache.refresh_in(&roots,&apps,||true,|c|{
        calls.set(calls.get()+1);decode_candidates(c,16)
    }).unwrap();
    let color=|row:&LauncherIcons,name:&str|row[name].data()[(8*16+8)*4..][..4].to_vec();
    let mut cache=LauncherIconCache::default();
    let first=refresh(&mut cache);
    assert_eq!(calls.get(),2);assert_eq!(color(&first,"one"),[255,0,0,255]);
    let warm=refresh(&mut cache);
    assert_eq!(calls.get(),2);assert!(Arc::ptr_eq(&warm,&first));
    let replacement=svgdir.join("new.svg");
    svg(&replacement,"lime");fs::rename(&replacement,&one).unwrap();
    let second=refresh(&mut cache);
    assert_eq!(calls.get(),3);assert_eq!(color(&second,"one"),[0,255,0,255]);
    assert!(Arc::ptr_eq(&first["two"],&second["two"]));
    // New higher-priority PNG directory and shadow icon; corrupt PNG then
    // removal must both agree with a newly constructed (cold) resolver.
    fs::create_dir_all(&pngdir).unwrap();
    let shadow=pngdir.join("one.png");
    png(&shadow,[0,0,255]);
    let cold_icon=||decode_candidates(&icon_candidates("one",&icon_directories(&roots)),16).unwrap()
        .data()[(8*16+8)*4..][..4].to_vec();
    let raster=refresh(&mut cache);
    assert_eq!(calls.get(),4);assert_eq!(color(&raster,"one"),[0,0,255,255]);
    assert_eq!(color(&raster,"one"),cold_icon());
    fs::write(&shadow,b"invalid PNG").unwrap();
    let fallback=refresh(&mut cache);
    assert_eq!(calls.get(),5);assert_eq!(color(&fallback,"one"),[0,255,0,255]);
    assert_eq!(color(&fallback,"one"),cold_icon());
    fs::remove_file(&shadow).unwrap();
    let removed=refresh(&mut cache);
    assert_eq!(calls.get(),6);assert_eq!(color(&removed,"one"),[0,255,0,255]);
    let cold=refresh(&mut LauncherIconCache::default());
    assert_eq!(calls.get(),8);assert_eq!(color(&removed,"one"),color(&cold,"one"));
    // A cancelled scan must not commit a new directory/candidate stamp.
    svg(&replacement,"red");fs::rename(&replacement,&one).unwrap();
    let still_current=Cell::new(true);
    let aborted_decodes=Cell::new(0);
    assert!(cache.refresh_in(&roots,&apps,||still_current.get(),|c|{
        aborted_decodes.set(aborted_decodes.get()+1);
        let icon=decode_candidates(c,16);
        still_current.set(false);
        icon
    }).is_none());
    assert_eq!(aborted_decodes.get(),1);
    assert!(Arc::ptr_eq(&cache.published,&removed));
    let resumed=refresh(&mut cache);
    assert_eq!(calls.get(),9);assert_eq!(color(&resumed,"one"),[255,0,0,255]);
}

#[test]
fn launcher_rejects_oversized_inputs_with_regular_fallback() {
    use std::io::Read;
    let temp=tempfile::tempdir().unwrap();
    let oversized=temp.path().join("too-big.png");
    std::fs::File::create(&oversized).unwrap()
        .set_len((crate::ui::ICON_INPUT_LIMIT+1) as u64).unwrap();
    // Admission rejects sparse and nonregular files before reading or
    // invoking the SVG converter; a lying/growing stream is bounded too.
    assert!(open_icon_file(&oversized).is_none());
    assert!(open_icon_file(temp.path()).is_none());
    assert!(read_icon_bytes(std::io::repeat(0).take((crate::ui::ICON_INPUT_LIMIT+1) as u64),0).is_none());
    let regular=temp.path().join("regular.png");
    let mut encoder=png::Encoder::new(std::fs::File::create(&regular).unwrap(),1,1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().unwrap().write_image_data(&[255,0,0]).unwrap();
    let candidates=[oversized,regular].map(|path|IconCandidate{
        stamp:FileStamp::read(&path),path,format:IconFormat::Png
    });
    let result=decode_candidates(&candidates,16).unwrap();
    assert_eq!(&result.data()[(8*16+8)*4..][..4],&[255,0,0,255]);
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
