//! Read-only snapshots. Driver utilities and detailed memory accounting run
//! in the requesting process, never on the compositor thread.
use crate::{CalloopData, MyWm};
use serde_json::{json, Value};
use smithay::reexports::{
    calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction},
    rustix::time::{clock_gettime, ClockId},
};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{
        atomic::{AtomicU8, Ordering},
        mpsc::SyncSender,
        Arc,
    },
    time::Duration,
};

#[derive(Clone, Copy)]
pub(crate) struct NativeCacheSample {
    pub scanout: smithay::backend::allocator::SwapchainDiagnostic,
    pub dmabuf: usize,
    pub fbo: usize,
}
#[derive(Default)]
pub struct Stats {
    periodic_log: bool,
    pub drags: u64,
    pub icon_frames: u64,
    pub wakeups: u64,
    pub commits: u64,
    pub queued: u64,
    pub presented: u64,
    pub pending_flip_ms: u64,
    pub flip_stalls: u64,
    pub late_flips: u64,
    pub skipped: u64,
    pub renders: u64,
    pub created: u64,
    pub destroyed: u64,
    pub buffers_destroyed: u64,
    pub trims: u64,
    pub validation_import_evictions: u64,
    pub dmabuf_import_rejected: u64,
    pub validation_pending_imports: usize,
    pub idle_import_pending: usize,
    pub idle_import_evictions: u64,
    pub idle_import_misses: u64,
    pub idle_import_grace_seconds: u64,
    pub hidden_import_evictions: u64,
    pub hidden_import_scans: u64,
    pub hidden_dma_history_evictions: u64,
    pub hidden_import_misses: u64,
    pub hidden_gbm_reclaimed_bytes: u64,
    pub activation_expired: u64,
    pub activation_expiry_wakes: u64,
    pub display_cleanup_runs: u64,
    pub display_cleanup_failures: u64,
    pub allocation_failures: u64,
    pub allocation_retry_skips: u64,
    pub allocation_fallbacks: u64,
    pub allocation_recoveries: u64,
    pub pressure_trims: u64,
    // Fixed-size allocator/cache counts sampled at native draw boundary.
    // None on non-native backend; not a claim about physical VRAM.
    pub(crate) native_cache_sample: Option<NativeCacheSample>,
    pub frost: usize,
    pub ui: usize,
    pub direct: bool,
    pub opened: u64,
    pub closed: u64,
    last_ms: u64,
    last_cpu: u64,
    last_frames: u64,
    last_presented: u64,
    last_wakes: u64,
    last_commits: u64,
    last_windows: u64,
}
impl Stats {
    // Read once near the compositor uptime baseline, not on a frame or
    // maintenance wake. No default background logger or new config write.
    pub(crate) fn from_startup() -> Self {
        Self {
            periodic_log: std::env::var_os("MYWM_LOG_STATS").as_deref()
                == Some(std::ffi::OsStr::new("1")),
            last_cpu: cpu_us(),
            ..Self::default()
        }
    }

    fn log_interval_ms(&self) -> Option<u64> {
        self.periodic_log.then(|| {
            if self.last_windows == self.opened + self.closed { 30000 } else { 2500 }
        })
    }
}
fn cpu_us() -> u64 {
    let t = clock_gettime(ClockId::ProcessCPUTime);
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000
}
fn memory(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
        .unwrap_or_default()
}
// Reuse the existing fixed-size lifetime counters. Do not add a driver
// query, per-frame profiling, or a second allocation-accounting scheme.
fn gpu_resource_accounting(a: &Stats) -> Value {
    use smithay::backend::resource_stats::{self, Class};
    let samples = resource_stats::snapshot();
    let classes: serde_json::Map<String, Value> = Class::ALL.into_iter().map(|class| {
        let v=samples[class as usize];
        (class.name().into(),json!({
            "live_handles":v.live,"known_bytes":v.bytes,"unknown_size_handles":v.unknown,
            "peak_live_handles":v.peak,"peak_known_bytes":v.peak_bytes,
            "allocations":v.allocations,"releases":v.releases,
            "cumulative_known_allocated_bytes":v.allocated_bytes,
            "cumulative_known_released_bytes":v.released_bytes,
            "byte_semantics":class.semantics()
        }))
    }).collect();
    let [shm_storage, memory_storage, offscreen_storage, renderbuffer_storage, readback_storage] =
        resource_stats::storage_requests();
    json!({
        "classes":classes,
        "native_cache_counts":a.native_cache_sample.map(|v|json!({
            "primary_scanout_allocated_slots":v.scanout.slots,"primary_scanout_held_slots":v.scanout.held,
            "primary_scanout_width":v.scanout.width,"primary_scanout_height":v.scanout.height,
            "primary_scanout_format":format!("{:?}",v.scanout.format),
            "primary_scanout_known_capacity_bytes":v.scanout.known_capacity_bytes,
            "primary_scanout_held_known_capacity_bytes":v.scanout.held_known_capacity_bytes,
            "primary_scanout_unknown_capacity_slots":v.scanout.unknown_capacity_slots,
            "dmabuf_texture_cache_entries":v.dmabuf,"dmabuf_framebuffer_cache_entries":v.fbo,
            "scanout_semantics":"Current primary swapchain generation; capacity from cached pitch*height estimates, subset of allocator-owned class, not extra bytes or residency. Held capacity is subset of current scanout. Older still-held BOs can remain in allocator lifetime metrics."
        })),
        "gl_texture_delete_requests":resource_stats::texture_delete_requests(),
        "gl_storage_requests":{
            "shm_texture_definitions":shm_storage,
            "memory_texture_definitions":memory_storage,
            "offscreen_texture_definitions":offscreen_storage,
            "renderbuffer_storage":renderbuffer_storage,
            "readback_pbo_storage":readback_storage,
            "semantics":"Count of actual GL storage-definition calls; a driver may reuse storage or reject a request. Includes redefinition of existing texture handle."
        },
        "semantics":"Handle lifetimes and logical/capacity estimates, not physical VRAM. Imported and mapped storage can overlap; do not sum classes. Native cache counts are last draw samples; cross-field samples are not transactional."
    })
}

#[derive(Default)]
struct RootOwnerBin {
    roots: u64,
    known_root_gbm_mapping_bytes: u64,
}
impl RootOwnerBin {
    fn add(&mut self, bytes: usize) {
        self.roots = self.roots.saturating_add(1);
        self.known_root_gbm_mapping_bytes = self.known_root_gbm_mapping_bytes.saturating_add(bytes as u64);
    }
    fn json(&self) -> Value {
        json!({"roots":self.roots,"known_root_gbm_mapping_bytes":self.known_root_gbm_mapping_bytes})
    }
}
#[derive(Default)]
struct RootOwnerSummary {
    desktop_only: RootOwnerBin,
    capture_only: RootOwnerBin,
    both: RootOwnerBin,
    neither: RootOwnerBin,
}
impl RootOwnerSummary {
    fn add(&mut self, desktop_candidate: bool, explicit_live_capture: bool, bytes: usize) {
        match (desktop_candidate, explicit_live_capture) {
            (true, false) => &mut self.desktop_only,
            (false, true) => &mut self.capture_only,
            (true, true) => &mut self.both,
            (false, false) => &mut self.neither,
        }.add(bytes);
    }
    fn json(&self) -> Value {
        json!({
            "desktop_candidate_only":self.desktop_only.json(),
            "explicit_live_capture_only":self.capture_only.json(),
            "desktop_candidate_and_explicit_live_capture":self.both.json(),
            "neither_current_candidate":self.neither.json(),
            "semantics":"Each current Window root counted once; known GBM mapping capacity from the root's compositor cache only, not subsurfaces or exclusive/physical memory. Desktop candidate is prospective mapped visibility with output active and no lock/frozen replacement, not proof of pixels sampled. Explicit capture is the current live window/workspace admission, not parked/frozen display capture. Neither candidate does NOT mean safe to evict: old presented/pending native scanout and other holders are not observable here."
        })
    }
}

// Explicit existing control-socket request only. No periodic wake, extra
// listener, host mapping/fd enumeration, NVIDIA utility, or client identity.
// This is an on-demand view of known ownership, not a leak/VRAM estimate.
pub(crate) fn resource_summary(s: &MyWm) -> Value {
    let desktop_needed = s.visibility.is_output_active() && !s.locked && s.frozen.is_none();
    let captured = s.share.window();
    let captured_workspace = s.share.captured_workspace();
    let mut roots = RootOwnerSummary::default();
    for w in &s.window_order {
        let mapped = s.space.element_location(w).is_some();
        let live_capture = captured == Some(w) || crate::visibility::workspace_captures(
            captured_workspace, s.active_workspace, mapped, &s.workspaces, w);
        let bytes = w.toplevel().map_or(0, |t| crate::shm::mapped_bytes(t.wl_surface()));
        roots.add(mapped && desktop_needed, live_capture, bytes);
    }
    json!({
        "pid":std::process::id(),"uptime_ms":s.start_time.elapsed().as_millis() as u64,
        "output_active":s.visibility.is_output_active(),"frozen_replacement":s.frozen.is_some(),
        "capture_active_or_parked":s.share.any_active(),"capture_parked_or_blocked":s.share.has_parked(),
        "current_root_owners":roots.json(),
        "dmabuf_pending_requests":s.dmabuf_imports.len(),"dmabuf_pending_charged_bytes":s.dmabuf_imports.bytes(),
        "hidden_import_dirty_roots":s.hidden_import_dirty.len(),"dma_weak_history_roots":s.dma_history.len(),
        "hidden_import_evictions":s.stats.hidden_import_evictions,
        "hidden_import_misses":s.stats.hidden_import_misses,
        "hidden_gbm_reclaimed_bytes":s.stats.hidden_gbm_reclaimed_bytes,
        "frozen_rgba_logical_bytes":s.frozen.as_ref().map(|f|f.0.len()),
        "pending_capture_rgba_logical_bytes":s.pending_frame.as_ref().map(|f|f.rgba.len()),
        "capture_buffer_semantics":"Known CPU logical bytes only; these Arc payloads can share backing and worker-owned payloads are not enumerated. Do not sum with root mappings or allocator classes.",
        "gpu_resource_accounting":gpu_resource_accounting(&s.stats)
    })
}

#[test]
fn resource_summary_root_candidates_are_disjoint_and_do_not_infer_scanout_lifetime() {
    let mut r = RootOwnerSummary::default();
    r.add(true,false,12); r.add(false,true,24); r.add(true,true,48);
    // A mapped window replaced by a frozen scene can be neither current
    // candidate, yet an unresolved older scanout may still retain it.
    r.add(false,false,96); r.add(false,false,0);
    let v = r.json();
    assert_eq!(v["desktop_candidate_only"], json!({"roots":1,"known_root_gbm_mapping_bytes":12}));
    assert_eq!(v["explicit_live_capture_only"], json!({"roots":1,"known_root_gbm_mapping_bytes":24}));
    assert_eq!(v["desktop_candidate_and_explicit_live_capture"], json!({"roots":1,"known_root_gbm_mapping_bytes":48}));
    assert_eq!(v["neither_current_candidate"], json!({"roots":2,"known_root_gbm_mapping_bytes":96}));
    assert!(v["semantics"].as_str().unwrap().contains("does NOT mean safe to evict"));
}

fn snapshot(s: &MyWm, detail: bool) -> Value {
    let a = &s.stats;
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let ms = s.start_time.elapsed().as_millis() as u64;
    let cpu = cpu_us();
    let elapsed = ms.saturating_sub(a.last_ms).max(1);
    let mut out = json!({
        "pid":std::process::id(),"uptime_ms":ms,"cpu_us":cpu,"interval_ms":elapsed,
        "cpu_pct":(cpu.saturating_sub(a.last_cpu) as f64/(elapsed as f64*10.)*100.).round()/100.,
        "rss_kib":memory(&status,"VmRSS:"),"anon_kib":memory(&status,"RssAnon:"),
        "file_kib":memory(&status,"RssFile:"),"shared_kib":memory(&status,"RssShmem:"),
        "swap_kib":memory(&status,"VmSwap:"),"peak_kib":memory(&status,"VmHWM:"),
        "wakeups":a.wakeups,"commits":a.commits,"queued":a.queued,"renders":a.renders,
        "skipped":a.skipped,"idle_trims":a.trims,"direct":a.direct,
        "interval_frames":a.queued-a.last_frames,"interval_wakes":a.wakeups-a.last_wakes,"interval_commits":a.commits-a.last_commits,
        "surfaces":a.created.saturating_sub(a.destroyed),"created":a.created,"destroyed":a.destroyed,
        "buffers_destroyed":a.buffers_destroyed,"opened":a.opened,"closed":a.closed,
        "windows":s.window_order.len(),"mapped":s.space.elements().count(),"groups":s.groups.len(),
        "floating":s.floating.len(),"minimized":s.minimized.len(),"workspace":s.active_workspace,
        "ui_elements":a.ui,"blur_regions":a.frost,"locked":s.locked,"sharing":s.share.any_active(),
        "icons":s.app_icons.len(),"clipboard_entries":s.clipboard.history.len(),
        "clipboard_bytes":s.clipboard.history.iter().map(|b|b.len()).sum::<usize>(),
        "mapped_gbm_bytes":s.window_order.iter().filter_map(|w|w.toplevel()).map(|t|crate::shm::mapped_bytes(t.wl_surface())).sum::<usize>()
    });
    out["cpu_interval_semantics"] = json!(if a.last_ms==0{"since_compositor_startup"}else{"since_last_opt_in_periodic_sample"});
    out["clipboard_resident_image_bytes"] = json!(s.clipboard.resident_image_bytes());
    out["activation_tokens"] = json!(s.activation.tokens().count());
    out["activation_expiry_armed"] = json!(s.activation_expiry.is_some());
    out["activation_expired"] = json!(a.activation_expired);
    out["activation_expiry_wakes"] = json!(a.activation_expiry_wakes);
    out["display_cleanup_runs"] = json!(a.display_cleanup_runs);
    out["display_cleanup_failures"] = json!(a.display_cleanup_failures);
    out["presented"] = json!(a.presented);
    out["validation_import_evictions"] = json!(a.validation_import_evictions);
    out["dmabuf_import_rejected"] = json!(a.dmabuf_import_rejected);
    out["dmabuf_pending_requests"] = json!(s.dmabuf_imports.len());
    out["dmabuf_pending_charged_bytes"] = json!(s.dmabuf_imports.bytes());
    out["validation_pending_imports"] = json!(a.validation_pending_imports);
    out["idle_import_pending"] = json!(a.idle_import_pending);
    out["idle_import_evictions"] = json!(a.idle_import_evictions);
    out["idle_import_misses"] = json!(a.idle_import_misses);
    out["idle_import_grace_seconds"] = json!(a.idle_import_grace_seconds);
    out["hidden_import_evictions"] = json!(a.hidden_import_evictions);
    out["hidden_import_scans"] = json!(a.hidden_import_scans);
    out["hidden_dma_history_evictions"] = json!(a.hidden_dma_history_evictions);
    out["hidden_import_misses"] = json!(a.hidden_import_misses);
    out["hidden_gbm_reclaimed_bytes"] = json!(a.hidden_gbm_reclaimed_bytes);
    out["pending_flip_ms"] = json!(a.pending_flip_ms);
    out["flip_stalls"] = json!(a.flip_stalls);
    out["late_flips"] = json!(a.late_flips);
    out["interval_presented"] = json!(a.presented.saturating_sub(a.last_presented));
    out["allocation_failures"] = json!(a.allocation_failures);
    out["allocation_retry_skips"] = json!(a.allocation_retry_skips);
    out["allocation_fallbacks"] = json!(a.allocation_fallbacks);
    out["allocation_recoveries"] = json!(a.allocation_recoveries);
    out["pressure_trims"] = json!(a.pressure_trims);
    out["drags"] = json!(a.drags);
    out["drag_active"] = json!(s.dnd.is_some());
    out["drag_icon_frames"] = json!(a.icon_frames);
    out["bt_battery_count"] = json!(s.radios[1].batteries.len());
    out["hidden_gbm_bytes"] = json!(s
        .window_order
        .iter()
        .filter(|w| s.space.element_location(w).is_none())
        .filter_map(|w| w.toplevel())
        .map(|t| crate::shm::mapped_bytes(t.wl_surface()))
        .sum::<usize>());
    if detail { out["gpu_resource_accounting"] = gpu_resource_accounting(a); }
    if detail && !s.locked {
        out["layout"]=Value::Array(s.window_order.iter().enumerate().take(128).map(|(i,w)|{
            let rect=s.space.element_geometry(w).map(|r|[r.loc.x,r.loc.y,r.size.w,r.size.h]);
            let group=s.groups.iter().position(|g|g.contains(w));
            let mode=w.toplevel().map(|t|format!("{:?}",t.current_state().states));
            let mapped=w.toplevel().map(|t|crate::shm::mapped_bytes(t.wl_surface())).unwrap_or(0);
            json!({"gbm_bytes":mapped,"window":i,"group":group,"rect":rect,"floating":s.floating.contains(w),"states":mode})
        }).collect());
    }
    out
}
pub fn next_deadline(s: &MyWm) -> Option<std::time::Instant> {
    let a = &s.stats;
    a.log_interval_ms().map(|interval| s.start_time
        + std::time::Duration::from_millis(a.last_ms.saturating_add(interval)))
}
pub fn tick(s: &mut MyWm) {
    let a = &s.stats;
    let Some(interval) = a.log_interval_ms() else { return; };
    let elapsed = s.start_time.elapsed().as_millis() as u64 - a.last_ms;
    if elapsed < interval { return; }
    let v = snapshot(s, false);
    eprintln!("mywm.stats {v}");
    let a = &mut s.stats;
    a.last_ms = v["uptime_ms"].as_u64().unwrap();
    a.last_cpu = v["cpu_us"].as_u64().unwrap();
    a.last_frames = a.queued;
    a.last_presented = a.presented;
    a.last_wakes = a.wakeups;
    a.last_commits = a.commits;
    a.last_windows = a.opened + a.closed;
}
#[test]
fn periodic_logger_default_off_and_opt_in_preserves_old_deadlines() {
    let mut a = Stats::default();
    assert_eq!(a.log_interval_ms(), None);
    a.opened = 1;
    assert_eq!(a.log_interval_ms(), None);
    a.periodic_log = true;
    assert_eq!(a.log_interval_ms(), Some(2500));
    a.last_windows = 1;
    assert_eq!(a.log_interval_ms(), Some(30000));
    a.closed = 1;
    assert_eq!(a.log_interval_ms(), Some(2500));
    a.periodic_log = false;
    assert_eq!(a.log_interval_ms(), None);
}
fn path(display: &str) -> io::Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::other("missing XDG_RUNTIME_DIR"))?;
    if display.contains('/') || display.is_empty() {
        return Err(io::Error::other("invalid display name"));
    }
    Ok(PathBuf::from(dir).join(format!("mywm-{display}.stats")))
}
// Kernel fdinfo and host memory are measured only on the existing private
// diagnostics worker, not during frame rendering or in periodic idle ticks.
use std::collections::BTreeMap;

fn quantity(value: &str) -> Option<u64> {
    let mut words = value.split_whitespace();
    let number = words.next()?.parse::<u64>().ok()?;
    let factor = match words.next() {
        None | Some("B") => 1,
        Some("KiB") => 1024,
        Some("MiB") => 1024 * 1024,
        _ => return None,
    };
    if words.next().is_some() {
        return None;
    }
    number.checked_mul(factor)
}
#[derive(Default, Debug)]
struct DmaReport {
    fd_entries: u64,
    missing_identity: u64,
    sizes: BTreeMap<u64, Option<u64>>,
    conflicting_sizes: u64,
}
impl DmaReport {
    fn add(&mut self, text: &str) {
        if !text.lines().any(|l| l.starts_with("exp_name:")) {
            return;
        }
        self.fd_entries += 1;
        let inode = text
            .lines()
            .find_map(|l| l.strip_prefix("ino:"))
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|n| *n != 0);
        let Some(inode) = inode else {
            self.missing_identity += 1;
            return;
        };
        let size = text
            .lines()
            .find_map(|l| l.strip_prefix("size:"))
            .and_then(quantity);
        match self.sizes.entry(inode) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(size);
            }
            std::collections::btree_map::Entry::Occupied(mut e) => {
                if let (Some(old), Some(new)) = (*e.get(), size) {
                    if old != new {
                        self.conflicting_sizes += 1;
                    }
                    e.insert(Some(old.max(new)));
                } else if e.get().is_none() {
                    e.insert(size);
                }
            }
        }
    }
    fn json(&self) -> Value {
        let unknown = self.sizes.values().filter(|s| s.is_none()).count();
        let bytes = self
            .sizes
            .values()
            .flatten()
            .copied()
            .try_fold(0u64, u64::checked_add);
        json!({
            "unique_identified_buffers":self.sizes.len(),
            "fd_entries":self.fd_entries,
            "missing_identity_fd_entries":self.missing_identity,
            "unknown_size_buffers":unknown,
            "conflicting_size_observations":self.conflicting_sizes,
            "known_capacity_bytes":bytes,
            "complete":unknown==0 && self.missing_identity==0 && self.conflicting_sizes==0 && bytes.is_some(),
            "semantics":"Deduplicated by DMA-BUF inode, advertised capacity from fdinfo. Shared backing may be other process owned and overlaps GPU/mapping reports. Not physical VRAM or exclusive memory; unknown entries excluded."
        })
    }
}
#[derive(Default, Debug)]
struct DrmRecord {
    driver: String,
    pdev: Option<String>,
    client: Option<u64>,
    fd: u32,
    memory: BTreeMap<String, u64>,
}
fn drm_record(fd: u32, text: &str) -> Option<DrmRecord> {
    let mut r = DrmRecord {
        fd,
        ..Default::default()
    };
    let mut legacy = BTreeMap::new();
    for (key, value) in text.lines().filter_map(|line| line.split_once(':')) {
        let value = value.trim();
        match key {
            "drm-driver" => r.driver = value.into(),
            "drm-pdev" => r.pdev = Some(value.into()),
            "drm-client-id" => r.client = value.parse().ok(),
            _ => {
                // Kernel optional region stats. drm-memory is the deprecated
                // alias of drm-resident; prefer the present standard field.
                let mut standard = false;
                for prefix in [
                    "drm-total-",
                    "drm-shared-",
                    "drm-resident-",
                    "drm-purgeable-",
                    "drm-active-",
                ] {
                    if let Some(region) = key.strip_prefix(prefix) {
                        if !region.is_empty() {
                            if let Some(n) = quantity(value) {
                                r.memory.insert(key.into(), n);
                            }
                        }
                        standard = true;
                        break;
                    }
                }
                if !standard {
                    if let Some(region) = key.strip_prefix("drm-memory-").filter(|s| !s.is_empty())
                    {
                        if let Some(n) = quantity(value) {
                            legacy.insert(region.to_string(), n);
                        }
                    }
                }
            }
        }
    }
    if r.driver.is_empty() {
        return None;
    }
    for (region, n) in legacy {
        let key = if r.driver == "amdgpu" {
            format!("drm-resident-{region}")
        } else {
            format!("drm-memory-{region}")
        };
        r.memory.entry(key).or_insert(n);
    }
    Some(r)
}
#[derive(Default)]
struct DrmReport {
    // Kernel identifies duplicate open-file handles using client ID and
    // optional PCI device. Distinct client IDs are NOT a disjoint byte
    // accounting partition (shared buffers can overlap).
    identified: BTreeMap<(String, Option<String>, u64), (DrmRecord, u64)>,
    unidentified: Vec<DrmRecord>,
}
impl DrmReport {
    fn add(&mut self, r: DrmRecord) {
        let Some(id) = r.client else {
            self.unidentified.push(r);
            return;
        };
        let key = (r.driver.clone(), r.pdev.clone(), id);
        match self.identified.entry(key) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert((r, 1));
            }
            std::collections::btree_map::Entry::Occupied(mut e) => {
                let (previous, count) = e.get_mut();
                *count += 1;
                // Use one complete report rather than adding samples or
                // combining subsets observed at different instants.
                if r.memory.len() >= previous.memory.len() {
                    *previous = r;
                }
            }
        }
    }
    fn json(&self) -> Value {
        let client = |r: &DrmRecord, count: Option<u64>| {
            json!({
                "driver":r.driver,"pci_device":r.pdev,"drm_client_id":r.client,
                "matching_fd_entries":count,"sample_fd":r.fd,"memory_bytes":r.memory
            })
        };
        json!({
            "identified_clients":self.identified.values().map(|(r,n)|client(r,Some(*n))).collect::<Vec<_>>(),
            "unidentified_fd_entries":self.unidentified.iter().map(|r|client(r,None)).collect::<Vec<_>>(),
            "semantics":"Kernel DRM fdinfo values by client ID/device, duplicate fd samples not added. Missing region fields mean not reported. Distinct clients and shared/total/resident/active categories overlap; no aggregate physical VRAM total is inferred. amdgpu drm-memory alias normalized to drm-resident; legacy keys from other drivers remain separate."
        })
    }
}

const MAP_GROUPS: [&str; 8] = [
    "wayland_shm",
    "other_memfd",
    "dev_shm",
    "nvidia_control",
    "nvidia_device",
    "drm_device",
    "nvidia_libraries",
    "other",
];
#[derive(Clone, Copy, Default, Debug)]
struct MapTotals {
    maps: u64,
    size: u64,
    rss: u64,
    pss: u64,
    swap: u64,
    private_dirty: u64,
}
fn mapping_group(line: &str) -> Option<usize> {
    let mut f = line.split_whitespace();
    let (lo, hi) = f.next()?.split_once('-')?;
    if u64::from_str_radix(lo, 16).is_err() || u64::from_str_radix(hi, 16).is_err() {
        return None;
    }
    // permissions, offset, device, inode; pathname can be absent
    for _ in 0..4 {
        f.next()?;
    }
    let p = f.next().unwrap_or("");
    Some(if p.contains("memfd:wayland-shm") {
        0
    } else if p.contains("memfd:") {
        1
    } else if p.starts_with("/dev/shm/") {
        2
    } else if p == "/dev/nvidiactl" {
        3
    } else if p.starts_with("/dev/nvidia") {
        4
    } else if p.starts_with("/dev/dri/") {
        5
    } else if p.contains("/libnvidia-") {
        6
    } else {
        7
    })
}
fn mapping_totals(text: &str) -> [MapTotals; 8] {
    let mut totals = [MapTotals::default(); 8];
    let mut class = None;
    for line in text.lines() {
        if let Some(group) = mapping_group(line) {
            class = Some(group);
            totals[group].maps += 1;
            continue;
        }
        let Some(group) = class else {
            continue;
        };
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(n) = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
        else {
            continue;
        };
        let v = &mut totals[group];
        match key {
            "Size" => v.size += n,
            "Rss" => v.rss += n,
            "Pss" => v.pss += n,
            "Swap" => v.swap += n,
            "Private_Dirty" => v.private_dirty += n,
            _ => {}
        }
    }
    totals
}
fn mapping_stats(out: &mut Value) {
    if let Ok(entries) = fs::read_dir("/proc/self/fdinfo") {
        let mut dma = DmaReport::default();
        let mut drm = DrmReport::default();
        for entry in entries.flatten() {
            let Ok(fd) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(info) = fs::read_to_string(entry.path()) else {
                continue;
            };
            dma.add(&info);
            if let Some(r) = drm_record(fd, &info) {
                drm.add(r);
            }
        }
        let d = dma.json();
        // Preserve legacy fields while making partial capacity explicit.
        out["dmabuf_count"] = d["unique_identified_buffers"].clone();
        out["dmabuf_capacity_bytes"] = d["known_capacity_bytes"].clone();
        out["dmabuf_fdinfo"] = d;
        out["drm_fdinfo"] = drm.json();
    }
    if let Ok(text) = fs::read_to_string("/proc/self/smaps_rollup") {
        let fields = [
            "Rss",
            "Pss",
            "Pss_Anon",
            "Pss_File",
            "Pss_Shmem",
            "Private_Dirty",
            "Swap",
            "SwapPss",
        ];
        let rollup: serde_json::Map<String, Value> = fields
            .into_iter()
            .filter_map(|key| {
                let value = text
                    .lines()
                    .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?;
                Some((format!("{key}_kib"), json!(value)))
            })
            .collect();
        out["pss_kib"] = rollup.get("Pss_kib").cloned().unwrap_or(Value::Null);
        out["private_dirty_kib"] = rollup
            .get("Private_Dirty_kib")
            .cloned()
            .unwrap_or(Value::Null);
        out["host_smaps_rollup"] = Value::Object(rollup);
    }
    if let Ok(text) = fs::read_to_string("/proc/self/smaps") {
        let totals = mapping_totals(&text);
        let groups: serde_json::Map<String, Value> = MAP_GROUPS
            .into_iter()
            .zip(totals)
            .map(|(name, v)| {
                (
                    name.into(),
                    json!({"mappings":v.maps,"virtual_kib":v.size,"rss_kib":v.rss,
                "pss_kib":v.pss,"swap_kib":v.swap,"private_dirty_kib":v.private_dirty}),
                )
            })
            .collect();
        out["nvidia_control_kib"] = json!(totals[3].rss);
        out["wayland_shm_kib"] = json!(totals[0].rss);
        out["nvidia_libraries_kib"] = json!(totals[6].rss);
        out["host_mapping_groups"] = json!({"groups":groups,
            "semantics":"Host process maps classified by pathname, not GPU memory. Shared mappings occur in both compositor and client RSS; PSS is proportional. Virtual span, RSS, PSS, swap and driver capacity are distinct, not additive."});
    }
}
// Reserve the single queued snapshot before touching compositor state. The
// worker releases this permit as soon as it receives a job, so one active
// report plus one waiting report remain possible just as before. Closed is
// terminal: dropping a queued or failed-send permit cannot reopen the gate.
const SNAPSHOT_READY: u8 = 0;
const SNAPSHOT_RESERVED: u8 = 1;
const SNAPSHOT_CLOSED: u8 = 2;

struct SnapshotAdmission(AtomicU8);
impl Default for SnapshotAdmission {
    fn default() -> Self { Self(AtomicU8::new(SNAPSHOT_READY)) }
}
impl SnapshotAdmission {
    fn reserve(self: &Arc<Self>) -> Option<SnapshotPermit> {
        self.0.compare_exchange(SNAPSHOT_READY, SNAPSHOT_RESERVED, Ordering::AcqRel, Ordering::Relaxed)
            .ok().map(|_| SnapshotPermit(self.clone()))
    }
    fn close(&self) {
        self.0.store(SNAPSHOT_CLOSED, Ordering::Release);
    }
}
struct SnapshotPermit(Arc<SnapshotAdmission>);
impl Drop for SnapshotPermit {
    fn drop(&mut self) {
        let _ = self.0.0.compare_exchange(SNAPSHOT_RESERVED, SNAPSHOT_READY, Ordering::Release, Ordering::Relaxed);
    }
}
struct SnapshotWorkerLifetime(Arc<SnapshotAdmission>);
impl Drop for SnapshotWorkerLifetime {
    fn drop(&mut self) { self.0.close(); }
}

fn submit_snapshot<T>(
    tx: &SyncSender<(T, SnapshotPermit)>,
    admission: &Arc<SnapshotAdmission>,
    capture: impl FnOnce() -> T,
) -> bool {
    let Some(permit) = admission.reserve() else { return false; };
    // Only the event-loop producer uses tx, and every waiting message owns
    // its permit, so Full is impossible under this protocol. Fail closed
    // on any send failure, including a disconnected worker.
    match tx.try_send((capture(), permit)) {
        Ok(()) => true,
        Err(error) => { admission.close(); drop(error); false }
    }
}

pub fn listen(ev: &EventLoop<CalloopData>, s: &MyWm) -> io::Result<()> {
    let p = path(&s.socket_name.to_string_lossy())?;
    if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_socket()) {
        fs::remove_file(&p)?;
    }
    let listener = UnixListener::bind(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let admission = Arc::new(SnapshotAdmission::default());
    let worker_lifetime = SnapshotWorkerLifetime(admission.clone());
    let (tx, rx) = std::sync::mpsc::sync_channel::<((UnixStream, Value), SnapshotPermit)>(1);
    std::thread::Builder::new()
        .name("mywm-stats".into())
        .spawn(move || {
            let _lifetime = worker_lifetime;
            while let Ok(((mut stream, mut report), permit)) = rx.recv() {
                drop(permit);
                mapping_stats(&mut report);
                // This private worker, not the compositor, can wait briefly
                // for a caller reading expanded diagnostic records.
                if stream.set_nonblocking(false).is_ok()
                    && stream
                        .set_write_timeout(Some(Duration::from_secs(2)))
                        .is_ok()
                {
                    let _ = stream.write_all(report.to_string().as_bytes());
                }
            }
        })?;
    ev.handle()
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, l, data| {
                if let Ok((stream, _)) = l.accept() {
                    if stream.set_nonblocking(true).is_ok() {
                        let _ = submit_snapshot(&tx, &admission, || (stream, snapshot(&data.state, true)));
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| io::Error::other(e.error))?;
    Ok(())
}
#[test]
fn diagnostics_busy_queue_does_not_capture_discarded_snapshots() {
    let admission = Arc::new(SnapshotAdmission::default());
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let mut captures = 0;
    assert!(submit_snapshot(&tx, &admission, || { captures += 1; 11 }));
    assert!(!submit_snapshot(&tx, &admission, || { captures += 1; 99 }));
    assert_eq!(captures, 1);
    let (active, permit) = rx.try_recv().unwrap();
    assert_eq!(active, 11);
    drop(permit); // worker now handles active report, with one queued slot free
    assert!(submit_snapshot(&tx, &admission, || { captures += 1; 22 }));
    assert!(!submit_snapshot(&tx, &admission, || { captures += 1; 99 }));
    assert_eq!(captures, 2);
    let (waiting, permit) = rx.try_recv().unwrap();
    assert_eq!(waiting, 22);
    drop(permit);
    assert!(submit_snapshot(&tx, &admission, || 33));
    assert_eq!(rx.try_recv().unwrap().0, 33);
}

#[test]
fn diagnostics_snapshot_permit_drop_and_disconnect_remain_fail_closed() {
    let admission = Arc::new(SnapshotAdmission::default());
    let permit = admission.reserve().unwrap();
    assert!(admission.reserve().is_none());
    drop(permit);
    let worker_lifetime = SnapshotWorkerLifetime(admission.clone());
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    assert!(submit_snapshot(&tx, &admission, || 11));
    drop(worker_lifetime);
    drop(rx); // destroys queued permit, must not reopen a closed gate
    assert!(admission.reserve().is_none());
    assert!(!submit_snapshot(&tx, &admission, || panic!("closed worker captured")));

    // A disconnect racing an already admitted capture is discovered by the
    // failed send and also makes all subsequent requests cheap.
    let admission = Arc::new(SnapshotAdmission::default());
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    assert!(!submit_snapshot(&tx, &admission, || { drop(rx); 22 }));
    assert!(admission.reserve().is_none());
    assert!(!submit_snapshot(&tx, &admission, || panic!("disconnected worker recaptured")));
}

pub fn report() -> Result<(), Box<dyn std::error::Error>> {
    let display = std::env::var("WAYLAND_DISPLAY")?;
    let mut buf = String::new();
    let stream = UnixStream::connect(path(&display)?)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.take(2 * 1024 * 1024).read_to_string(&mut buf)?;
    let mut v: Value = serde_json::from_str(&buf)?;
    let pid = v["pid"].as_u64().ok_or("missing pid")?;
    if let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) {
        v["fds"] = json!(fds.count());
    }
    let gpu = std::process::Command::new("nvidia-smi")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| gpu_devices(&String::from_utf8_lossy(&o.stdout), pid))
        .unwrap_or_default();
    // Preserve the simple legacy value for an unambiguous one-device report.
    // Multiple driver rows are shown separately, not guessed/summed.
    v["nvidia_process_mib"] = json!(if gpu.len() == 1 {
        gpu.values().next().copied().flatten()
    } else {
        None
    });
    v["nvidia_process_devices"] = json!({
        "rows":gpu.into_iter().map(|((index,gi,ci),memory)|json!({
            "gpu_index":index,"gpu_instance":gi,"compute_instance":ci,"memory_mib":memory
        })).collect::<Vec<_>>(),
        "semantics":"nvidia-smi reported process memory per GPU/instance, not allocation-class attribution. No result means unavailable/not listed. Do not add logical compositor capacity, fdinfo, or host mappings."
    });
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}
type GpuRows = BTreeMap<(u32, Option<u32>, Option<u32>), Option<u64>>;
fn gpu_devices(text: &str, pid: u64) -> GpuRows {
    let mut out = GpuRows::new();
    for line in text.lines() {
        if !line.trim_start().starts_with('|') || !line.trim_end().ends_with('|') {
            continue;
        }
        let fields: Vec<_> = line.trim().trim_matches('|').split_whitespace().collect();
        let Some(kind) = fields.iter().position(|s| matches!(*s, "G" | "C" | "C+G")) else {
            continue;
        };
        // Current table: GPU GI CI PID Type name Memory. Older table
        // without MIG: GPU PID Type name Memory. Never inspect name.
        if !matches!(kind, 2 | 4) || fields[kind - 1].parse::<u64>().ok() != Some(pid) {
            continue;
        }
        let Ok(index) = fields[0].parse::<u32>() else {
            continue;
        };
        let (gi, ci) = if kind == 4 {
            (fields[1].parse().ok(), fields[2].parse().ok())
        } else {
            (None, None)
        };
        let memory = fields
            .last()
            .and_then(|v| v.strip_suffix("MiB"))
            .and_then(|v| v.parse::<u64>().ok())
            .or_else(|| {
                (fields.last() == Some(&"MiB"))
                    .then(|| fields.get(fields.len().checked_sub(2)?)?.parse().ok())
                    .flatten()
            });
        let entry = out.entry((index, gi, ci)).or_insert(memory);
        // Duplicate rows of the same process/device are not added.
        if let Some(n) = memory {
            *entry = Some(entry.map_or(n, |old| old.max(n)));
        }
    }
    out
}
#[cfg(test)]
fn gpu_mib(text: &str, pid: u64) -> Option<u64> {
    let rows = gpu_devices(text, pid);
    if rows.len() == 1 {
        rows.values().next().copied().flatten()
    } else {
        None
    }
}
#[test]
fn process_metrics() {
    assert_eq!(memory("VmRSS: 123 kB\nRssAnon: 42 kB", "RssAnon:"), 42);
    let rows = "| 0 N/A N/A 99 G kitty 148MiB |\n| 0 N/A N/A 7 G mywm 8MiB |";
    assert_eq!(gpu_mib(rows, 7), Some(8));
    assert_eq!(gpu_mib(rows, 9), None);
}

#[test]
fn fdinfo_dma_dedup_and_unknown_capacity() {
    let mut r = DmaReport::default();
    r.add("ino: 17\nsize: 4096\nexp_name: amdgpu\n");
    r.add("ino: 17\nsize: 4 KiB\nexp_name: amdgpu\n");
    r.add("ino: 21\nsize: 2 MiB\nexp_name: test\n");
    r.add("ino: 23\nexp_name: test\n");
    r.add("size: 128\nexp_name: test\n");
    r.add("ino: 90\nsize: 99999\n"); // not dma-buf
    let v = r.json();
    assert_eq!(v["unique_identified_buffers"], 3);
    assert_eq!(v["fd_entries"], 5);
    assert_eq!(v["known_capacity_bytes"], 2 * 1024 * 1024 + 4096);
    assert_eq!(v["unknown_size_buffers"], 1);
    assert_eq!(v["missing_identity_fd_entries"], 1);
    assert_eq!(v["complete"], false);
    r.add("ino: 17\nsize: 8192\nexp_name: test\n");
    assert_eq!(r.json()["conflicting_size_observations"], 1);
    assert_eq!(quantity("15"), Some(15));
    assert_eq!(quantity("15 B"), Some(15));
    assert_eq!(quantity("4 KiB"), Some(4096));
    assert_eq!(quantity("1 MB"), None);
    assert_eq!(quantity("18446744073709551615 MiB"), None);
}
#[test]
fn fdinfo_drm_client_identity_alias_and_no_double_count() {
    let mut r = DrmReport::default();
    let amd="drm-driver: amdgpu\ndrm-pdev: 0000:03:00.0\ndrm-client-id: 7\ndrm-total-vram: 12 MiB\ndrm-memory-vram: 9 MiB\ndrm-resident-vram: 8 MiB\ndrm-shared-vram: 3 MiB\n";
    r.add(drm_record(11, amd).unwrap());
    r.add(drm_record(19, amd).unwrap());
    r.add(drm_record(20, &amd.replace("0000:03:00.0", "0000:04:00.0")).unwrap());
    r.add(
        drm_record(
            24,
            "drm-driver: i915\ndrm-client-id: 7\ndrm-memory-system: 3000\ndrm-shared-system: 999\n",
        )
        .unwrap(),
    );
    r.add(drm_record(25, "drm-driver: i915\ndrm-total-system: 5 KiB\n").unwrap());
    let v = r.json();
    let clients = v["identified_clients"].as_array().unwrap();
    assert_eq!(clients.len(), 3);
    assert_eq!(v["unidentified_fd_entries"].as_array().unwrap().len(), 1);
    let d = clients
        .iter()
        .find(|c| c["pci_device"] == "0000:03:00.0")
        .unwrap();
    assert_eq!(d["matching_fd_entries"], 2);
    let m = &d["memory_bytes"];
    assert_eq!(m["drm-total-vram"], 12 * 1024 * 1024);
    assert_eq!(m["drm-resident-vram"], 8 * 1024 * 1024);
    assert!(m.get("drm-memory-vram").is_none());
    assert_eq!(clients[2]["memory_bytes"]["drm-memory-system"], 3000);
    assert!(drm_record(26, "ino: 7\ndrm-memory-system: 2 KiB\n").is_none());
    assert_eq!(
        drm_record(30, "drm-driver: amdgpu\ndrm-memory-vram: 7 KiB")
            .unwrap()
            .memory["drm-resident-vram"],
        7168
    );
}
#[test]
fn host_smaps_buckets_are_disjoint_and_proportional() {
    let text="1000-2000 rw-s 00000000 00:01 4 /memfd:wayland-shm (deleted)\nSize: 4 kB\nRss: 4 kB\nPss: 2 kB\n2000-3000 rw-s 00000000 00:01 5 /memfd:other (deleted)\nSize: 4 kB\nRss: 4 kB\nPss: 4 kB\n3000-4000 rw-s 00000000 00:02 6 /dev/nvidiactl\nSize: 4 kB\nRss: 3 kB\nPss: 3 kB\n4000-5000 rw-p 00000000 00:00 0\nSize: 4 kB\nRss: 1 kB\nPss: 1 kB\nSwap: 3 kB\nPrivate_Dirty: 1 kB\n";
    let t = mapping_totals(text);
    assert_eq!(t[0].rss, 4);
    assert_eq!(t[0].pss, 2);
    assert_eq!(t[1].rss, 4);
    assert_eq!(t[3].rss, 3);
    assert_eq!(t[7].swap, 3);
    assert_eq!(t.iter().map(|x| x.rss).sum::<u64>(), 12);
    assert_eq!(t.iter().map(|x| x.pss).sum::<u64>(), 10);
}
#[test]
fn nvidia_rows_dedup_and_no_cross_device_guess() {
    let rows="| 0 N/A N/A 7 G my video app 78MiB |\n| 0 N/A N/A 7 C same 78 MiB |\n| 1 N/A N/A 7 G some other 32MiB |\n| 2 N/A N/A 9 G irrelevant 99MiB |";
    let got = gpu_devices(rows, 7);
    assert_eq!(got.len(), 2);
    assert_eq!(got[&(0, None, None)], Some(78));
    assert_eq!(got[&(1, None, None)], Some(32));
    assert_eq!(gpu_mib(rows, 7), None);
    assert_eq!(gpu_mib("| 0 7 G app 8MiB |", 7), Some(8));
}
