use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;
#[derive(Clone, Debug, Default)]
pub struct Media {
    pub bus: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub position: i64,
    pub duration: i64,
    pub artwork: Option<std::sync::Arc<tiny_skia::Pixmap>>,
    pub artwork_key: u64,
}
pub fn players() -> Vec<Media> {
    let Ok(c) = Connection::session() else {
        return vec![];
    };
    let Ok(db) = Proxy::new(
        &c,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    ) else {
        return vec![];
    };
    let Ok(names): Result<Vec<String>, _> = db.call("ListNames", &()) else {
        return vec![];
    };
    let mut players = Vec::new();
    for bus in names
        .into_iter()
        .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
    {
        let Ok(p) = Proxy::new(
            &c,
            bus.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        ) else {
            continue;
        };
        let Ok(status) = p.get_property::<String>("PlaybackStatus") else {
            continue;
        };
        if status == "Stopped" {
            continue;
        }
        let Ok(meta) = p.get_property::<HashMap<String, OwnedValue>>("Metadata") else {
            continue;
        };
        let title = meta
            .get("xesam:title")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or("Unknown track")
            .to_owned();
        let artist = meta
            .get("xesam:artist")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default()
            .join(", ");
        let mut m = Media {
            bus: bus.clone(),
            title,
            artist,
            playing: status == "Playing",
            position: p.get_property::<i64>("Position").unwrap_or(0),
            duration: meta
                .get("mpris:length")
                .and_then(|v| i64::try_from(v).ok())
                .unwrap_or(0),
            artwork_key: 0,
            artwork: meta
                .get("mpris:artUrl")
                .and_then(|v| <&str>::try_from(v).ok())
                .and_then(artwork),
        };
        let timeline = mywm::media_time::Timeline::new(m.position, m.duration);
        m.position = timeline.position;
        m.duration = timeline.duration.unwrap_or(0);
        if let Some(a) = &m.artwork {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            a.data().hash(&mut h);
            m.artwork_key = h.finish();
        }
        players.push(m);
    }
    players.sort_by(|a, b| b.playing.cmp(&a.playing).then(a.bus.cmp(&b.bus)));
    players
}
pub fn send_action(c: &Connection, bus: &str, method: &str) -> zbus::Result<()> {
    let p = zbus::blocking::proxy::Builder::<Proxy>::new(c)
        .destination(bus)?
        .path("/org/mpris/MediaPlayer2")?
        .interface("org.mpris.MediaPlayer2.Player")?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()?;
    if let Some(n) = method
        .strip_prefix("Seek:")
        .and_then(|s| s.parse::<i64>().ok())
    {
        p.call_noreply("Seek", &(n,))
    } else {
        p.call_noreply(method, &())
    }
}
#[cfg(test)]
pub fn action(bus: &str, method: &str) {
    if let Ok(c) = Connection::session() {
        if let Ok(p) = Proxy::new(
            &c,
            bus,
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        ) {
            if let Some(n) = method
                .strip_prefix("Seek:")
                .and_then(|s| s.parse::<i64>().ok())
            {
                let _ = p.call::<_, _, ()>("Seek", &(n,));
            } else {
                let _ = p.call::<_, _, ()>(method, &());
            }
        }
    }
}

fn file_path(url: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let raw = url.strip_prefix("file://")?.as_bytes();
    if raw.first() != Some(&b'/') {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = std::str::from_utf8(raw.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    if out.contains(&0) {
        return None;
    }
    Some(std::ffi::OsString::from_vec(out).into())
}
fn artwork(url: &str) -> Option<std::sync::Arc<tiny_skia::Pixmap>> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let path = file_path(url)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x800)
        .open(&path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
        return None;
    }
    let key = (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
    );
    thread_local! {static CACHE:std::cell::RefCell<std::collections::VecDeque<((u64,u64,u64,i64,i64),Option<std::sync::Arc<tiny_skia::Pixmap>>)>>=const{std::cell::RefCell::new(std::collections::VecDeque::new())};}
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(i) = cache.iter().position(|(k, _)| *k == key) {
            let entry = cache.remove(i)?;
            let result = entry.1.clone();
            cache.push_front(entry);
            return result;
        }
        let mut bytes = Vec::new();
        file.take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 8 * 1024 * 1024 {
            return None;
        }
        let result = mywm::ui::thumbnail(&bytes, 96)
            .or_else(|| jpeg(&bytes))
            .map(std::sync::Arc::new);
        cache.push_front((key, result.clone()));
        cache.truncate(16);
        result
    })
}
#[test]
fn artwork_paths() {
    assert_eq!(
        file_path("file:///tmp/a%20b.jpg").unwrap(),
        std::path::Path::new("/tmp/a b.jpg")
    );
    assert!(file_path("https://example.com/a").is_none());
    assert!(file_path("file://host/a").is_none());
    assert!(file_path("file:///a%00").is_none());
    assert!(file_path("file:///a%2").is_none());
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake(std::sync::Arc<std::sync::atomic::AtomicI64>, i64, i64);
    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Fake {
        #[zbus(property)]
        fn playback_status(&self) -> &str {
            "Playing"
        }
        #[zbus(property)]
        fn position(&self) -> i64 {
            self.1
        }
        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, OwnedValue> {
            let mut m = HashMap::new();
            m.insert(
                "xesam:title".into(),
                OwnedValue::from(zbus::zvariant::Str::from("Test track")),
            );
            m.insert("mpris:length".into(), OwnedValue::from(self.2));
            m
        }
        fn play_pause(&self) {
            self.0.store(1, std::sync::atomic::Ordering::SeqCst);
        }
        fn seek(&self, offset: i64) {
            self.0.store(offset, std::sync::atomic::Ordering::SeqCst);
        }
    }
    #[test]
    fn fast_action_does_not_wait_for_player() {
        if std::env::var_os("MY_WM_TEST_MPRIS").is_none() {
            return;
        }
        struct Slow(std::sync::Arc<std::sync::atomic::AtomicBool>);
        #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
        impl Slow {
            fn pause(&self) {
                std::thread::sleep(std::time::Duration::from_millis(750));
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bus = "org.mpris.MediaPlayer2.mywm_slow_test";
        let _service = zbus::blocking::connection::Builder::session()
            .unwrap()
            .name(bus)
            .unwrap()
            .serve_at("/org/mpris/MediaPlayer2", Slow(done.clone()))
            .unwrap()
            .build()
            .unwrap();
        let c = Connection::session().unwrap();
        let start = std::time::Instant::now();
        send_action(&c, bus, "Pause").unwrap();
        let elapsed = start.elapsed();
        eprintln!("MPRIS dispatch: {:?}", elapsed);
        assert!(elapsed < std::time::Duration::from_millis(200));
        assert!(!done.load(std::sync::atomic::Ordering::SeqCst));
        for _ in 0..100 {
            if done.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("pause was not delivered");
    }
    #[test]
    fn mpris_untrusted_duration_and_position() {
        if std::env::var_os("MY_WM_TEST_MPRIS").is_none() { return; }
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
        for (suffix, position, duration, expected) in [
            ("live", 60_000_000, i64::MAX, (60_000_000, 0)),
            ("invalid", i64::MAX, -1, (0, 0)),
            ("bounded", i64::MAX, 120_000_000, (120_000_000, 120_000_000)),
        ] {
            let name = format!("org.mpris.MediaPlayer2.mywm_duration_{suffix}");
            let _service = zbus::blocking::connection::Builder::session().unwrap()
                .name(name.as_str()).unwrap()
                .serve_at("/org/mpris/MediaPlayer2", Fake(calls.clone(),position,duration)).unwrap()
                .build().unwrap();
            let p=players().into_iter().find(|p|p.bus==name).unwrap();
            assert_eq!((p.position,p.duration),expected);
        }
    }
    #[test]
    fn mpris_integration() {
        if std::env::var_os("MY_WM_TEST_MPRIS").is_none() {
            return;
        }
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
        let _service = zbus::blocking::connection::Builder::session()
            .unwrap()
            .name("org.mpris.MediaPlayer2.mywm_test")
            .unwrap()
            .serve_at("/org/mpris/MediaPlayer2", Fake(calls.clone(), 30000000, 120000000))
            .unwrap()
            .build()
            .unwrap();
        let p = players()
            .into_iter()
            .find(|p| p.bus.ends_with("mywm_test"))
            .unwrap();
        assert_eq!(p.title, "Test track");
        assert_eq!(p.position, 30000000);
        assert_eq!(p.duration, 120000000);
        assert!(p.playing);
        action(&p.bus, "PlayPause");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        action(&p.bus, "Seek:-5000000");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), -5000000);
    }
}

fn jpeg(bytes: &[u8]) -> Option<tiny_skia::Pixmap> {
    let mut d = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    d.set_max_decoding_buffer_size(32 * 1024 * 1024);
    d.read_info().ok()?;
    let info = d.info()?;
    if u32::from(info.width) * u32::from(info.height) > 8000000 {
        return None;
    }
    d.scale(96, 96).ok()?;
    let raw = d.decode().ok()?;
    let info = d.info()?;
    let mut p = tiny_skia::Pixmap::new(info.width.into(), info.height.into())?;
    let channels = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => 3,
        jpeg_decoder::PixelFormat::L8 => 1,
        _ => return None,
    };
    for (dst, src) in p
        .data_mut()
        .chunks_exact_mut(4)
        .zip(raw.chunks_exact(channels))
    {
        dst.copy_from_slice(&[
            src[0],
            src[if channels == 3 { 1 } else { 0 }],
            src[if channels == 3 { 2 } else { 0 }],
            255,
        ]);
    }
    Some(p)
}

#[test]
#[ignore = "requires mpv-mpris and an isolated session bus"]
fn host_mpv_playback() {
    assert!(
        !players()
            .iter()
            .any(|p| p.bus.starts_with("org.mpris.MediaPlayer2.mpv")),
        "use dbus-run-session"
    );
    let mut child = std::process::Command::new("mpv")
        .args([
            "--no-terminal",
            "--no-resume-playback",
            "--no-save-position-on-quit",
            "--no-pause",
            "--ao=null",
            "--vo=null",
            "--length=8",
            "av://lavfi:sine",
        ])
        .spawn()
        .unwrap();
    let player = (0..30).find_map(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        players()
            .into_iter()
            .find(|p| p.bus.starts_with("org.mpris.MediaPlayer2.mpv") && p.playing)
    });
    let paused = player.as_ref().is_some_and(|p| {
        let c = Connection::session().unwrap();
        let start = std::time::Instant::now();
        send_action(&c, &p.bus, "Pause").unwrap();
        let paused = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            players().iter().any(|m| m.bus == p.bus && !m.playing)
        });
        eprintln!("Real mpv pause observed after {:?}", start.elapsed());
        paused
    });
    let _ = child.kill();
    let _ = child.wait();
    assert!(player.is_some() && paused);
}
