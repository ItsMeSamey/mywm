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
    time::Duration,
};

#[derive(Default)]
pub struct Stats {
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
    pub validation_pending_imports: usize,
    pub hidden_import_evictions: u64,
    pub hidden_import_scans: u64,
    pub hidden_dma_history_evictions: u64,
    pub hidden_import_misses: u64,
    pub hidden_gbm_reclaimed_bytes: u64,
    pub allocation_failures: u64,
    pub allocation_retry_skips: u64,
    pub allocation_fallbacks: u64,
    pub allocation_recoveries: u64,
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
fn cpu_us() -> u64 {
    let t = clock_gettime(ClockId::ProcessCPUTime);
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000
}
fn memory(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
        .unwrap_or_default()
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
        "ui_elements":a.ui,"blur_regions":a.frost,"locked":s.locked,"sharing":s.share.active(),
        "icons":s.app_icons.len(),"clipboard_entries":s.clipboard.history.len(),
        "clipboard_bytes":s.clipboard.history.iter().map(|b|b.len()).sum::<usize>(),
        "mapped_gbm_bytes":s.window_order.iter().filter_map(|w|w.toplevel()).map(|t|crate::shm::mapped_bytes(t.wl_surface())).sum::<usize>()
    });
    out["clipboard_resident_image_bytes"] = json!(s.clipboard.resident_image_bytes());
    out["presented"] = json!(a.presented);
    out["validation_import_evictions"] = json!(a.validation_import_evictions);
    out["validation_pending_imports"] = json!(a.validation_pending_imports);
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
pub fn next_deadline(s:&MyWm)->std::time::Instant{
    let a=&s.stats;
    s.start_time+std::time::Duration::from_millis(a.last_ms.saturating_add(if a.last_windows==a.opened+a.closed{30000}else{2500}))
}
pub fn tick(s: &mut MyWm) {
    let a = &s.stats;
    let elapsed = s.start_time.elapsed().as_millis() as u64 - a.last_ms;
    if elapsed < 30000 && (elapsed < 2500 || a.last_windows == a.opened + a.closed) {
        return;
    }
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
fn path(display: &str) -> io::Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::other("missing XDG_RUNTIME_DIR"))?;
    if display.contains('/') || display.is_empty() {
        return Err(io::Error::other("invalid display name"));
    }
    Ok(PathBuf::from(dir).join(format!("mywm-{display}.stats")))
}
// Account for the driver's host allocations and client mappings separately.
// Run on demand outside the event loop, even when the caller cannot read smaps.
fn mapping_stats(out: &mut Value) {
    // Multiple planes and duplicated descriptors can reference one allocation.
    // These are shared buffer capacities, independent of GPU residency.
    if let Ok(entries) = fs::read_dir("/proc/self/fdinfo") {
        let mut buffers = std::collections::HashMap::new();
        for entry in entries.flatten() {
            let Ok(info) = fs::read_to_string(entry.path()) else {
                continue;
            };
            if info.lines().any(|line| line.starts_with("exp_name:")) {
                let inode = memory(&info, "ino:");
                if inode != 0 {
                    buffers.insert(inode, memory(&info, "size:"));
                }
            }
        }
        out["dmabuf_count"] = json!(buffers.len());
        out["dmabuf_capacity_bytes"] = json!(buffers.values().sum::<u64>());
    }
    if let Ok(text) = fs::read_to_string("/proc/self/smaps_rollup") {
        out["pss_kib"] = json!(memory(&text, "Pss:"));
        out["private_dirty_kib"] = json!(memory(&text, "Private_Dirty:"));
    }
    if let Ok(text) = fs::read_to_string("/proc/self/smaps") {
        let mut totals = [0u64; 3];
        let mut class = None;
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("Rss:") {
                if let Some(idx) = class {
                    totals[idx] += value
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(0);
                }
            } else if line
                .split_whitespace()
                .next()
                .is_some_and(|v| v.contains('-'))
            {
                class = if line.ends_with("/dev/nvidiactl") {
                    Some(0usize)
                } else if line.contains("memfd:wayland-shm") {
                    Some(1)
                } else if line.contains("/libnvidia-") {
                    Some(2)
                } else {
                    None
                };
            }
        }
        out["nvidia_control_kib"] = json!(totals[0]);
        out["wayland_shm_kib"] = json!(totals[1]);
        out["nvidia_libraries_kib"] = json!(totals[2]);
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
    let (tx, rx) = std::sync::mpsc::sync_channel::<(UnixStream, Value)>(1);
    std::thread::Builder::new()
        .name("mywm-stats".into())
        .spawn(move || {
            while let Ok((mut stream, mut report)) = rx.recv() {
                mapping_stats(&mut report);
                let _ = stream.write_all(report.to_string().as_bytes());
            }
        })?;
    ev.handle()
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, l, data| {
                if let Ok((stream, _)) = l.accept() {
                    if stream.set_nonblocking(true).is_ok() {
                        let _ = tx.try_send((stream, snapshot(&data.state, true)));
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| io::Error::other(e.error))?;
    Ok(())
}
pub fn report() -> Result<(), Box<dyn std::error::Error>> {
    let display = std::env::var("WAYLAND_DISPLAY")?;
    let mut buf = String::new();
    let stream = UnixStream::connect(path(&display)?)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.take(256 * 1024).read_to_string(&mut buf)?;
    let mut v: Value = serde_json::from_str(&buf)?;
    let pid = v["pid"].as_u64().ok_or("missing pid")?;
    if let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) {
        v["fds"] = json!(fds.count());
    }
    let gpu = std::process::Command::new("nvidia-smi")
        .output()
        .ok()
        .and_then(|o| gpu_mib(&String::from_utf8_lossy(&o.stdout), pid));
    v["nvidia_process_mib"] = json!(gpu);
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}
fn gpu_mib(text: &str, pid: u64) -> Option<u64> {
    text.lines().find_map(|l| {
        let mut words = l.split_whitespace().rev();
        if words.next()? != "|" {
            return None;
        }
        let mib = words.next()?.strip_suffix("MiB")?.parse().ok()?;
        words.next()?;
        if !matches!(words.next()?, "G" | "C" | "C+G") {
            return None;
        }
        (words.next()?.parse::<u64>().ok()? == pid).then_some(mib)
    })
}
#[test]
fn process_metrics() {
    assert_eq!(memory("VmRSS: 123 kB\nRssAnon: 42 kB", "RssAnon:"), 42);
    let rows = "| 0 N/A N/A 99 G kitty 148MiB |\n| 0 N/A N/A 7 G mywm 8MiB |";
    assert_eq!(gpu_mib(rows, 7), Some(8));
    assert_eq!(gpu_mib(rows, 9), None);
}
