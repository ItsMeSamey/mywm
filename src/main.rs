#![allow(irrefutable_let_patterns)]

mod auth;
mod background;
mod blur_compute;
mod cast;
mod clipboard_access;
mod clipboard_capture;
mod selection_transfer;
mod config;
mod ddc;
#[cfg(debug_assertions)]
mod diagnostics;
mod drag;
mod cursor;
mod gesture;
mod focus_policy;
mod popup_handoff;
mod handlers;
mod media;
mod panel;
mod portal;
mod protocol_feedback;
mod wireless;

mod control_queue;
mod audio_watch;
mod grabs;
mod input;
mod pointer_protocol;
mod ime_connection;
mod ipc;
mod window_control;
mod ipc_input;
mod layout;
mod resize_limits;
mod logind;
mod native;
mod render;
mod scheduler;
mod foreground_qos;
mod shm;
mod hidden_imports;
mod pending_imports;
mod state;
mod session_domain;
mod client_writes;
// Also lets the exact helper be exercised against direct retained backend
// and calloop libraries without linking the compositor.
mod write_deps { pub(crate) use smithay::reexports::{calloop,wayland_server}; }
mod resource_identity;
mod domain_focus;
mod domain_seats;
mod domain_key_ledger;
mod domain_outputs;
mod isolated_runtime;
mod isolated_focus_runtime;
mod domain_dnd;
mod domain_selection;
#[cfg(debug_assertions)]
mod debug_render_harness;
#[cfg(debug_assertions)]
mod debug_drag_frame;
mod typing;
mod transient;
mod visibility;
mod winit;

use smithay::reexports::{
    calloop::EventLoop,
    wayland_server::{Display, DisplayHandle},
};
pub use state::MyWm;

pub struct CalloopData {
    state: MyWm,
    display_handle: DisplayHandle,
}

#[derive(Debug)]
enum StartupMode {
    Normal,
    Command(String, Vec<String>),
    #[cfg(debug_assertions)]
    Fixture,
    #[cfg(debug_assertions)]
    PreviewUi,
    #[cfg(debug_assertions)]
    PreviewPanel,
    #[cfg(debug_assertions)]
    PreviewSettings,
    #[cfg(debug_assertions)]
    PreviewLock,
    #[cfg(debug_assertions)]
    PreviewCapture,
}

fn startup_mode(args: impl Iterator<Item=String>) -> Result<StartupMode, String> {
    let args:Vec<_>=args.collect();
    #[cfg(debug_assertions)]
    let native=args.iter().any(|a|a=="--native");
    #[cfg(debug_assertions)]
    let ordinary_services=args.iter().any(|a|a=="--with-portal"||a=="--with-notifications");
    let mut args = args.into_iter().filter(|a| a != "--with-notifications" && a != "--native" && a != "--with-portal");
    let Some(flag) = args.next() else { return Ok(StartupMode::Normal); };
    Ok(match flag.as_str() {
        "--command" | "-c" => StartupMode::Command(args.next().ok_or("missing program")?, args.collect()),
        #[cfg(debug_assertions)]
        "--preview-ui" => StartupMode::PreviewUi,
        #[cfg(debug_assertions)]
        "--preview-panel" => StartupMode::PreviewPanel,
        #[cfg(debug_assertions)]
        "--preview-settings" => StartupMode::PreviewSettings,
        #[cfg(debug_assertions)]
        "--preview-lock" => StartupMode::PreviewLock,
        #[cfg(debug_assertions)]
        "--preview-capture" | "--test-capture" => StartupMode::PreviewCapture,
        #[cfg(debug_assertions)]
        "--test-data-control" | "--test-cursor" => StartupMode::Fixture,
        #[cfg(debug_assertions)]
        "--test-drag-frame" => {
            if native||ordinary_services||std::env::var_os("MYWM_TEST_DRAG_FRAME_FD").is_none()||args.next().is_some(){
                return Err("private drag frame fixture requires inherited socket and no native session".into());
            }
            crate::debug_drag_frame::private_environment().map_err(|e|e.to_string())?;
            StartupMode::Fixture
        }
        #[cfg(debug_assertions)]
        "--test-render-node" => {
            if native||std::env::var_os("MYWM_TEST_RENDER_NODE").is_none()||args.next().is_some(){return Err("private render-node fixture requires explicit render node and no native session".into());}
            StartupMode::Fixture
        }
        #[cfg(debug_assertions)]
        "--test-isolated-domains" => {
            if native{return Err("isolated domain fixture requires nested private session".into());}
            if let Some(extra)=args.next(){
                if extra!="--test-ime-private" || args.next().is_some()
                    || std::env::var_os("MYWM_PRIVATE_IME_FIXTURE").as_deref()!=Some(std::ffi::OsStr::new("1"))
                    ||std::env::var_os("MYWM_PRIVATE_IME_SERVER_FD").is_none(){return Err("isolated IME requires explicit inherited nested endpoint".into());}
            }
            StartupMode::Fixture
        }
        #[cfg(debug_assertions)]
        "--test-ime-private" => {
            // This mode never grants an ordinary/native client a trusted
            // provider endpoint. Reject invalid capability before startup.
            if native
                || std::env::var_os("MYWM_PRIVATE_IME_FIXTURE").as_deref()!=Some(std::ffi::OsStr::new("1"))
                || std::env::var_os("MYWM_PRIVATE_IME_SERVER_FD").is_none() || args.next().is_some_and(|extra|extra!="--test-isolated-domains"||args.next().is_some())
            { return Err("private IME fixture requires an inherited nested endpoint".into()); }
            StartupMode::Fixture
        }
        _ => return Err(format!("unsupported startup option {flag:?}; see --help")),
    })
}

#[test]
fn startup_parser_keeps_normal_modes_and_gates_developer_options() {
    let parse = |args: &[&str]| startup_mode(args.iter().map(|v| v.to_string()));
    assert!(matches!(parse(&[]), Ok(StartupMode::Normal)));
    assert!(matches!(parse(&["--native", "--with-portal"]), Ok(StartupMode::Normal)));
    assert!(matches!(parse(&["--native", "--command", "example", "arg"]),
        Ok(StartupMode::Command(p, a)) if p=="example" && a==["arg"]));
    assert!(parse(&["--command"]).is_err());
    assert!(parse(&["--unknown"]).unwrap_err().contains("--unknown"));
    for arg in ["--preview-ui","--preview-lock","--test-cursor","--test-data-control","--test-capture","--test-isolated-domains"] {
        assert_eq!(parse(&[arg]).is_ok(), cfg!(debug_assertions), "{arg}");
    }
    assert!(parse(&["--native","--test-isolated-domains"]).is_err());
    assert!(parse(&["--native","--test-render-node"]).is_err());
    assert!(parse(&["--native","--test-drag-frame"]).is_err());
    #[cfg(not(debug_assertions))]
    assert!(parse(&["--test-drag-frame"]).is_err());
    assert!(parse(&["--test-isolated-domains","--unknown"]).is_err());
    assert!(parse(&["--test-isolated-domains","--test-isolated-domains"]).is_err());
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(debug_assertions)]
    if std::env::args().nth(1).as_deref()==Some("--status-notifier-test-host"){
        return background::fixture_host();
    }

    #[cfg(target_env = "gnu")]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none()
        && std::env::var_os("GLIBC_TUNABLES").is_none()
    {
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        // Many service threads spend their time blocked. Four arenas limit
        // virtual reservations without serializing active renderer workers.
        unsafe {
            mallopt(-8, 4);
        } // glibc M_ARENA_MAX
    }
    // tty1 grants the compositor CAP_WAKE_ALARM. Keep it effective here,
    // but never pass ambient privileges to exec'd clients. Otherwise the
    // unprivileged portal cannot inspect their /proc/<pid>/root.
    // SAFETY: PR_CAP_AMBIENT_CLEAR_ALL takes no pointer arguments.
    if unsafe {
        libc::prctl(
            libc::PR_CAP_AMBIENT,
            libc::PR_CAP_AMBIENT_CLEAR_ALL,
            0,
            0,
            0,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    if let Some(result) = foreground_qos::launch_helper() {
        return result.map_err(Into::into);
    }
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(env_filter).init();
    } else {
        tracing_subscriber::fmt().init();
    }

    match std::env::args().nth(1).as_deref() {
        Some("-h" | "--help") => {
            println!("Usage: mywm [--native] [--command PROGRAM [ARGS...]]\n       mywm --gpu-info | --notification-service | --version\n       mywm cli --help");
            #[cfg(debug_assertions)]
            println!("Debug-only: mywm --diagnostics");
            return Ok(());
        }
        Some("ctl" | "cli") => {
            return ipc::cli(&std::env::args().nth(2).unwrap_or_else(|| "--help".into()))
        }
        Some("--mcp") => return Err("Use mywm cli --help".into()),
        #[cfg(debug_assertions)]
        Some("--diagnostics") => return diagnostics::report(),
        Some("-V" | "--version") => {
            println!("mywm {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        _ => {}
    }
    if std::env::args().nth(1).as_deref() == Some("--gpu-info") {
        let cards = mywm::gpu::discover(std::path::Path::new("/sys/class/drm"))?;
        for card in &cards {
            println!("{card:?}");
        }
        let profile = std::env::var("GPU_PRIMARY").unwrap_or_else(|_| "nvidia".into());
        let selected =
            mywm::gpu::choose(&cards, &profile).ok_or("no connected output for GPU profile")?;
        println!("Selected: {}", selected.path.display());
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--notification-service") {
        let path = std::env::var_os("XDG_STATE_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".local/state"))
            })
            .ok_or("no state directory")?
            .join("mywm/notifications.json");
        let _connection = mywm::notifications::NotificationService::new(path)?.serve()?;
        loop {
            std::thread::park();
        }
    }

    // Reject unknown and disabled developer options before opening any display,
    // registering IPC or evaluating provider startup.
    let startup = startup_mode(std::env::args().skip(1))?;
    // Qt 6 reads this once on its first raster fill. Prime it before workers
    // start, then restore the environment so launched Qt apps keep their defaults.
    #[cfg(feature = "qt-menu")]
    if std::env::var_os("QT_NO_GUI_THREADPOOL").is_none() {
        std::env::set_var("QT_NO_GUI_THREADPOOL", "1");
        let mut probe = tiny_skia::Pixmap::new(8, 128).unwrap();
        qt_menu::rect(&mut probe, [0., 0., 8., 128., 3.], 1., [0, 0, 0, 128]);
        std::env::remove_var("QT_NO_GUI_THREADPOOL");
    }

    if std::env::args().any(|a| a == "--native") {
        // Avoid loading Mesa and LLVM alongside the proprietary NVIDIA EGL driver.
        let vendor = "/usr/share/glvnd/egl_vendor.d/10_nvidia.json";
        if std::env::var_os("__EGL_VENDOR_LIBRARY_FILENAMES").is_none()
            && std::path::Path::new(vendor).is_file()
            && std::env::var("GPU_PRIMARY").unwrap_or_else(|_| "nvidia".into()) == "nvidia"
            && std::path::Path::new("/sys/module/nvidia_drm").exists()
        {
            std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", vendor);
        }
        std::env::set_var("XDG_CURRENT_DESKTOP", "mywm");
        std::env::set_var("XDG_SESSION_TYPE", "wayland");
        for (key, value) in SESSION_THEME {
            if std::env::var_os(key).is_none(){std::env::set_var(key, value);}
        }
        // The generic Qt theme does not consume org.freedesktop.appearance
        // on a standalone compositor. The Qt portal adapter supplies the
        // system preference without choosing GTK, a fixed style or colors.
        // Preserve an explicit caller-selected QPA theme, including empty.
        let selected = session_qt_theme(
            std::env::var_os("QT_QPA_PLATFORMTHEME").as_deref(),
            qt_portal_plugin_available(),
        );
        if let Some(theme) = selected {
            std::env::set_var("QT_QPA_PLATFORMTHEME", theme);
            std::env::set_var("MYWM_QT_THEME_DEFAULT", theme);
        } else {
            // Clear a previous session marker in both launch and activation
            // environments. It is not a user setting.
            std::env::set_var("MYWM_QT_THEME_DEFAULT", "");
        }
        if std::env::var_os("XCURSOR_THEME").is_none(){
            std::env::set_var("XCURSOR_THEME","breeze_cursors");
        }
    }
    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;

    let display: Display<MyWm> = Display::new()?;
    let display_handle = display.handle();
    let mut state = MyWm::new(&mut event_loop, display);
    if state.isolation_enabled(){state.init_physical_keyboard()?;}

    let mut data = CalloopData {
        state,
        display_handle,
    };

    #[cfg(debug_assertions)]
    if let Err(e) = diagnostics::listen(&event_loop, &data.state) {
        eprintln!("diagnostics: {e}");
    }
    ipc::listen(&event_loop, &data.state)?;
    let _portal_connection = if std::env::args().any(|a| a == "--native" || a == "--with-portal") {
        Some(portal::serve(data.state.share.portal.clone())?)
    } else {
        None
    };
    // Initialize the desktop palette before any UI cache or portal read.
    let _ = mywm::theme::snapshot();
    let theme_signals=_portal_connection.as_ref().map(portal::theme_publisher);
    if let Ok(watch)=mywm::theme::ThemeWatch::new(){
        use smithay::reexports::calloop::{generic::Generic,Interest,Mode,PostAction};
        if let Err(e)=event_loop.handle().insert_source(Generic::new(watch,Interest::READ,Mode::Level),move |_,watch,_data|{
            // SAFETY: refresh mutates only the watch table; it never replaces
            // or drops the registered inotify file descriptor.
            match unsafe{watch.get_mut()}.refresh(){
                Ok(true)=>{
                    crate::render::invalidate_theme();
                    if let Some(tx)=&theme_signals{let _=tx.try_send(());}
                }
                Ok(false)=>{},
                Err(e)=>{eprintln!("theme watcher: {e}");return Ok(PostAction::Remove);}
            }
            Ok(PostAction::Continue)
        }){eprintln!("theme watcher: {}",e.error);}
    }
    let _notification_connection =
        if std::env::args().any(|a| a == "--with-notifications" || a == "--native") {
            let service = mywm::notifications::NotificationService::with_limit(
                mywm::storage::state_path("notifications.json")?,
                data.state.input_config.notification_history_limit,
            )?;
            let signal=event_loop.get_signal();
            service.set_wakeup(move || signal.wakeup());
            match service.clone().serve() {
                Ok(connection) => {
                    data.state.notices = Some(service);
                    Some(connection)
                }
                Err(zbus::Error::NameTaken) if std::env::args().any(|a| a == "--native") => {
                    eprintln!("Using existing desktop notification service");
                    None
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            None
        };
    if std::env::args().any(|a| a == "--native") {
        // Only the real session may own the tray watcher. Nested test
        // compositors never modify the live session bus. One coalescing
        // mailbox bounds pending renderer updates even during signal bursts.
        use std::sync::{Arc,Mutex};
        use smithay::reexports::calloop::channel;
        let latest=Arc::new(Mutex::new(None));
        let (wake,receiver)=channel::sync_channel(1);
        let publish=latest.clone();
        event_loop.handle().insert_source(receiver,move |event,_,data|{
            if let channel::Event::Msg(())=event{
                if let Some(items)=latest.lock().unwrap_or_else(|e|e.into_inner()).take(){
                    data.state.background_items=items;
                    data.state.running_offset=data.state.running_offset.min(data.state.background_items.len().saturating_sub(3));
                }
            }
        })?;
        data.state.background_actions=Some(background::start(move |items|{
            *publish.lock().unwrap_or_else(|e|e.into_inner())=Some(items);
            let _=wake.try_send(());
        }));
        // init submits the first DRM frame. Lock before giving it the seat.
        data.state.request_lock();
        native::init(&mut event_loop, &mut data)?;
        // GTK connects back to this socket during activation. Keep dispatching
        // Wayland requests while the user manager starts the portal services.
        std::thread::Builder::new()
            .name("mywm-portals".into())
            .spawn(portal::activate)?;
    } else {
        #[cfg(debug_assertions)]
        let render_node_fixture=std::env::args().any(|arg|arg=="--test-render-node");
        #[cfg(not(debug_assertions))]
        let render_node_fixture=false;
        if render_node_fixture{
            #[cfg(debug_assertions)]
            crate::debug_render_harness::init(&mut event_loop,&mut data)?;
        }else{
            data.state.request_launcher_refresh();
            crate::winit::init_winit(&mut event_loop,&mut data)?;
        }
    }

    eprintln!(
        "mywm nested socket: {}",
        data.state.socket_name.to_string_lossy()
    );
    match startup {
        StartupMode::Normal => {},
        #[cfg(debug_assertions)]
        StartupMode::PreviewUi => {
            data.state.menu = Some((String::new(), 0));
            data.state.osd = Some((mywm::ui::Control::Brightness, 65,
                std::time::Instant::now() + std::time::Duration::from_secs(30)));
        }
        #[cfg(debug_assertions)]
        StartupMode::Fixture => {},
        #[cfg(debug_assertions)]
        StartupMode::PreviewPanel => {
            data.state.quick_panel = Some(0);
            data.state.refresh_panel_controls();
        }
        #[cfg(debug_assertions)]
        StartupMode::PreviewSettings => { data.state.settings_menu = Some(0); }
        #[cfg(debug_assertions)]
        StartupMode::PreviewLock => { data.state.request_lock(); }
        #[cfg(debug_assertions)]
        StartupMode::PreviewCapture => { data.state.selecting = true; }
        StartupMode::Command(program, args) => {
            data.state.spawn_client(mywm::launcher::client(program, &data.state.socket_name).args(args))?;
        }
    }

    if std::env::args().any(|a| a == "--native") {
        data.state.refresh_panel_controls();
    }
    data.state.publish_clipboard();
    use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
    // The native backend already has a housekeeping deadline; avoid a second
    // timer waking the compositor and reconstructing the same scene.
    if !std::env::args().any(|a| a == "--native") {
        let interval = std::time::Duration::from_millis(500);
        event_loop
            .handle()
            .insert_source(Timer::from_duration(interval), move |_, _, data| {
                data.state.reap();
                #[cfg(debug_assertions)]
                diagnostics::tick(&mut data.state);
                TimeoutAction::ToDuration(interval)
            })
            .map_err(|e| e.error)?;
    }
    if std::env::args().any(|a| a == "--native") { scheduler::prioritize_event_loop(); }
    let run_result = event_loop.run(None, &mut data, move |data| {
        #[cfg(debug_assertions)]
        { data.state.stats.wakeups += 1; }
        // Broker closure must release its exact producer and optional
        // texture owner even when the native draw is blocked by KMS.
        let retired_capture = data.state.share.retire_closed();
        data.state.retired_buffers |= retired_capture;
        let configured = data.state.sync_visibility();
        data.state.flush_keyboard_delivery();
        let native = data.state.native_wakeup.is_some();
        if let Some(mut wake) = data.state.native_wakeup.take() {
            wake(data);
            data.state.native_wakeup = Some(wake);
            data.state.sync_visibility();
        }
        // Smithay has now installed the selection. Queue the source's send
        // event before flushing so the reader needn't wait for another wake.
        let requested = data.state.pending_clipboard.take().is_some_and(|(seat, mime, fd)| {
            let requested = smithay::wayland::selection::data_device::request_data_device_client_selection(
                &seat, mime, fd,
            ).is_ok();
            if !requested { data.state.cancel_clipboard_capture(); }
            requested
        });
        data.state.sync_domain_selection();
        if native || configured || requested {
            data.state.domain_displays.flush_all();
        }
        if data.state.isolation_enabled(){data.state.retire_disconnected_domains();}
        data.state.sync_foreground_qos();
        ipc::publish(&mut data.state);
    });
    data.state.cancel_clipboard_capture();
    run_result?;

    Ok(())
}

const SESSION_THEME: &[(&str, &str)] = &[
    ("XCURSOR_SIZE", "24"),
    ("SDL_VIDEODRIVER", "wayland"),
    ("CLUTTER_BACKEND", "wayland"),
    ("XDG_SESSION_DESKTOP", "mywm"),
    ("QT_QPA_PLATFORM", "wayland"),
    ("QT_WAYLAND_DISABLE_WINDOWDECORATION", "1"),
    ("KDE_SESSION_VERSION", "6"),
    ("GDK_BACKEND", "wayland"),
];

fn session_qt_theme(existing: Option<&std::ffi::OsStr>, portal_available: bool) -> Option<&'static str> {
    (existing.is_none() && portal_available).then_some("xdgdesktopportal")
}

fn qt_portal_plugin_available() -> bool {
    use std::path::Path;
    let installed = |root: &Path| root.join("platformthemes/libqxdgdesktopportal.so").is_file();
    // Qt's own plugin search root, plus normal Linux Qt5/Qt6 package roots.
    std::env::var_os("QT_PLUGIN_PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|p| installed(&p)))
        || [
            "/usr/lib/qt6/plugins",
            "/usr/lib64/qt6/plugins",
            "/usr/lib/x86_64-linux-gnu/qt6/plugins",
            "/usr/lib/aarch64-linux-gnu/qt6/plugins",
            "/usr/lib/qt5/plugins",
            "/usr/lib64/qt5/plugins",
            "/usr/lib/x86_64-linux-gnu/qt5/plugins",
            "/usr/lib/aarch64-linux-gnu/qt5/plugins",
        ].into_iter().any(|root| installed(Path::new(root)))
}

#[test]
fn session_portal_theme_is_only_an_available_default() {
    use std::ffi::OsStr;
    assert_eq!(session_qt_theme(None, true), Some("xdgdesktopportal"));
    assert_eq!(session_qt_theme(None, false), None);
    for requested in ["", "gtk3", "kde", "qt6ct", "xdgdesktopportal"] {
        assert_eq!(session_qt_theme(Some(OsStr::new(requested)), true), None);
    }
}

// Large transient icon and UI allocations can leave free pages in glibc arenas.
fn trim_heap() {
    #[cfg(target_env = "gnu")]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: malloc_trim is thread-safe and accepts a byte count.
        unsafe {
            malloc_trim(0);
        }
    }
}

#[cfg(test)]
include!("../integrations/layout-test/test.rs");
