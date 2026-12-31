use std::{ffi::OsString, sync::Arc};

use smithay::{
    desktop::{PopupManager, Space, Window, WindowSurfaceType},
    input::{Seat, SeatState},
    reexports::{
        calloop::{generic::Generic, EventLoop, Interest, LoopSignal, Mode, PostAction},
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle,
        },
    },
    utils::{Logical, Point},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        output::OutputManagerState,
        selection::data_device::DataDeviceState,
        shell::xdg::XdgShellState,
        shm::ShmState,
        socket::ListeningSocketSource,
    },
};

use crate::CalloopData;

pub enum PanelDrag {
    Control(usize),
    Setting(usize, Option<usize>),
    History,
}
#[derive(Clone, Copy)]
pub(crate) struct SettingDragOwner {
    pub row: Option<usize>,
    pub drawer_open: bool,
    pub capture: bool,
    pub share_prompt: bool,
    pub competing_owner: bool,
}
impl SettingDragOwner {
    fn allows(self, row: usize) -> bool {
        self.row == Some(row) && self.drawer_open && !self.capture && !self.share_prompt && !self.competing_owner
    }
}
impl PanelDrag {
    pub(crate) fn setting_valid(&self, owner: SettingDragOwner) -> bool {
        match *self {
            Self::Setting(i, _) => owner.allows(i),
            _ => true,
        }
    }
    pub(crate) fn history_preview(&self) -> Option<(usize, usize)> {
        match *self {
            Self::Setting(i @ (16 | 17), Some(value)) => Some((i, value)),
            _ => None,
        }
    }
    pub(crate) fn commit_history_preview(self, config: &mut crate::config::InputConfig, owner: SettingDragOwner) -> Option<usize> {
        let (i, value) = self.history_preview()?;
        // A release may only commit the active, original settings row.
        if !owner.allows(i) { return None; }
        if i == 16 { config.clipboard_history_limit = value; }
        else { config.notification_history_limit = value; }
        Some(i)
    }
}
#[test]
fn history_limit_preview_is_cancelable_without_mutating_durable_settings() {
    let mut config = crate::config::InputConfig::default();
    let original = config.clone();
    let mut drag = Some(PanelDrag::Setting(16, Some(100)));
    assert_eq!(drag.as_ref().and_then(PanelDrag::history_preview), Some((16, 100)));
    assert_eq!(config, original);
    drop(drag.take()); // Same path used by lock, workspace and cancel.
    assert_eq!(config, original);
    let active = SettingDragOwner { row: Some(17), drawer_open: true, capture: false, share_prompt: false, competing_owner: false };
    assert_eq!(PanelDrag::Setting(17, Some(200)).commit_history_preview(&mut config, active), Some(17));
    assert_eq!(config.clipboard_history_limit, original.clipboard_history_limit);
    assert_eq!(config.notification_history_limit, 200);
    let committed = config.clone();
    assert_eq!(PanelDrag::Setting(3, None).commit_history_preview(&mut config, active), None);
    assert_eq!(config, committed);
}
#[test]
fn settings_drag_rejects_stale_release_and_motion_after_modal_or_row_change() {
    let active = SettingDragOwner { row: Some(16), drawer_open: true, capture: false, share_prompt: false, competing_owner: false };
    let invalid = [
        SettingDragOwner { row: Some(17), ..active }, // keyboard navigation
        SettingDragOwner { row: None, ..active },
        SettingDragOwner { drawer_open: false, ..active },
        SettingDragOwner { capture: true, ..active }, // Print/screenshot owns pointer
        SettingDragOwner { share_prompt: true, ..active }, // asynchronous portal picker
        SettingDragOwner { competing_owner: true, ..active }, // lock/submenu/grab/other button stream
    ];
    for owner in invalid {
        let mut config = crate::config::InputConfig::default();
        let before = config.clone();
        let preview = PanelDrag::Setting(16, Some(100));
        assert!(!preview.setting_valid(owner));
        assert_eq!(preview.commit_history_preview(&mut config, owner), None);
        assert_eq!(config, before);
    }
    assert!(PanelDrag::Setting(16, Some(100)).setting_valid(active));
    assert!(PanelDrag::Control(2).setting_valid(active));
}
pub enum ClipboardInput {
    External(Option<(Vec<u8>,bool)>,u64,crate::clipboard_capture::CaptureToken),
    Prepared(mywm::policy::PreparedClipboardCopy,u64,bool),
    History(mywm::clipboard_blob::Blob,std::io::Result<mywm::clipboard_blob::Bytes>,u64),
}
#[derive(Clone)]
pub enum ClipboardWork {
    Copy(mywm::policy::ClipboardCopyJob,u64,bool),
    History(mywm::clipboard_blob::Blob,u64),
}
fn clipboard_result_current(locked:bool,current:u64,result:u64)->bool {
    !locked && current==result
}
fn lock_clipboard_generations(generation:&mut u64,lock_epoch:&mut u64){
    // Generation zero is the startup restore sentinel. No clipboard work
    // can carry it after a real selection; screenshot encode has its own
    // epoch because it predates copy-job admission.
    if *generation!=0{*generation=generation.wrapping_add(1);}
    *lock_epoch=lock_epoch.wrapping_add(1);
}

fn reconcile_audio_osd(
    osd:&mut Option<(mywm::ui::Control,u8,std::time::Instant)>,
    kind:mywm::ui::Control,value:Option<u8>){
    if let Some((shown,level,_))=osd{if *shown==kind{*level=value.unwrap_or(255);}}
}
#[test]
fn audio_receipt_reconciles_only_matching_osd_without_extending_it(){
    use mywm::ui::Control;
    let until=std::time::Instant::now();
    let mut osd=Some((Control::Volume,42,until));
    reconcile_audio_osd(&mut osd,Control::Microphone,Some(1));
    assert_eq!(osd,Some((Control::Volume,42,until)));
    reconcile_audio_osd(&mut osd,Control::Volume,None);
    assert_eq!(osd,Some((Control::Volume,255,until)));
    reconcile_audio_osd(&mut osd,Control::Volume,Some(73));
    assert_eq!(osd,Some((Control::Volume,73,until)));
    osd=Some((Control::Microphone,0,until));
    reconcile_audio_osd(&mut osd,Control::Microphone,None);
    assert_eq!(osd,Some((Control::Microphone,255,until)));
    reconcile_audio_osd(&mut osd,Control::Microphone,Some(1));
    assert_eq!(osd,Some((Control::Microphone,1,until)));
    let mut hidden=None;
    reconcile_audio_osd(&mut hidden,Control::Microphone,Some(1));assert!(hidden.is_none());
    reconcile_audio_osd(&mut hidden,Control::Volume,Some(20));assert!(hidden.is_none());
}
/// Backend-local Smithay protocol registries. A separate Display must not
/// reuse these global IDs, surface lists, or selection managers. No rendering
/// resource is stored here. Activation/foreign bridging is a separate policy.
pub(crate) struct DomainProtocols {
    pub(crate) compositor_state: CompositorState,
    pub(crate) xdg_shell_state: XdgShellState,
    pub(crate) kde_decoration: smithay::wayland::shell::kde::decoration::KdeDecorationState,
    pub(crate) shm_state: ShmState,
    pub(crate) output_manager_state: OutputManagerState,
    pub(crate) data_device_state: DataDeviceState,
    pub(crate) primary_selection_state: smithay::wayland::selection::primary_selection::PrimarySelectionState,
    pub(crate) data_control_state: smithay::wayland::selection::wlr_data_control::DataControlState,
    pub(crate) ext_data_control_state: smithay::wayland::selection::ext_data_control::DataControlState,
    pub(crate) dmabuf_state: smithay::wayland::dmabuf::DmabufState,
    pub(crate) syncobj: Option<smithay::wayland::drm_syncobj::DrmSyncobjState>,
    pub(crate) lock_manager: smithay::wayland::session_lock::SessionLockManagerState,
    pub(crate) popups: PopupManager,
}

impl DomainProtocols {
    /// Register the complete standard protocol bundle on the actual backend.
    /// Only the explicit private initial fixture can request debug data control.
    /// Activation/foreign and physical output/seat globals are separate.
    pub(crate) fn register(dh:&DisplayHandle,clipboard_access:&crate::clipboard_access::Gate,_test_control:bool)->Self {
        smithay::wayland::fractional_scale::FractionalScaleManagerState::new::<MyWm>(dh);
        smithay::wayland::text_input::TextInputManagerState::new::<MyWm>(dh);
        smithay::wayland::viewporter::ViewporterState::new::<MyWm>(dh);
        smithay::wayland::idle_inhibit::IdleInhibitManagerState::new::<MyWm>(dh);
        // Advisory committed surface metadata. Accept the hint without
        // inventing display-mode, refresh-rate or idle-inhibit policies.
        smithay::wayland::content_type::ContentTypeState::new::<MyWm>(dh);
        // Smithay's GLES surface renderer maps this resource directly to a
        // SolidColor element; native and nested paths share that renderer.
        smithay::wayland::single_pixel_buffer::SinglePixelBufferState::new::<MyWm>(dh);
        let lock_manager =
            smithay::wayland::session_lock::SessionLockManagerState::new::<MyWm, _>(dh, |_| true);

        let compositor_state = CompositorState::new::<MyWm>(dh);
        let _cursor_shape=smithay::wayland::cursor_shape::CursorShapeManagerState::new::<MyWm>(dh);
        let kde_decoration = smithay::wayland::shell::kde::decoration::KdeDecorationState::new::<MyWm>(dh, smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode::Server);
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::WmCapabilities;
        smithay::wayland::shell::xdg::dialog::XdgDialogState::new::<MyWm>(dh);
        let xdg_shell_state = XdgShellState::new_with_capabilities::<MyWm>(
            dh,
            [
                WmCapabilities::Fullscreen,
                WmCapabilities::Maximize,
                WmCapabilities::Minimize,
            ],
        );
        smithay::wayland::shell::xdg::decoration::XdgDecorationState::new::<MyWm>(dh);
        let shm_state = ShmState::new::<MyWm>(dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<MyWm>(dh);
        smithay::wayland::relative_pointer::RelativePointerManagerState::new::<MyWm>(dh);
        smithay::wayland::pointer_constraints::PointerConstraintsState::new::<MyWm>(dh);
        smithay::wayland::pointer_gestures::PointerGesturesState::new::<MyWm>(dh);
        let data_device_state = DataDeviceState::new::<MyWm>(dh);
        // Standard focused selection, independent from clipboard history.
        let primary_selection_state = smithay::wayland::selection::primary_selection::PrimarySelectionState::new::<MyWm>(dh);
        let access:smithay::wayland::selection::ScopedDataControlAccess={
            let gate=clipboard_access.clone();std::sync::Arc::new(move |client|gate.access(client))
        };
        // Existing isolated nested tests retain their explicit legacy
        // fixture-only access. Real clients get only the live active-pane
        // grant, for regular clipboard and primary through both protocols.
        #[cfg(debug_assertions)]
        let data_control_state=if _test_control{
            smithay::wayland::selection::wlr_data_control::DataControlState::new::<MyWm,_>(dh,None,move |_|true)
        }else{
            smithay::wayland::selection::wlr_data_control::DataControlState::new_scoped::<MyWm>(dh,Some(&primary_selection_state),access.clone())
        };
        #[cfg(debug_assertions)]
        let ext_data_control_state=if _test_control{
            smithay::wayland::selection::ext_data_control::DataControlState::new::<MyWm,_>(dh,None,move |_|true)
        }else{
            smithay::wayland::selection::ext_data_control::DataControlState::new_scoped::<MyWm>(dh,Some(&primary_selection_state),access)
        };
        #[cfg(not(debug_assertions))]
        let data_control_state=smithay::wayland::selection::wlr_data_control::DataControlState::new_scoped::<MyWm>(dh,Some(&primary_selection_state),access.clone());
        #[cfg(not(debug_assertions))]
        let ext_data_control_state=smithay::wayland::selection::ext_data_control::DataControlState::new_scoped::<MyWm>(dh,Some(&primary_selection_state),access);
        let popups = PopupManager::default();

        Self { compositor_state, xdg_shell_state, kde_decoration, shm_state,
            output_manager_state, data_device_state, primary_selection_state,
            data_control_state, ext_data_control_state, lock_manager, popups,
            dmabuf_state:smithay::wayland::dmabuf::DmabufState::new(), syncobj:None }
    }
}

pub(crate) fn find_domain_popup(protocols:&std::collections::BTreeMap<crate::session_domain::DomainId,DomainProtocols>,surface:&WlSurface)->Option<smithay::desktop::PopupKind> {
    let domain=crate::session_domain::object_id(surface)?.domain;
    protocols.get(&domain)?.popups.find_popup(surface)
        .filter(|p|crate::resource_identity::same_object(p.wl_surface(),surface))
}

pub struct MyWm {
    pub(crate) visibility: crate::visibility::Visibility,
    pub(crate) idle_inhibition: crate::protocol_feedback::IdleInhibition,
    pub(crate) presentation_feedback: crate::protocol_feedback::PresentationPending,
    pub(crate) foreground_qos: Option<crate::foreground_qos::Qos>,
    #[cfg(debug_assertions)]
    pub stats: crate::diagnostics::Stats,
    pub share: crate::cast::Share,
    pub(crate) forwarded_keys: crate::domain_key_ledger::ForwardedKeys<crate::session_domain::DomainId>,
    pub(crate) consumed_dnd_keys: std::collections::HashSet<u32>,
    pub(crate) consumed_mic_keys: crate::input::PhysicalKeys,
    pub(crate) physical_keys: crate::input::PhysicalKeys,
    pub type_pending: bool,
    pub workspace_selection: mywm::policy::WorkspaceSelection,
    pub workspace_page: Option<usize>,
    pub mode_list: Option<usize>,
    pub power_action: usize,
    pub boots: Vec<(String, String)>,
    pub boot_refresh: std::sync::mpsc::SyncSender<()>,
    pub boot_index: usize,
    pub settings_menu: Option<usize>,
    pub quick_panel: Option<usize>,
    pub radios: [crate::wireless::Radio; 2],
    pub radio_refresh: std::sync::mpsc::SyncSender<()>,
    pub battery: String,
    pub media_checked: Option<std::time::Instant>,
    pub radio_checked: std::time::Instant,
    pub radio_pending: [bool; 2],
    radio_completed: [Option<std::time::Instant>; 2],
    pub history_cache: [Option<crate::panel::HistoryLayout>; 2],
    pub(crate) clipboard_menu_cache: crate::panel::ClipboardMenuCache,
    pub history_notifications: bool,
    pub running_offset: usize,
    pub background_items: Vec<crate::background::Item>,
    pub background_actions: Option<async_channel::Sender<crate::background::Activation>>,
    pub history_offset: usize,
    pub history_motion: Option<(usize, std::time::Instant)>,
    pub history_expanded: bool,
    pub clipboard_writer: Option<std::sync::Arc<mywm::storage::ClipboardWriter>>,
    pub clock_app: crate::panel::ClockApp,
    pub wireless_menu: Option<crate::wireless::Menu>,
    pub wireless_jobs: crate::wireless::Jobs,
    pub logout_confirm: bool,
    pub timer_menu: Option<usize>,
    pub timers: Vec<u64>,
    pub history_query: String,
    pub dialog_query: String,
    pub text_repeat: Option<(u32, smithay::reexports::calloop::RegistrationToken)>,
    pub media: Option<crate::media::Media>,
    pub media_players: Vec<crate::media::Media>,
    pub media_selected: Option<String>,
    pub media_jobs: std::sync::mpsc::SyncSender<(String, crate::media::Action)>,
    pub media_refresh: std::sync::mpsc::SyncSender<()>,
    pub panel_values: [Option<u8>; 3],
    pub(crate) audio_receipt_epochs:[u64;2],
    pub panel_drag: Option<PanelDrag>,
    pub display_request: Option<smithay::output::Mode>,
    pub display_scale_request: Option<f64>,
    pub display_rollback: Option<(smithay::output::Mode, f64, std::time::Instant)>,
    pub config_writer: crate::config::InputConfigWriter,
    pub input_config: crate::config::InputConfig,
    pub start_time: std::time::Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,
    pub(crate) domain_displays: crate::session_domain::DomainDisplays,
    pub(crate) domain_outputs:crate::domain_outputs::DomainOutputs,
    pub(crate) domain_admission:crate::session_domain::DomainAdmission,
    pub(crate) domain_clients:crate::session_domain::DomainClients,
    pub(crate) domain_capabilities:crate::isolated_runtime::DomainCapabilities,
    // Latched at startup: a client backend/seat cannot be moved in a live session.
    pub(crate) isolate_workspace_focus:bool,
    // Set only around a real backend dispatch or its own deferred transaction.
    pub(crate) dispatch_domain: Option<crate::session_domain::DomainId>,

    pub space: Space<Window>,
    pub workspaces: Vec<Vec<(Window, Point<i32, Logical>)>>,
    pub native_wakeup: Option<Box<dyn FnMut(&mut crate::CalloopData)>>,
    pub winit_wakeup: Option<Box<dyn FnMut(&mut crate::CalloopData)>>,
    pub swipe: crate::gesture::Swipe,
    pub(crate) client_gesture: Option<crate::pointer_protocol::ClientGesture>,
    pub splits: Vec<crate::layout::Splits>,
    pub active_workspace: usize,
    // True means a pidfd source owns exit notification; only unsupported
    // kernels or failed source registration need housekeeping polling.
    pub children: Vec<(std::ffi::OsString, std::process::Child, bool)>,
    pub groups: Vec<Vec<Window>>,
    pub drag: Option<crate::layout::Drag>,
    pub(crate) compositor_drag_buttons: crate::input::CompositorDragButtons,
    pub(crate) wire_pointer_buttons: crate::input::WirePointerButtons,
    pub dnd: Option<crate::drag::Icon>,
    pub(crate) cross_domain_drag:Option<crate::domain_dnd::CrossDomainDrag>,
    pub cursor_image: smithay::input::pointer::CursorImageStatus,
    pub minimized: Vec<(Window, usize, Point<i32, Logical>)>,
    pub restore_rects: Vec<(Window, smithay::utils::Rectangle<i32, Logical>)>,
    pub floating: Vec<Window>,
    pub(crate) pending_toplevels: Vec<crate::transient::PendingToplevel>,
    pub(crate) center_dialogs: Vec<Window>,
    pub window_order: Vec<Window>,
    pub ipc_ids: Vec<(Window, u64)>,
    pub ipc_next_id: u64,
    pub ipc_subscribers: Vec<(
        std::time::Instant,
        serde_json::Value,
        std::sync::mpsc::SyncSender<serde_json::Value>,
    )>,
    pub notices: Option<mywm::notifications::NotificationService>,
    pub notice_buttons: u8,
    pub notice_history: bool,
    pub notice_selected: usize,
    pub shm_dirty: bool,
    pub hidden_import_dirty: std::collections::HashSet<Window>,
    pub(crate) dma_history: std::collections::HashMap<crate::hidden_imports::DmaOwnerId, crate::hidden_imports::DmaHistory>,
    pub retired_surfaces: bool,
    pub retired_buffers: bool,
    pub(crate) dmabuf_imports: crate::pending_imports::PendingImports,
    pub locked: bool,
    pub prelock_focus: Option<WlSurface>,
    pub internal_lock: bool,
    // External lock failover must not sample normal clients again.
    pub lock_allow_snapshot: bool,
    pub(crate) external_lock_owner: crate::handlers::LockOwner<crate::session_domain::ScopedResource<smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1>>,
    pub lock_pointer: Point<f64, Logical>,
    pub lock_password: Vec<u8>,
    pub auth_pending: bool,
    pub auth_failed: bool,
    pub held_control: Option<(u32, mywm::ui::Control, i8, std::time::Instant)>,
    pub control_jobs: crate::control_queue::Queue,
    pub auth_tx: smithay::reexports::calloop::channel::Sender<bool>,
    pub lock_confirmation: Option<smithay::wayland::session_lock::SessionLocker>,
    pub lock_surface: Option<smithay::wayland::session_lock::LockSurface>,
    pub(crate) lock_surface_output: Option<smithay::output::Output>,
    pub cursor_activity: Option<std::time::Instant>,
    pub last_activity: std::time::Instant,
    pub screenshot: bool,
    pub full_shots: usize,
    pub ipc_capture: Option<u64>,
    pub ipc_capture_inflight: bool,
    pub ipc_capture_result: Option<(u64, Result<std::path::PathBuf, String>)>,
    pub ipc_capture_next: u64,
    pub selecting: bool,
    pub frozen: Option<(
        std::sync::Arc<Vec<u8>>,
        u32,
        u32,
        smithay::backend::renderer::element::memory::MemoryRenderBuffer,
    )>,
    pub selection_pointer: Option<Point<f64, Logical>>,
    pub selection_drag: Option<mywm::capture::Drag>,
    pub capture_flash: Option<std::time::Instant>,
    pub pending_frame: Option<mywm::capture::SharedFrame>,
    pub capture_jobs: std::sync::mpsc::SyncSender<mywm::capture::SharedFrame>,
    pub selection_start: Option<Point<f64, Logical>>,
    pub selection_end: Option<Point<f64, Logical>>,
    pub capture_region: Option<(Point<f64, Logical>, Point<f64, Logical>)>,
    pub clipboard: mywm::policy::Clipboard,
    pub clipboard_menu: Option<usize>,
    pub pending_clipboard: Option<(Seat<Self>, String, std::os::fd::OwnedFd)>,
    pub(crate) clipboard_capture: Option<(Option<crate::session_domain::DomainId>, crate::clipboard_capture::CaptureOwner)>,
    pub clipboard_tx: smithay::reexports::calloop::channel::Sender<ClipboardInput>,
    pub clipboard_loader: mywm::storage::SnapshotWriter<ClipboardWork>,
    pub clipboard_generation: u64,
    pub(crate) clipboard_lock_epoch: u64,
    pub(crate) selection_writes: crate::selection_transfer::SelectionWrites,

    pub menu: Option<(String, usize)>,
    pub osd: Option<(mywm::ui::Control, u8, std::time::Instant)>,
    pub app_icons: mywm::launcher::LauncherIcons,
    refresh_apps: std::sync::mpsc::SyncSender<()>,
    pub app_refresh: mywm::launcher::RefreshFence,
    pub app_revision: usize,
    pub apps: Vec<mywm::launcher::App>,
    pub loop_signal: LoopSignal,
    pub loop_handle: smithay::reexports::calloop::LoopHandle<'static, CalloopData>,

    // Per-backend protocol registries. Physical seat and policies stay central.
    pub(crate) domain_protocols: std::collections::BTreeMap<crate::session_domain::DomainId, DomainProtocols>,
    // Smithay State
    pub activation: smithay::wayland::xdg_activation::XdgActivationState,
    pub(crate) activation_expiry: Option<smithay::reexports::calloop::RegistrationToken>,
    pub foreign: smithay::wayland::xdg_foreign::XdgForeignState,
    pub seat_state: SeatState<MyWm>,
    pub(crate) clipboard_access: crate::clipboard_access::Gate,
    pub(crate) clipboard_lease_token: Option<smithay::reexports::calloop::RegistrationToken>,
    pub(crate) keyboard_origin: Option<(i32,i32)>,
    pub(crate) keyboard_drag: Option<crate::handlers::ime::KeyboardDrag>,
    pub(crate) ime_input_blocked: bool,
    pub(crate) keyboard_delivery_pending: bool,
    #[cfg(debug_assertions)]
    pub(crate) keyboard_fixture: bool,
    ime: Option<ImeSupervisor>,
    pub(crate) dictation: Option<std::os::unix::net::UnixDatagram>,
    pub(crate) dictation_key: u32,
    pub(crate) dictating: Option<u32>,
    pub(crate) dictation_keys: crate::input::PhysicalKeys,
    pub(crate) popup_handoff: crate::popup_handoff::PopupHandoff,
    pub(crate) active_popup_grab: Option<smithay::desktop::PopupGrab<MyWm>>,
    pub(crate) implicit_popup_press: Option<crate::focus_policy::ImplicitPopupPress<
        smithay::utils::Serial, crate::session_domain::DomainObjectId>>,

    pub(crate) domain_seats:crate::domain_seats::DomainSeats,
    pub(crate) domain_selection:crate::domain_selection::SelectionBroker,
    pub(crate) ime_provider_domain:crate::session_domain::DomainId,
    // No advertised wl_seat; only physical XKB shortcut interpretation.
    pub(crate) physical_keyboard_seat:Option<Seat<Self>>,
    pub(crate) isolated_focus:crate::domain_focus::WorkspaceFocus<crate::session_domain::DomainId,crate::resource_identity::ScopedResource<WlSurface>>,
    pub seat: Seat<Self>,
}

impl MyWm {
    pub(crate) fn pointer_seat(&self)->&Seat<Self>{self.domain_seats.pointer_seat()}
    pub(crate) fn isolation_enabled(&self)->bool{
        self.isolate_workspace_focus
    }
    pub(crate) fn protocols(&self) -> &DomainProtocols {
        let id=self.dispatch_domain.unwrap_or(crate::session_domain::DomainId::INITIAL);
        self.domain_protocols.get(&id).expect("registered dispatch domain")
    }
    pub(crate) fn protocols_mut(&mut self) -> &mut DomainProtocols {
        let id=self.dispatch_domain.unwrap_or(crate::session_domain::DomainId::INITIAL);
        self.domain_protocols.get_mut(&id).expect("registered dispatch domain")
    }
    pub(crate) fn initial_protocols_mut(&mut self) -> &mut DomainProtocols {
        self.domain_protocols.get_mut(&crate::session_domain::DomainId::INITIAL).expect("initial backend")
    }
    pub(crate) fn find_popup(&self,surface:&WlSurface)->Option<smithay::desktop::PopupKind> {
        find_domain_popup(&self.domain_protocols,surface)
    }
    pub(crate) fn cleanup_domain_popups(&mut self) {
        for protocol in self.domain_protocols.values_mut(){protocol.popups.cleanup();}
    }

}

impl MyWm {
    pub(crate) fn cancel_clipboard_capture(&mut self) {
        self.pending_clipboard = None;
        self.clipboard_capture = None;
    }
    pub(crate) fn advance_clipboard_generation(&mut self) {
        self.cancel_clipboard_capture();
        self.clipboard_generation = self.clipboard_generation.wrapping_add(1);
    }
    /// Called exactly when entering either real lock mode, never on mere
    /// clipboard focus changes or on lock-owner recovery.
    pub(crate) fn fence_clipboard_lock(&mut self) {
        self.cancel_popup_handoff();
        self.keyboard_drag=None;
        self.dictating=None;
        if let Some(control)=&self.dictation { let _=control.send(b"x"); }
        lock_clipboard_generations(&mut self.clipboard_generation,&mut self.clipboard_lock_epoch);
        self.clipboard_menu_cache.clear();
        self.selection_writes.cancel();
        self.cancel_clipboard_capture();
    }
    pub fn publish_clipboard(&mut self) {
        if self.locked {
            return;
        }
        let Some((bytes, image)) = &self.clipboard.current else {
            return;
        };
        let types = if *image {
            vec!["image/png".into()]
        } else {
            vec![
                "text/plain;charset=utf-8".into(),
                "text/plain".into(),
                "UTF8_STRING".into(),
            ]
        };
        let bytes=bytes.clone();
        if self.isolation_enabled(){
            self.publish_domain_selection(smithay::wayland::selection::SelectionTarget::Clipboard,types,bytes);
        }else{
            smithay::wayland::selection::data_device::set_data_device_selection(
                &self.display_handle,&self.seat,types,crate::domain_selection::SelectionPayload::Bytes(bytes),
            );
        }
    }
    pub(crate) fn request_launcher_refresh(&mut self) {
        if self.app_refresh.request() {
            // Invalidate the rendered old rows immediately, not when the
            // asynchronous filesystem scan (or expensive icon load) returns.
            self.app_revision = self.app_revision.wrapping_add(1);
        }
        let _ = self.refresh_apps.try_send(());
    }
    pub fn new(event_loop: &mut EventLoop<'static, CalloopData>, display: Display<Self>) -> Self {
        let start_time = std::time::Instant::now();
        #[cfg(debug_assertions)]
        let stats = crate::diagnostics::Stats::from_startup();

        let dh = display.handle();

        let clipboard_access=crate::clipboard_access::Gate::new();
        #[cfg(debug_assertions)]
        let test_control = std::env::args().any(|a| a == "--test-data-control")
            && !std::env::args().any(|a| a == "--native");
        #[cfg(not(debug_assertions))]
        let test_control=false;
        let protocols=DomainProtocols::register(&dh,&clipboard_access,test_control);
        let activation=smithay::wayland::xdg_activation::XdgActivationState::new::<Self>(&dh);
        let foreign=smithay::wayland::xdg_foreign::XdgForeignState::new::<Self>(&dh);
        let mut seat_state=SeatState::new();

        // A seat is a group of keyboards, pointer and touch devices.
        // A seat typically has a pointer and maintains a keyboard focus and a pointer focus.
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "winit");

        // Notify clients that we have a keyboard, for the sake of the example we assume that keyboard is always present.
        // You may want to track keyboard hot-plug in real compositor.
        let count=crate::config::load_workspace_count().unwrap_or_else(|e|{
            eprintln!("workspace config: {e}; using default");
            mywm::policy::DEFAULT_WORKSPACES_PER_BANK
        });
        mywm::policy::configure_workspace_count(count);
        let input_config = crate::config::InputConfig::load().unwrap_or_else(|e| {
            eprintln!("input config: {e}");
            Default::default()
        });
        let isolate_workspace_focus=crate::config::load_focus_isolation().unwrap_or_else(|e|{
            eprintln!("focus config: {e}; using single-seat mode");false
        });
        #[cfg(debug_assertions)]
        let isolate_workspace_focus=isolate_workspace_focus||std::env::args().any(|arg|arg=="--test-isolated-domains");
        let config_writer = crate::config::InputConfigWriter::start(&input_config);
        seat.add_keyboard(
            Default::default(),
            input_config.repeat_delay,
            input_config.repeat_rate,
        )
        .unwrap();

        // Notify clients that we have a pointer (mouse)
        // Here we assume that there is always pointer plugged in
        seat.add_pointer();

        // A space represents a two-dimensional plane. Windows and Outputs can be mapped onto it.
        //
        // Windows get a position and stacking order through mapping.
        // Outputs become views of a part of the Space and can be rendered via Space::render_output.
        let space = Space::default();

        let (socket_name,ime,_keyboard_fixture,display_registration,initial_internal) = Self::init_wayland_listener(display, event_loop);

        // Get the loop signal, used to stop the event loop
        let loop_signal = event_loop.get_signal();

        let (screenshot_tx, screenshot_rx) = smithay::reexports::calloop::channel::channel::<(
            Vec<u8>,
            Option<(u64, Result<std::path::PathBuf, String>)>,
            u64,
        )>();
        event_loop
            .handle()
            .insert_source(screenshot_rx, |event, _, data| {
                if matches!(&event, smithay::reexports::calloop::channel::Event::Closed) {
                    crate::render::capture_worker_closed(&mut data.state);
                    return;
                }
                if let smithay::reexports::calloop::channel::Event::Msg((png, remote, lock_epoch)) = event {
                    if let Some(result) = remote {
                        if result.0 + 1 == data.state.ipc_capture_next {
                            data.state.ipc_capture_inflight = false;
                            if !data.state.locked {
                                data.state.ipc_capture_result = Some(result);
                            }
                        }
                        return;
                    }
                    let state=&mut data.state;
                    if clipboard_result_current(state.locked,state.clipboard_lock_epoch,lock_epoch) {
                        // Invalid PNG payloads must not supersede an already
                        // admitted external copy or history load.
                        if let Some(job)=state.clipboard.copy_job(std::sync::Arc::new(png),true) {
                            state.advance_clipboard_generation();
                            state.clipboard_loader.submit_owned(ClipboardWork::Copy(job,state.clipboard_generation,true));
                        }
                    }
                }
            })
            .unwrap();
        let (mut clipboard, writer) = mywm::storage::state_path("clipboard-blobs")
            .and_then(|p| {
                let legacy = !p.join("index.json").exists();
                let (mut clipboard, writer) = mywm::storage::ClipboardWriter::open(p.clone())?;
                if legacy {
                    let old = p.with_file_name("clipboard.bin");
                    clipboard = match mywm::storage::load_clipboard(&old) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            mywm::storage::load(&old.with_extension("json"))?
                        }
                        other => other?,
                    };
                    clipboard.normalize_duplicates();
                    if !clipboard.history.is_empty(){clipboard.restore_current_from_history(0)?;}
                    writer.submit(&clipboard);
                }
                Ok((clipboard, Some(std::sync::Arc::new(writer))))
            })
            .unwrap_or_else(|e| {
                eprintln!("clipboard load: {e}");
                Default::default()
            });
        let clipboard_writer = writer.clone();
        // Group key presses that land on the same frame. Keep raw 4K frames bounded.
        let (capture_jobs, jobs) = std::sync::mpsc::sync_channel::<mywm::capture::SharedFrame>(2);
        mywm::worker::spawn(move || {
            while let Ok(frame) = jobs.recv() {
                let count = frame.copies;
                let remote = frame.remote;
                let lock_epoch=frame.clipboard_lock_epoch;
                if let Some(id) = remote {
                    let result = frame
                        .encode()
                        .and_then(|png| mywm::capture::save_png(&png))
                        .map_err(|e| e.to_string());
                    let _ = screenshot_tx.send((Vec::new(), Some((id, result)),lock_epoch));
                    continue;
                }
                match frame.encode() {
                    Ok(png) => {
                        for _ in 0..count {
                            match mywm::capture::save_png(&png) {
                                Ok(p) => eprintln!("Screenshot: {}", p.display()),
                                Err(e) => eprintln!("Screenshot save: {e}"),
                            }
                        }
                        let _ = screenshot_tx.send((png, None,lock_epoch));
                    }
                    Err(e) => eprintln!("Screenshot: {e}"),
                }
            }
        });
        let (clipboard_tx,clipboard_rx)=smithay::reexports::calloop::channel::channel::<ClipboardInput>();
        let loader_tx=clipboard_tx.clone();
        // One existing sleeping worker, one pending latest clipboard job:
        // cold history loads and exact content matching both happen here.
        let clipboard_loader=mywm::storage::SnapshotWriter::start(move||move |work:&ClipboardWork|{
            let result=match work {
                ClipboardWork::Copy(job,generation,publish)=>
                    ClipboardInput::Prepared(job.prepare(),*generation,*publish),
                ClipboardWork::History(blob,generation)=>
                    ClipboardInput::History(blob.clone(),blob.load(),*generation),
            };
            let _=loader_tx.send(result);
            Ok(())
        });
        event_loop.handle().insert_source(clipboard_rx,move |event,_,data|{
            if let smithay::reexports::calloop::channel::Event::Msg(input)=event{
                let state=&mut data.state;
                let publish=match input {
                    ClipboardInput::External(capture,generation,token)=>{
                        if generation!=state.clipboard_generation || !state.clipboard_capture.as_ref().is_some_and(|(_,owner)|owner.matches(&token)){return;}
                        state.cancel_clipboard_capture();
                        if !state.locked {
                            if let Some((bytes,image))=capture {
                                if let Some(job)=state.clipboard.copy_job(std::sync::Arc::new(bytes),image) {
                                    state.clipboard_loader.submit_owned(ClipboardWork::Copy(job,generation,false));
                                    return;
                                }
                            }
                        }
                        // The external selection already queued its
                        // cleared current on admission, even if this
                        // terminal result never reaches the main loop.
                        return;
                    }
                    ClipboardInput::Prepared(copy,generation,publish)=>{
                        if !clipboard_result_current(state.locked,state.clipboard_generation,generation){return;}
                        state.clipboard.apply_prepared_copy(copy);publish
                    }
                    ClipboardInput::History(blob,result,generation)=>{
                        if !clipboard_result_current(state.locked,state.clipboard_generation,generation){return;}
                        let result=result.and_then(|bytes|state.clipboard.select_loaded(&blob,bytes));
                        if let Err(e)=result{
                            eprintln!("clipboard history image: {e}");
                            if let Some(notices)=&state.notices{let _=notices.post("Clipboard item unavailable","The stored clipboard item could not be read. The previous selection was kept.");}
                            return;
                        }
                        true
                    }
                };
                state.advance_clipboard_generation();
                if publish{state.publish_clipboard();}
                state.history_cache=Default::default();
                if let Some(writer)=&writer{writer.submit(&state.clipboard);}
            }
        }).unwrap();
        let (media_jobs, media_rx) = std::sync::mpsc::sync_channel::<(String, crate::media::Action)>(32);
        let (media_refresh, refresh_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (media_tx, media_results) = smithay::reexports::calloop::channel::channel();
        let refresh = media_refresh.clone();
        mywm::worker::spawn(move || {
            let mut connection = zbus::blocking::Connection::session().ok();
            while let Ok((bus, method)) = media_rx.recv() {
                if connection.is_none() {
                    connection = zbus::blocking::Connection::session().ok();
                }
                if let Some(c) = &connection {
                    if crate::media::send_action(c, &bus, &method).is_err() {
                        connection = None;
                    }
                }
                let _ = refresh.try_send(());
            }
        });
        mywm::worker::spawn(move || {
            while refresh_rx.recv().is_ok() {
                if media_tx.send(crate::media::players()).is_err() {
                    break;
                }
            }
        });
        event_loop
            .handle()
            .insert_source(media_results, |event, _, data| {
                if let smithay::reexports::calloop::channel::Event::Msg(m) = event {
                    data.state.media = m
                        .iter()
                        .find(|p| Some(&p.bus) == data.state.media_selected.as_ref())
                        .or_else(|| m.first())
                        .cloned();
                    data.state.media_players = m;
                }
            })
            .unwrap();
        let (radio_refresh, requests) = std::sync::mpsc::sync_channel::<()>(1);
        let (updates, receiver) = smithay::reexports::calloop::channel::channel();
        mywm::worker::spawn(move || {
            while requests.recv().is_ok() {
                if updates
                    .send((
                        std::time::Instant::now(),
                        crate::wireless::radios(),
                        crate::panel::battery(),
                    ))
                    .is_err()
                {
                    break;
                }
            }
        });
        event_loop
            .handle()
            .insert_source(receiver, |event, _, data| {
                if let smithay::reexports::calloop::channel::Event::Msg((
                    started,
                    radios,
                    battery,
                )) = event
                {
                    data.state.battery = battery;
                    for (i, radio) in radios.into_iter().enumerate() {
                        if !data.state.radio_pending[i]
                            && data.state.radio_completed[i].is_none_or(|done| started >= done)
                        {
                            if i == 1 && radio.on.is_some() {
                                if let Some(menu) = data
                                    .state
                                    .wireless_menu
                                    .as_mut()
                                    .filter(|m| m.bluetooth && !m.busy)
                                {
                                    for row in &mut menu.rows {
                                        if let crate::wireless::Entry::Bluetooth(d) = row {
                                            d.battery = radio.batteries.get(&d.path).copied();
                                        }
                                    }
                                }
                            }
                            data.state.radios[i] = radio;
                        }
                    }
                }
            })
            .unwrap();
        let _ = radio_refresh.try_send(());

        let (tx, replies) =
            smithay::reexports::calloop::channel::channel::<(bool, bool, crate::wireless::Reply)>();
        let wireless_jobs = crate::wireless::Jobs(std::array::from_fn(|_| {
            let (sender, rx) = std::sync::mpsc::sync_channel::<crate::wireless::Job>(4);
            let tx = tx.clone();
            mywm::worker::spawn(move || {
                while let Ok(job) = rx.recv() {
                    let _ = tx.send((
                        job.bluetooth(),
                        matches!(job, crate::wireless::Job::Power(..)),
                        crate::wireless::run(job),
                    ));
                }
            });
            sender
        }));
        event_loop
            .handle()
            .insert_source(replies, |event, _, data| {
                if let smithay::reexports::calloop::channel::Event::Msg((bt, power, result)) = event
                {
                    if power {
                        data.state.radio_pending[bt as usize] = false;
                        data.state.radio_completed[bt as usize] = Some(std::time::Instant::now());
                    }
                    let _ = data.state.radio_refresh.try_send(());
                    if let Some(m) = data
                        .state
                        .wireless_menu
                        .as_mut()
                        .filter(|m| m.bluetooth == bt)
                    {
                        m.busy = false;
                        match result {
                            Ok(rows) => {
                                m.rows = rows;
                                m.first = 0;
                                m.selected = 0;
                                m.status = if bt {
                                    "Select a device or pair new"
                                } else {
                                    "Choose a network"
                                }
                                .into();
                            }
                            Err(e) => m.status = e.chars().take(150).collect(),
                        }
                    }
                }
            })
            .unwrap();
        let control_jobs = crate::control_queue::Queue::new();
        use mywm::ui::Control;
        enum ControlNotice{
            Receipt{kind:Control,result:std::io::Result<(u8,Option<bool>)>,read_only:bool,revision:u64,epoch:u64,explicit_audio:bool},
            Topology{kind:Control},
        }
        let revisions = control_jobs.clone();
        let (control_tx, control_rx) = smithay::reexports::calloop::channel::channel::<ControlNotice>();
        let watch_jobs=control_jobs.clone();let watch_tx=control_tx.clone();
        let (audio_watch_rearm,audio_watch_supervisor)=crate::audio_watch::lifecycle();
        mywm::worker::spawn(move||audio_watch_supervisor.run(|kind,observation|{
            use crate::audio_watch::Observation;
            let (_,notify)=match observation{
                Observation::Changed=>watch_jobs.external_audio_change(kind,false),
                Observation::Topology=>watch_jobs.external_audio_change(kind,true),
                Observation::Unavailable=>watch_jobs.audio_observation_unavailable(kind),
            };
            if notify{let _=watch_tx.send(ControlNotice::Topology{kind});}
        }));
        for audio in [false, true] {
            let jobs = control_jobs.clone();
            let control_tx = control_tx.clone();
            mywm::worker::spawn(move || loop {
                let job = jobs.recv(audio);
                let (kind, output, read_only) = (job.kind, job.output.clone(), job.read_only);
                let result=if matches!(kind,Control::Volume|Control::Microphone){
                    use mywm::controls::AudioAction;
                    let action=if read_only{AudioAction::Read}else if let Some(target)=job.target{AudioAction::Set(target)}
                        else if job.delta==0{AudioAction::Toggle}else{AudioAction::Relative(job.delta)};
                    // One symbolic-default operation with exact observed receipt fences. No optimistic
                    // mute publication, no retries of an unconfirmed write.
                    mywm::controls::audio_request(kind,action).map(|r|(r.value,Some(r.muted)))
                }else{
                    let mut remaining = job.delta;
                    loop {
                        // Only independently coalesced display writes may
                        // skip stale superseded targets before dispatch.
                        if job.target.is_some() && !jobs.current(kind, job.revision) {
                            break Err(std::io::Error::other("superseded control request"));
                        }
                        let delta=remaining.clamp(-127,127) as i8;
                        let result=match kind{
                            Control::Brightness|Control::Contrast if output=="winit"=>
                                Err(std::io::Error::other("hardware display control disabled in nested session")),
                            Control::Brightness if output.starts_with("HDMI")||output.starts_with("DP")=>
                                crate::ddc::device(&output).and_then(|p|crate::ddc::adjust(&p,0x10,delta,job.target)),
                            Control::Contrast=>crate::ddc::device(&output).and_then(|p|crate::ddc::adjust(&p,0x12,delta,job.target)),
                            _ if job.target.is_some()=>mywm::controls::set_value(kind,job.target.unwrap()),
                            _=>mywm::controls::adjust(kind,delta),
                        };
                        remaining-=delta as i32;
                        if remaining==0||result.is_err()||delta==0{break result.map(|value|(value,None));}
                    }
                };
                let explicit_audio=jobs.complete(kind,job.revision);
                let _=control_tx.send(ControlNotice::Receipt{kind,result,read_only,revision:job.revision,epoch:job.audio_epoch,explicit_audio});
            });
        }
        event_loop.handle().insert_source(control_rx,move|event,_,data|{
            let smithay::reexports::calloop::channel::Event::Msg(notice)=event else{return;};
            let state=&mut data.state;
            match notice{
                ControlNotice::Topology{kind}=>{
                    let Some(epoch)=revisions.take_audio_topology(kind)else{return;};
                    let j=if kind==Control::Volume{0}else{1};
                    // A new receipt may already have overtaken the topology
                    // notice on a different sender; never clear that receipt.
                    if revisions.audio_epoch(kind)==epoch&&state.audio_receipt_epochs[j]!=epoch{
                        mywm::controls::publish_audio_mute(kind,None);
                        if kind==Control::Volume{state.panel_values[2]=None;}
                        reconcile_audio_osd(&mut state.osd,kind,None);
                    }
                }
                ControlNotice::Receipt{kind,result,read_only,revision,epoch,explicit_audio}=>{
                    if !revisions.admit_receipt(kind,revision,epoch,explicit_audio){return;}
                    if matches!(kind,Control::Volume|Control::Microphone){
                        if explicit_audio&&result.is_ok(){audio_watch_rearm.successful_explicit_receipt();}
                        let j=if kind==Control::Volume{0}else{1};
                        state.audio_receipt_epochs[j]=epoch;
                        mywm::controls::publish_audio_mute(kind,result.as_ref().ok().and_then(|(_,mute)|*mute));
                        let actual=result.as_ref().ok().map(|(value,_)|*value);
                        if kind==Control::Volume{state.panel_values[2]=actual;}
                        reconcile_audio_osd(&mut state.osd,kind,actual);
                        if kind==Control::Microphone{
                            // A late reply must not replace a newer OSD or restart its timer.
                            if let Err(e)=result{if !read_only{eprintln!("control: {e}");}}
                            return; // independent input receipt, never a speaker level
                        }
                    }
                    match result{
                        Ok((value,_)) if !state.locked=>{
                            let i=match kind{Control::Brightness=>0,Control::Contrast=>1,Control::Volume=>2,Control::Microphone=>unreachable!()};
                            state.panel_values[i]=Some(value);
                            if !read_only{
                                #[cfg(debug_assertions)]
                                if std::env::var_os("MY_WM_TRACE_LATENCY").is_some(){eprintln!("OSD hardware confirmed {:?}",std::time::SystemTime::now());}
                                if let Some((shown,level,_))=&mut state.osd{if *shown==kind{*level=value;}}
                            }
                        }
                        Err(e) if !read_only=>{
                            if kind==Control::Volume{
                                if let Some((shown,level,_))=&mut state.osd{if *shown==kind{*level=255;}}
                            }
                            eprintln!("control: {e}");
                        },
                        _=>{}
                    }
                }
            }
        }).unwrap();
        let (auth_tx, auth_rx) = smithay::reexports::calloop::channel::channel::<bool>();
        event_loop
            .handle()
            .insert_source(auth_rx, |event, _, data| {
                if let smithay::reexports::calloop::channel::Event::Msg(ok) = event {
                    let pending=std::mem::take(&mut data.state.auth_pending);
                    if !pending || !data.state.locked || !data.state.internal_lock {return;}
                    data.state.auth_failed = !ok;
                    if ok {
                        data.state.internal_lock = false;
                        data.state.lock_allow_snapshot = false;
                        data.state.request_launcher_refresh();
                        data.state.locked = false;
                        if data.state.clipboard_generation == 0 {
                            data.state.publish_clipboard();
                        }
                        data.state.restore_lock_focus();
                        data.state.last_activity = std::time::Instant::now();
                    }
                }
            })
            .unwrap();
        let (boot_refresh, boot_requests) = std::sync::mpsc::sync_channel::<()>(1);
        let (boot_tx, boot_rx) = smithay::reexports::calloop::channel::channel();
        mywm::worker::spawn(move || {
            while boot_requests.recv().is_ok() {
                let entries = std::process::Command::new("/usr/bin/efibootmgr")
                    .output()
                    .ok()
                    .map(|o| crate::panel::boot_entries(&String::from_utf8_lossy(&o.stdout)))
                    .unwrap_or_default();
                if boot_tx.send(entries).is_err() {
                    break;
                }
            }
        });
        event_loop
            .handle()
            .insert_source(boot_rx, |event, _, data| {
                if let smithay::reexports::calloop::channel::Event::Msg(entries) = event {
                    data.state.boots = entries;
                    data.state.boot_index = data
                        .state
                        .boot_index
                        .min(data.state.boots.len().saturating_sub(1));
                }
            })
            .unwrap();
        let app_refresh = mywm::launcher::RefreshFence::default();
        let requested = app_refresh.worker_generation();
        let (refresh_apps, requests) = std::sync::mpsc::sync_channel(1);
        enum CatalogUpdate {
            List(u64, Vec<mywm::launcher::App>),
            Icons(u64, mywm::launcher::LauncherIcons),
        }
        let (tx, rx) = smithay::reexports::calloop::channel::channel();
        event_loop
            .handle()
            .insert_source(rx, |event, _, data| {
                let state = &mut data.state;
                if let smithay::reexports::calloop::channel::Event::Msg(update) = event {
                    match update {
                        CatalogUpdate::List(generation, apps) => {
                            if !state.app_refresh.publish(generation) { return; }
                            if state.apps != apps {
                                if let Some((_, selected)) = &mut state.menu {
                                    *selected = 0;
                                }
                            }
                            state.apps = apps;
                            state.app_revision = state.app_revision.wrapping_add(1);
                        }
                        CatalogUpdate::Icons(generation, icons) => {
                            if state.app_refresh.accepts_icons(generation)
                                && !Arc::ptr_eq(&state.app_icons, &icons)
                            {
                                state.app_icons = icons;
                                state.app_revision = state.app_revision.wrapping_add(1);
                            }
                        }
                    }
                }
            })
            .unwrap();
        mywm::worker::spawn(move || {
            use std::sync::atomic::Ordering;
            let mut last_scan = None;
            let mut icons = mywm::launcher::LauncherIconCache::default();
            while requests.recv().is_ok() {
                let generation = requested.load(Ordering::Acquire);
                if last_scan == Some(generation) { continue; }
                let Some(apps) = mywm::launcher::apps_while(
                    || requested.load(Ordering::Acquire) == generation,
                ) else { continue; };
                last_scan = Some(generation);
                // Publish even an unchanged catalog: each new opening has
                // its own fence. Do not delay actionable rows for decoding.
                if tx.send(CatalogUpdate::List(generation, apps.clone())).is_err() {
                    break;
                }
                if requested.load(Ordering::Acquire) != generation { continue; }
                let Some(cached_icons) = icons.refresh(&apps,
                    || requested.load(Ordering::Acquire) == generation) else { continue; };
                if tx.send(CatalogUpdate::Icons(generation, cached_icons)).is_err() {
                    break;
                }
            }
        });
        let share=crate::cast::Share::default();
        share.portal.set_wakeup(loop_signal.clone());
        Self {
            visibility: Default::default(),
            idle_inhibition: Default::default(),
            presentation_feedback: Default::default(),
            foreground_qos: crate::foreground_qos::Qos::new(),
            #[cfg(debug_assertions)]
            stats,
            forwarded_keys: Default::default(),
            consumed_dnd_keys: Default::default(),
            consumed_mic_keys: Default::default(),
            physical_keys: Default::default(),
            type_pending: false,
            share,
            workspace_selection: Default::default(),
            workspace_page: None,
            config_writer,
            input_config: input_config.clone(),
            mode_list: None,
            power_action: 10,
            boots: vec![],
            boot_refresh,
            boot_index: 0,
            settings_menu: None,
            quick_panel: None,
            radios: Default::default(),
            radio_refresh,
            battery: String::new(),
            media_checked: None,
            radio_checked: std::time::Instant::now(),
            radio_pending: [false; 2],
            radio_completed: [None; 2],
            history_cache: Default::default(),
            clipboard_menu_cache: Default::default(),
            history_notifications: false,
            running_offset: 0,
            background_items: Vec::new(),
            background_actions: None,
            history_offset: 0,
            history_motion: None,
            history_expanded: false,
            clipboard_writer,
            clock_app: Default::default(),
            wireless_menu: None,
            wireless_jobs,
            logout_confirm: false,
            timer_menu: None,
            timers: crate::panel::load_timers(),
            history_query: String::new(),
            dialog_query: String::new(),
            text_repeat: None,
            media: None,
            media_players: vec![],
            media_selected: None,
            media_jobs,
            media_refresh,
            panel_values: [None; 3],
            audio_receipt_epochs:[0;2],
            panel_drag: None,
            display_request: None,
            display_scale_request: None,
            display_rollback: None,
            clipboard: {
                clipboard.limit = Some(input_config.clipboard_history_limit);
                clipboard.prune();
                clipboard
            },
            clipboard_tx,
            clipboard_loader,
            clipboard_generation: 0,
            clipboard_lock_epoch: 0,
            selection_writes: Default::default(),

            clipboard_menu: None,
            pending_clipboard: None,
            clipboard_capture: None,
            start_time,
            domain_displays: crate::session_domain::DomainDisplays::initial(dh.clone(),display_registration,event_loop.handle(),initial_internal),
            domain_outputs:Default::default(),
            domain_admission:Default::default(),
            domain_clients:Default::default(),
            domain_capabilities:Default::default(),
            isolate_workspace_focus,
            dispatch_domain: None,
            display_handle: dh,

            space,
            workspaces: vec![Vec::new(); mywm::policy::workspace_count()],
            native_wakeup: None,
            winit_wakeup: None,
            swipe: Default::default(),
            client_gesture: None,
            splits: vec![Default::default(); mywm::policy::workspace_count()],
            active_workspace: 0,
            children: vec![],
            groups: vec![],
            drag: None,
            compositor_drag_buttons: Default::default(),
            wire_pointer_buttons: Default::default(),
            dnd: None,
            cross_domain_drag:None,
            cursor_image: smithay::input::pointer::CursorImageStatus::default_named(),
            minimized: vec![],
            restore_rects: vec![],
            floating: Vec::new(),
            pending_toplevels: Vec::new(),
            center_dialogs: Vec::new(),
            window_order: Vec::new(),
            ipc_ids: Vec::new(),
            ipc_next_id: 1,
            ipc_subscribers: Vec::new(),
            notices: None,
            notice_buttons: 0,
            notice_history: false,
            notice_selected: 0,
            shm_dirty: false,
            hidden_import_dirty: Default::default(),
            dma_history: Default::default(),
            retired_surfaces: false,
            retired_buffers: false,
            dmabuf_imports: Default::default(),
            locked: false,
            prelock_focus: None,
            internal_lock: false,
            lock_allow_snapshot: false,
            external_lock_owner: Default::default(),
            lock_pointer: (0., 0.).into(),
            lock_password: Vec::new(),
            auth_pending: false,
            auth_failed: false,
            held_control: None,
            control_jobs,
            auth_tx,
            lock_confirmation: None,
            lock_surface: None,
            lock_surface_output: None,
            cursor_activity: Some(std::time::Instant::now()),
            last_activity: std::time::Instant::now(),
            screenshot: false,
            full_shots: 0,
            ipc_capture: None,
            ipc_capture_inflight: false,
            ipc_capture_result: None,
            ipc_capture_next: 1,
            selecting: false,
            frozen: None,
            selection_pointer: None,
            selection_drag: None,
            capture_flash: None,
            pending_frame: None,
            capture_jobs,
            selection_start: None,
            selection_end: None,
            capture_region: None,
            menu: None,
            osd: None,
            // Nested startup and native unlock already queue the first
            // refresh. Do not read every desktop file on the event thread.
            apps: Vec::new(),
            refresh_apps,
            app_refresh,
            app_revision: 0,
            app_icons: Default::default(),
            loop_signal,
            loop_handle: event_loop.handle(),
            socket_name,

            domain_protocols: [(crate::session_domain::DomainId::INITIAL,protocols)].into(),
            activation,
            activation_expiry: None,
            foreign,
            seat_state,
            clipboard_access,
            clipboard_lease_token:None,
            keyboard_origin:None,keyboard_drag:None,ime_input_blocked:false,keyboard_delivery_pending:false,
            #[cfg(debug_assertions)]
            keyboard_fixture:_keyboard_fixture,
            ime,dictation:None,dictation_key:0,dictating:None,dictation_keys:Default::default(),
            popup_handoff: Default::default(),
            active_popup_grab: None,
            implicit_popup_press: None,
            domain_seats:crate::domain_seats::DomainSeats::initial(seat.clone()),
            domain_selection:Default::default(),
            ime_provider_domain:crate::session_domain::DomainId::INITIAL,
            physical_keyboard_seat:None,
            isolated_focus:crate::domain_focus::WorkspaceFocus::new(),
            seat,
        }
    }

    fn init_wayland_listener(
        display: Display<MyWm>,
        event_loop: &mut EventLoop<'static, CalloopData>,
    ) -> (OsString,Option<ImeSupervisor>,bool,smithay::reexports::calloop::RegistrationToken,Option<ClientId>) {
        // Creates a new listening socket, automatically choosing the next available `wayland` socket name.
        let listening_socket = ListeningSocketSource::new_auto().unwrap();

        // Get the name of the listening socket.
        // Clients will connect to this socket.
        let socket_name = listening_socket.socket_name().to_os_string();

        let loop_handle = event_loop.handle();
        // A disconnected client can leave GPU fences permanently unsignalled.
        // ClientData runs without mutable compositor state; transfer only its
        // still-pending registration tokens to the event loop for removal.
        let (fence_cancel_tx, fence_cancel_rx) = smithay::reexports::calloop::channel::channel::<Vec<(u64, FenceToken)>>();
        // Keep one sender alive for the listening socket. Calloop pings on
        // Sender drop: Arc clones avoid an otherwise pointless extra wake
        // whenever an ordinary fence-free client disconnects.
        let fence_cancel_tx = Arc::new(fence_cancel_tx);
        loop_handle.insert_source(fence_cancel_rx, |event, _, data| {
            if let smithay::reexports::calloop::channel::Event::Msg(tokens) = event {
                for (_, token) in tokens { data.state.loop_handle.remove(token); }
            }
        }).expect("Failed to init fence cancellation source");

        let (domain_disconnect_tx,domain_disconnect_rx)=smithay::reexports::calloop::channel::channel::<crate::session_domain::DomainDisconnect>();
        let domain_disconnect_tx=Arc::new(domain_disconnect_tx);
        loop_handle.insert_source(domain_disconnect_rx,|event,_,data|{
            if let smithay::reexports::calloop::channel::Event::Msg(receipt)=event{
                for (_,token) in receipt.fences{data.state.loop_handle.remove(token);}
                data.state.domain_displays.disconnected(&receipt.owner);
                data.state.domain_clients.disconnected(&receipt.owner);
            }
        }).expect("Failed to init independent domain disconnect source");

        let mut ime = None;
        #[cfg(debug_assertions)]
        let mut initial_internal=None;
        #[cfg(not(debug_assertions))]
        let initial_internal=None;
        #[cfg(debug_assertions)]
        let mut keyboard_fixture = false;
        #[cfg(not(debug_assertions))]
        let keyboard_fixture = false;
        #[cfg(debug_assertions)]
        let wants_fixture = std::env::var_os("MYWM_PRIVATE_IME_SERVER_FD").is_some();
        #[cfg(not(debug_assertions))]
        let wants_fixture = false;
        if wants_fixture || std::env::var_os("MYWM_IME_EXEC").is_some() {
            #[cfg(debug_assertions)]
            let mut dh = display.handle();
            #[cfg(not(debug_assertions))]
            let dh = display.handle();
            smithay::wayland::input_method::InputMethodManagerState::new::<Self,_>(
                &dh, crate::handlers::ime::trusted_ime_client);
            crate::handlers::ime::register_passthrough(&dh);
            #[cfg(debug_assertions)]
            if wants_fixture {
                // A nested test owns its endpoint and has no supervised child.
                match crate::ime_connection::fixture_endpoint() {
                    Ok(stream) => {
                        let mut client = ClientState::new(fence_cancel_tx.clone());
                        client.trusted_ime = true;
                        client.domain_disconnect=Some(domain_disconnect_tx.clone());
                        let admitted=dh.insert_client(stream, Arc::new(client)).expect("private test IME");
                        initial_internal=Some(admitted.id());
                        keyboard_fixture = true;
                    }
                    Err(e) => eprintln!("private test IME unavailable: {e}"),
                }
            }
            if !wants_fixture {
                ime = Some(ImeSupervisor::new(fence_cancel_tx.clone(),domain_disconnect_tx.clone()));
                loop_handle.insert_idle(|data| data.state.start_ime());
            }
        }

        loop_handle
            .insert_source(listening_socket, move |client_stream, _, state| {
                // Inside the callback, you should insert the client into the display.
                //
                // You may also associate some data with the client when inserting the client.
                let peer=crate::foreground_qos::Peer::from_socket(&client_stream);
                if state.state.isolation_enabled(){
                    if let Err(e)=state.state.admit_isolated_client(client_stream,peer,fence_cancel_tx.clone(),domain_disconnect_tx.clone()){
                        eprintln!("Wayland independent domain admission: {e}");
                    }
                }else{
                    let watch=client_stream.try_clone();
                    let mut client=ClientState::new(fence_cancel_tx.clone());client.qos_peer=peer;client.domain_disconnect=Some(domain_disconnect_tx.clone());
                    match state.display_handle.insert_client(client_stream,Arc::new(client)){
                        Ok(client)=>state.state.domain_displays.register_app(crate::session_domain::DomainClientId{domain:crate::session_domain::DomainId::INITIAL,client:client.id()},watch),
                        Err(e)=>eprintln!("Wayland client admission: {e}"),
                    }
                }
            })
            .expect("Failed to init the wayland event source.");

        let registration=Self::register_domain_display(crate::session_domain::DomainId::INITIAL,display,&loop_handle)
            .expect("Failed to init Wayland display source");
        (socket_name,ime,keyboard_fixture,registration,initial_internal)
    }

    /// Register a backend's actual poll fd in the existing event loop. Never
    /// poll or dispatch a foreign display on behalf of this backend.
    pub(crate) fn register_domain_display(domain: crate::session_domain::DomainId,
        display: Display<MyWm>, loop_handle: &smithay::reexports::calloop::LoopHandle<'static,CalloopData>)
        -> Result<smithay::reexports::calloop::RegistrationToken, smithay::reexports::calloop::InsertError<Generic<Display<MyWm>>>> {
        let handle=display.handle();
        loop_handle.insert_source(Generic::new(display, Interest::READ, Mode::Level), move |_, display, data| {
            // Registration owns Display until the source is retired. The
            // callback runs on this event thread; no recursive dispatch.
            let before=data.state.dispatch_domain.replace(domain);
            let result=unsafe { display.get_mut().dispatch_clients(&mut data.state) };
            data.state.dispatch_domain=before;
            let dispatched = result?;
            if domain==crate::session_domain::DomainId::INITIAL{data.state.route_started_ime_provider();}
            if data.state.isolation_enabled(){
                let initial=crate::session_domain::DomainId::INITIAL;
                let active=data.state.domain_seats.active_domain();
                // Actual trusted input method sends and commits span the
                // original private provider and current editor display.
                // No all-domain scan, no need to wait for a frame.
                if active!=initial&&data.state.ime_provider_domain==active{
                    if domain==initial{data.state.domain_displays.flush_domain(active);}
                    else if domain==active{data.state.domain_displays.flush_domain(initial);}
                }
            }
            data.state.retire_dispatched_selection_sources(domain);
            data.state.sync_dispatched_domain_selection();
            data.state.retire_popup_handoff_if_ready();
            data.state.flush_keyboard_delivery();
            crate::drag::retire_dead_client_pointer_dnd(&mut data.state);
            data.state.dmabuf_imports.reap_disconnected(domain,&handle);
            // Nested redraws depend on the parent compositor. It may withhold
            // frame callbacks indefinitely, but sync and data offers must
            // still reach clients. Native flushes the initial display at the
            // end of the event-loop batch, independently of presentation.
            if domain != crate::session_domain::DomainId::INITIAL
                || (dispatched != 0 && data.state.native_wakeup.is_none())
            {
                data.state.domain_displays.flush_domain(domain);
            }
            Ok(PostAction::Continue)
        })
    }

    // A window may be mapped or stored in exactly one workspace. Ambiguous
    // or misplaced membership must never become a capture source.
    pub(crate) fn capture_bank_of(&self,window:&Window)->Option<mywm::policy::WorkspaceBank>{
        Self::capture_membership(&self.space,&self.workspaces,self.active_workspace,window)
    }
    pub(crate) fn capture_membership(space:&Space<Window>,workspaces:&[Vec<(Window,Point<i32,Logical>)>],active_workspace:usize,window:&Window)->Option<mywm::policy::WorkspaceBank>{
        use mywm::policy::WorkspaceBank;
        let mut owner=None;
        if space.element_location(window).is_some(){owner=Some(WorkspaceBank::of(active_workspace)?);}
        for (index,workspace) in workspaces.iter().enumerate(){
            if workspace.iter().any(|(w,_)|w==window){
                if owner.is_some(){return None;}
                owner=Some(WorkspaceBank::of(index)?);
            }
        }
        owner
    }
    pub(crate) fn refresh_capture_bank(&mut self){
        let active=self.active_workspace;
        let bank=mywm::policy::WorkspaceBank::of(active);
        let (space,workspaces)=(&self.space,&self.workspaces);
        self.share.validate_choices(|w|bank.is_some()&&Self::capture_membership(space,workspaces,active,w)==bank);
        let Some(window)=self.share.source_window().cloned() else{return;};
        if !self.window_order.contains(&window)||window.geometry().size.is_empty(){self.share.stop();return;}
        let bank=self.capture_bank_of(&window);
        self.share.update_window_bank(bank);
    }
    pub fn switch_workspace(&mut self, index: usize) {
        self.switch_workspace_inner(index, crate::drag::WorkspaceSwitch::Ordinary);
    }
    pub(crate) fn switch_workspace_by_command(&mut self, index: usize) {
        self.switch_workspace_inner(index, crate::drag::WorkspaceSwitch::Command);
    }
    pub(crate) fn switch_workspace_by_shortcut(&mut self, index: usize) {
        self.switch_workspace_inner(index, crate::drag::WorkspaceSwitch::Shortcut);
    }
    fn switch_workspace_inner(&mut self, index: usize, via: crate::drag::WorkspaceSwitch) {
        if self.locked || index == self.active_workspace || index >= self.workspaces.len()
            || mywm::policy::WorkspaceBank::of(index).is_none() {
            return;
        }
        self.cancel_popup_handoff();
        // Select a single genuine user drag before changing workspace
        // membership. A direct command can keep a client drag alive.
        // Only a shortcut can move the window family with the pointer.
        use crate::drag::{WorkspaceSwitch, WorkspaceTransfer};
        let carry_allowed = via != WorkspaceSwitch::Ordinary && !self.selecting && !self.screenshot
            && self.frozen.is_none() && self.full_shots == 0 && self.ipc_capture.is_none()
            && !self.ipc_capture_inflight && self.pending_frame.is_none()
            && self.share.prompt().is_none() && !crate::render::drawer_open(self)
            && !self.submenu_open() && self.panel_drag.is_none();
        let live_file = carry_allowed && self.drag.is_none() && self.dnd.is_some() && self.pointer_seat().get_pointer()
            .is_some_and(|p| crate::drag::live_client_pointer_dnd(&p)||self.bridged_drag_live());
        let window_move = self.drag.as_ref().filter(|d|
            carry_allowed && via == WorkspaceSwitch::Shortcut && !d.client_drag && !d.resize && d.button == 272 && self.dnd.is_none()
            && self.pointer_seat().get_pointer().is_some_and(|p| !p.is_grabbed())
            && self.space.element_location(&d.window).is_some()
            && d.window.toplevel().is_some_and(|t| t.alive()));
        let carried_owner = window_move.map(|d| d.window.clone());
        let mut members = carried_owner.as_ref().map(|w| self.workspace_members(w)).unwrap_or_default();
        // Preserve only the exact existing group/transient family in its
        // source workspace, not any unrelated or elsewhere-hidden window.
        let carry_members = carried_owner.is_some() && !members.is_empty()
            && members.iter().all(|w| self.window_workspace(w)==Some(self.active_workspace));
        let transfer = crate::drag::workspace_transfer(via, live_file, carry_members);
        let carry_file = transfer == WorkspaceTransfer::File;
        let mut carry_window = transfer == WorkspaceTransfer::Window;
        if !carry_window { members.clear(); }
        self.clipboard_focus(None);
        let focus = self.popup_keyboard_root().or_else(|| self.seat.get_keyboard().unwrap().current_focus());
        // Active lists are empty while displayed. Reuse their previous
        // allocation across switches instead of allocating a fresh vector
        // and discarding the destination's capacity on every keystroke.
        let mut windows = std::mem::take(&mut self.workspaces[self.active_workspace]);
        windows.clear();
        windows.extend(self.space.elements()
            .filter_map(|w| self.space.element_location(w).map(|p| (w.clone(), p))));
        // Keep the focused tile last so returning to a workspace restores it.
        if let Some(i) = windows.iter().position(|(w, _)| {
            w.toplevel()
                .is_some_and(|t| crate::resource_identity::same_optional(Some(t.wl_surface()),focus.as_ref()))
        }) {
            let item = windows.remove(i);
            windows.push(item);
        }
        // The seat leaves the outgoing focus/target even for a genuine
        // user-carried drag. Its ordinary last focus remains remembered.
        let bank_changed = mywm::policy::WorkspaceBank::of(self.active_workspace)
            != mywm::policy::WorkspaceBank::of(index);
        self.prepare_workspace_switch(Some(index), carry_file, carry_window);
        // The old focus/popup/grab cleanup must not have invalidated this
        // exact compositor drag. Otherwise make an ordinary switch.
        if carry_window && !self.drag.as_ref().is_some_and(|d| {
            carried_owner.as_ref()==Some(&d.window) && !d.client_drag && !d.resize
                && d.button==272 && self.space.element_location(&d.window).is_some()
                && d.window.toplevel().is_some_and(|t| t.alive())
        }) {
            carry_window=false;
            members.clear();
        }
        // Remove carried visible members from the outgoing saved list.
        // Their real placement remains under the pointer as the new bank
        // maps; the actual existing dragging offsets are not fabricated.
        let carried: Vec<_> = windows.extract_if(.., |(w, _)| members.contains(w)).collect();
        for (window, _) in windows.iter().chain(carried.iter()) {
            self.space.unmap_elem(window);
        }
        if carry_window {
            for (window, ws, _) in &mut self.minimized {
                if *ws == self.active_workspace && members.contains(window) { *ws = index; }
            }
        }
        self.workspaces[self.active_workspace] = windows;
        let destination_bank = mywm::policy::WorkspaceBank::of(index);
        if bank_changed && (self.screenshot || self.selecting || self.full_shots != 0 || self.ipc_capture.is_some()) {
            crate::render::fail_capture(self, "Workspace bank changed during capture");
        }
        self.workspace_selection.select(index);
        self.active_workspace = index;
        self.workspace_page=None;
        self.share.set_bank(destination_bank);
        let mut incoming = std::mem::take(&mut self.workspaces[index]);
        // Retile can remap a window while updating its geometry, which may
        // change Space's stacking order. Read the remembered focus before
        // draining the saved order, not from the post-retile stack.
        // An acknowledged initial configure can append an alive hidden
        // toplevel before its first buffer is attached, especially when
        // xdg_toplevel.suspended delays the client's first frame. It cannot
        // receive keyboard focus yet and must not displace a buffered peer.
        let remembered_focus = incoming.iter().rev()
            .find(|(w, _)| crate::transient::client_mapped(w))
            .map(|(w, _)| w.clone());
        for (window, location) in incoming.drain(..) {
            if window.toplevel().is_some_and(|t| t.alive()) {
                self.space.map_element(window, location, false);
            }
        }
        self.workspaces[index] = incoming;
        for (window, location) in carried {
            if window.toplevel().is_some_and(|t| t.alive()) {
                self.space.map_element(window, location, false);
            }
        }
        if carry_window {
            if let Some(d) = self.drag.as_mut() {
                // Retile leaves the moving tile under its held pointer;
                // real release finishes placement in the destination.
                d.moved = true;
                d.workspace_transferred = true;
            }
        }
        self.refresh_capture_bank();
        self.retile_with_hover_focus(false);
        let preferred = if carry_window { carried_owner } else { remembered_focus };
        let focus = self.replacement_focus(preferred);
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        if let Some(w)=focus { self.focus_client(&w,serial,true); }
        else {
            if self.isolation_enabled(){self.select_isolated_keyboard_focus(None,serial);}
            self.seat.get_keyboard().unwrap().set_focus(self,None,serial);
        }
        // Restore real pointer enter/motion without replacing the
        // destination's remembered keyboard focus.
        self.refresh_workspace_pointer();
    }

    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if let Some(hit)=self.ime_popup_hit(pos){return Some(hit);}
        self.space
            .element_under(pos)
            .and_then(|(window, location)| {
                window
                    .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                    .map(|(s, p)| (s, (p + location).to_f64()))
            })
    }
}

#[path = "ime_supervisor.rs"]
mod ime_supervisor;
use ime_supervisor::ImeSupervisor;

pub(crate) type FenceToken = smithay::reexports::calloop::RegistrationToken;

struct PendingFences<T> {
    connected: bool,
    next_slot: u64,
    tokens: Vec<(u64, T)>,
}
impl<T> Default for PendingFences<T> {
    fn default() -> Self { Self { connected: true, next_slot: 0, tokens: Vec::new() } }
}
impl<T> PendingFences<T> {
    fn reserve(&mut self) -> Option<u64> {
        if !self.connected { return None; }
        let slot = self.next_slot;
        self.next_slot = self.next_slot.checked_add(1)?;
        Some(slot)
    }
    fn track(&mut self, slot: u64, token: T) -> bool {
        if !self.connected { return false; }
        self.tokens.push((slot, token));
        true
    }
    fn finish(&mut self, slot: u64) -> bool {
        if let Some(i) = self.tokens.iter().position(|(id, _)| *id == slot) {
            self.tokens.swap_remove(i);
            true
        } else { false }
    }
    fn disconnect(&mut self) -> Vec<(u64, T)> {
        self.connected = false;
        std::mem::take(&mut self.tokens)
    }
}

pub struct ClientState {
    pub(crate) domain: crate::session_domain::DomainId,
    pub compositor_state: CompositorClientState,
    pub(crate) qos_peer: Option<Arc<crate::foreground_qos::Peer>>,
    pub(crate) trusted_ime: bool,
    pub(crate) clipboard_terminal_exe: std::sync::OnceLock<crate::clipboard_access::ExeIdentity>,
    pub(crate) clipboard_detached_parent: std::sync::OnceLock<crate::clipboard_access::DetachedClipboardParent>,
    fences: std::sync::Mutex<PendingFences<FenceToken>>,
    pub(crate) domain_disconnect:Option<Arc<smithay::reexports::calloop::channel::Sender<crate::session_domain::DomainDisconnect>>>,
    fence_cancel: Arc<smithay::reexports::calloop::channel::Sender<Vec<(u64, FenceToken)>>>,
}
impl ClientState {
    fn new(fence_cancel: Arc<smithay::reexports::calloop::channel::Sender<Vec<(u64, FenceToken)>>>) -> Self {
        Self::new_for_domain(crate::session_domain::DomainId::INITIAL, fence_cancel)
    }
    pub(crate) fn new_for_domain(domain: crate::session_domain::DomainId,
        fence_cancel: Arc<smithay::reexports::calloop::channel::Sender<Vec<(u64, FenceToken)>>>) -> Self {
        Self { domain, compositor_state: Default::default(), qos_peer: None, trusted_ime:false, clipboard_terminal_exe:Default::default(), clipboard_detached_parent:Default::default(), fences: Default::default(), domain_disconnect:None, fence_cancel }
    }
    pub(crate) fn reserve_fence(&self) -> Option<u64> {
        self.fences.lock().unwrap().reserve()
    }
    pub(crate) fn track_fence(&self, slot: u64, token: FenceToken) -> bool {
        self.fences.lock().unwrap().track(slot, token)
    }
    pub(crate) fn finish_fence(&self, slot: u64) -> bool {
        self.fences.lock().unwrap().finish(slot)
    }
}
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, client_id: ClientId, _reason: DisconnectReason) {
        let tokens = self.fences.lock().unwrap().disconnect();
        if let Some(tx)=&self.domain_disconnect{
            let receipt=crate::session_domain::DomainDisconnect{owner:crate::session_domain::DomainClientId{domain:self.domain,client:client_id},fences:tokens};
            let _=tx.send(receipt);
        }else if !tokens.is_empty(){let _=self.fence_cancel.send(tokens);}
    }
}

#[test]
fn pending_fence_disconnect_retires_only_this_clients_unsignalled_sources() {
    let mut a = PendingFences::default();
    let mut b = PendingFences::default();
    let first = a.reserve().unwrap();
    let second = a.reserve().unwrap();
    let other = b.reserve().unwrap();
    assert!(a.track(first, 1)); assert!(a.track(second, 2)); assert!(b.track(other, 3));
    assert!(a.finish(first)); assert!(!a.finish(first));
    let racing = a.reserve().unwrap();
    assert_eq!(a.disconnect(), vec![(second, 2)]);
    assert!(!a.finish(second)); assert!(!a.track(racing, 4)); assert!(a.reserve().is_none());
    assert!(a.disconnect().is_empty());
    assert!(b.finish(other)); assert!(b.disconnect().is_empty());
}

#[test]
fn pending_fence_tokens_close_unsignalled_source_and_preserve_other_client() {
    use smithay::reexports::calloop::{channel, EventLoop, generic::Generic, Interest, Mode, PostAction};
    use std::{io::Write, os::unix::net::UnixStream, time::Duration};
    let mut loop_: EventLoop<usize> = EventLoop::try_new().unwrap();
    let handle = loop_.handle();
    let (tx, rx) = channel::channel::<Vec<(u64, FenceToken)>>();
    let tx = Arc::new(tx);
    let cancel_handle = handle.downgrade();
    handle.insert_source(rx, move |event, _, _| {
        if let channel::Event::Msg(tokens) = event {
            for (_, token) in tokens { cancel_handle.upgrade().unwrap().remove(token); }
        }
    }).unwrap();
    let mut display = Display::<()>::new().unwrap();
    let (server_a, peer_a) = UnixStream::pair().unwrap();
    let (server_b, _peer_b) = UnixStream::pair().unwrap();
    let a = Arc::new(ClientState::new(tx.clone()));
    let b = Arc::new(ClientState::new(tx));
    let _client_a = display.handle().insert_client(server_a, a.clone()).unwrap();
    let _client_b = display.handle().insert_client(server_b, b.clone()).unwrap();
    let (reader_a, mut writer_a) = UnixStream::pair().unwrap();
    let (reader_b, mut writer_b) = UnixStream::pair().unwrap();
    let slot_a = a.reserve_fence().unwrap();
    let slot_b = b.reserve_fence().unwrap();
    let token_a = handle.insert_source(Generic::new(reader_a, Interest::READ, Mode::OneShot),
        |_, _, hits| { *hits += 10; Ok(PostAction::Remove) }).unwrap();
    let finished_b = b.clone();
    let token_b = handle.insert_source(Generic::new(reader_b, Interest::READ, Mode::OneShot),
        move |_, _, hits| { assert!(finished_b.finish_fence(slot_b)); *hits += 1; Ok(PostAction::Remove) }).unwrap();
    assert!(a.track_fence(slot_a, token_a)); assert!(b.track_fence(slot_b, token_b));
    // Real Wayland disconnect invokes ClientData, without a graphical display,
    // compositor GPU, native KMS or a manufactured call to disconnected().
    drop(peer_a);
    let mut hits = 0;
    for _ in 0..8 {
        display.dispatch_clients(&mut ()).unwrap();
        loop_.dispatch(Duration::ZERO, &mut hits).unwrap();
        if !a.fences.lock().unwrap().connected { break; }
    }
    assert!(!a.fences.lock().unwrap().connected);
    assert!(a.reserve_fence().is_none());
    assert!(!a.finish_fence(slot_a));
    assert_eq!(writer_a.write_all(b"a").unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
    writer_b.write_all(b"b").unwrap();
    loop_.dispatch(Duration::ZERO, &mut hits).unwrap();
    assert_eq!(hits, 1);
    assert!(!b.finish_fence(slot_b));
    assert!(b.fences.lock().unwrap().connected);
    assert!(b.fences.lock().unwrap().tokens.is_empty());
}

impl MyWm {
    pub fn type_clipboard(&mut self) {
        if self.locked || self.selecting || self.menu.is_some() {
            return;
        }
        let Some((bytes, false)) = self.clipboard.current.as_ref() else {
            return;
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            return;
        };
        // Bound work and XKB keycode range; do not truncate silently.
        if text.len() > 8192 || text.chars().collect::<std::collections::HashSet<_>>().len() > 248 {
            return;
        }
        let (map, codes) = crate::typing::keymap(text);
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus().is_none() || !keyboard.pressed_keys().is_empty() {
            return;
        }
        let original = keyboard.with_xkb_state(self, |ctx| unsafe {
            ctx.xkb()
                .lock()
                .unwrap()
                .keymap()
                .get_as_string(smithay::input::keyboard::xkb::KEYMAP_FORMAT_TEXT_V1)
        });
        if keyboard.set_keymap_from_string(self, map).is_err() {
            return;
        }
        for code in codes {
            for key in [
                smithay::backend::input::KeyState::Pressed,
                smithay::backend::input::KeyState::Released,
            ] {
                keyboard.input::<(), _>(
                    self,
                    code.into(),
                    key,
                    smithay::utils::SERIAL_COUNTER.next_serial(),
                    self.start_time.elapsed().as_millis() as u32,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            }
        }
        if let Err(e) = keyboard.set_keymap_from_string(self, original) {
            eprintln!("restore keyboard: {e}");
        }
    }
}

impl MyWm {
    pub fn history_position(&self) -> usize {
        let Some((start, time)) = self.history_motion else {
            return self.history_offset;
        };
        let t = (time.elapsed().as_secs_f64() / 0.14).min(1.);
        (self.history_offset as f64
            + (start as f64 - self.history_offset as f64) * (1. - t).powi(3))
        .round() as usize
    }
    pub fn settings_rows(&self) -> Vec<String> {
        let mut rows = self.input_config.rows();
        // History retention sliders preview without changing actual settings
        // or pruning data until the ordinary release commits the selection.
        if let Some((i, value)) = self.panel_drag.as_ref().and_then(PanelDrag::history_preview) {
            let key = if i == 16 { "clipboard_history_limit" } else { "notification_history_limit" };
            rows[i] = format!("{key} = {value}");
        }
        if let Some(o) = self.space.outputs().next() {
            if let Some(m) = o.current_mode() {
                rows.push(format!(
                    "display_mode = {}x{} @ {:.2} Hz",
                    m.size.w,
                    m.size.h,
                    m.refresh as f64 / 1000.
                ));
            } else {
                rows.push("display_mode = Unavailable".into());
            }
            rows.push(format!(
                "display_scale = {:.2}",
                o.current_scale().fractional_scale()
            ));
        }
        if let Some((_, _, deadline)) = self.display_rollback {
            rows.push(format!(
                "display_confirm = Keep? {} s",
                deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .as_millis()
                    .div_ceil(1000)
            ));
        }
        rows
    }
    pub fn adjust_display(&mut self, i: usize, d: i32) {
        let Some(o) = self.space.outputs().next() else {
            return;
        };
        if i == 2 && self.display_rollback.is_none() {
            return;
        }
        if i == 2 && d < 0 {
            self.revert_display();
            return;
        }
        if i == 2 {
            // A queued change has not been displayed or tested yet.
            if self.display_request.is_some() || self.display_scale_request.is_some() {
                return;
            }
            if o.name() != "winit" {
                if let Some(m) = o.current_mode() {
                    if let Err(e) = (crate::config::DisplayConfig {
                        width: m.size.w,
                        height: m.size.h,
                        refresh: m.refresh,
                        scale: o.current_scale().fractional_scale(),
                    })
                    .save(&o.name())
                    {
                        eprintln!("display save: {e}");
                        return;
                    }
                }
            }
            self.display_rollback = None;
            self.leave_display_confirmation();
            return;
        }
        let Some(current) = o.current_mode() else { return };
        let scale = o.current_scale().fractional_scale();
        if i == 0 {
            let modes = o.modes();
            let Some(index) = modes.iter().position(|m| *m == current) else { return };
            let next = (index as i32 + d).rem_euclid(modes.len() as i32) as usize;
            if next == index { return; }
            self.display_request = Some(modes[next]);
        } else if i == 1 {
            let next = (scale + d as f64 * 0.25).clamp(1., 3.);
            if next == scale { return; }
            self.display_scale_request = Some(next);
        } else {
            return;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        self.display_rollback.get_or_insert((current, scale, deadline)).2 = deadline;
    }
}

impl MyWm {
    fn leave_display_confirmation(&mut self) {
        if self.settings_menu == Some(mywm::ui::DISPLAY_CONFIRM_ROW) {
            self.settings_menu = Some(mywm::ui::DISPLAY_CONFIRM_ROW - 1);
        }
    }
    pub fn revert_display(&mut self) {
        if let Some((m, s, _)) = self.display_rollback.take() {
            self.display_request = Some(m);
            self.display_scale_request = Some(s);
            self.leave_display_confirmation();
        }
    }
    pub fn check_display_timeout(&mut self) {
        if self
            .display_rollback
            .is_some_and(|(_, _, t)| t <= std::time::Instant::now())
        {
            self.revert_display();
        }
    }
}

impl MyWm {
    pub fn spawn_client(&mut self, cmd: &mut std::process::Command) -> std::io::Result<()> {
        use smithay::reexports::calloop::{generic::Generic, Interest, Mode, PostAction};
        crate::scheduler::normalize_client(cmd);
        let child = cmd.spawn()?;
        let pid=child.id();
        let watched=child_pidfd(pid).ok().is_some_and(|fd|{
            self.loop_handle.insert_source(Generic::new(fd,Interest::READ,Mode::Level),move |_,_,data|{
                Ok(if data.state.reap_pid(pid){PostAction::Remove}else{PostAction::Continue})
            }).is_ok()
        });
        self.children.push((cmd.get_program().into(), child, watched));
        Ok(())
    }
    fn reap_pid(&mut self,pid:u32)->bool{
        let Some(index)=self.children.iter().position(|(_,child,_)|child.id()==pid)else{return true;};
        let (name,child,_)=&mut self.children[index];
        if !child_finished(name,child){return false;}
        self.children.swap_remove(index);
        if let Some(qos)=self.foreground_qos.as_mut() {qos.exited(pid);}
        true
    }
    pub fn has_polled_children(&self)->bool{
        self.children.iter().any(|(_,_,watched)|!*watched)
    }
    pub fn reap(&mut self) {
        let qos=&mut self.foreground_qos;
        self.children.retain_mut(|(name,child,watched)|{
            if *watched || !child_finished(name,child) {true}
            else {
                if let Some(qos)=qos.as_mut() {qos.exited(child.id());}
                false
            }
        });
    }
}


// Linux pidfds report child exit without process-global SIGCHLD handlers
// or a polling thread. Failure leaves the ordinary try_wait fallback intact.
fn child_pidfd(pid:u32)->std::io::Result<std::os::fd::OwnedFd>{
    use std::os::fd::FromRawFd;
    let fd=unsafe{libc::syscall(libc::SYS_pidfd_open,pid as libc::pid_t,0u32)};
    if fd<0{Err(std::io::Error::last_os_error())}else{Ok(unsafe{std::os::fd::OwnedFd::from_raw_fd(fd as i32)})}
}
fn child_finished(name:&std::ffi::OsStr,child:&mut std::process::Child)->bool{
    match child.try_wait(){
        Ok(None)=>false,
        Ok(Some(status))=>{if !status.success(){eprintln!("{name:?} exited with {status}");}true},
        Err(e)=>{eprintln!("wait {name:?}: {e}");true}
    }
}
#[test]
fn child_pidfd_notifies_without_polling(){
    use smithay::reexports::calloop::{EventLoop,generic::Generic,Interest,Mode,PostAction};
    let mut child=std::process::Command::new("/bin/sh").args(["-c","sleep .03; exit 17"]).spawn().unwrap();
    let fd=match child_pidfd(child.id()){Ok(fd)=>fd,Err(e)=>{let _=child.wait();eprintln!("pidfd unsupported: {e}");return;}};
    let mut ev=EventLoop::<Option<i32>>::try_new().unwrap();
    ev.handle().insert_source(Generic::new(fd,Interest::READ,Mode::Level),move |_,_,result|{
        if let Some(status)=child.try_wait()?{*result=status.code();Ok(PostAction::Remove)}else{Ok(PostAction::Continue)}
    }).unwrap();
    let mut result=None;
    ev.dispatch(Some(std::time::Duration::from_secs(2)),&mut result).unwrap();
    assert_eq!(result,Some(17));
}

#[cfg(test)]
#[test]
fn clipboard_worker_generation_fences_replaced_and_locked_results() {
    assert!(clipboard_result_current(false,7,7));
    assert!(!clipboard_result_current(false,8,7));
    assert!(!clipboard_result_current(true,7,7));
    let (mut generation,mut epoch)=(7,3);
    lock_clipboard_generations(&mut generation,&mut epoch);
    // Even after unlock, neither pre-lock external/history match nor
    // unencoded pre-lock screenshot may publish to the clipboard.
    assert!(!clipboard_result_current(false,generation,7));
    assert!(!clipboard_result_current(false,epoch,3));
    assert!(clipboard_result_current(false,generation,8));
    assert!(clipboard_result_current(false,epoch,4));
    let (mut startup_generation,mut startup_epoch)=(0,0);
    lock_clipboard_generations(&mut startup_generation,&mut startup_epoch);
    assert_eq!((startup_generation,startup_epoch),(0,1));
}
