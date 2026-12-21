// DDC/CI MCCS over Linux i2c-dev. No external command or library.
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    path::Path,
    time::Duration,
};
unsafe extern "C" {
    fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
}
fn packet(payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x51, 0x80 | payload.len() as u8];
    p.extend_from_slice(payload);
    p.push(p.iter().fold(0x6e, |a, b| a ^ b));
    p
}
fn response(p: &[u8], feature: u8) -> io::Result<(u16, u16)> {
    if p.len() != 11
        || p[0] != 0x6e
        || p[1] != 0x88
        || p[2] != 2
        || p[3] != 0
        || p[4] != feature
        || p.iter().fold(0x50, |a, b| a ^ b) != 0
    {
        return Err(io::Error::other("invalid DDC/CI reply"));
    }
    let max = u16::from_be_bytes([p[6], p[7]]);
    let value = u16::from_be_bytes([p[8], p[9]]);
    if max == 0 || value > max {
        return Err(io::Error::other("invalid VCP range"));
    }
    Ok((value, max))
}
fn get(
    f: &mut (impl Read + Write),
    feature: u8,
    wait: impl Fn(Duration),
) -> io::Result<(u16, u16)> {
    let mut last = io::Error::other("DDC read failed");
    for attempt in 0..3 {
        let result = (|| {
            f.write_all(&packet(&[1, feature]))?;
            wait(Duration::from_millis(50 + attempt * 30));
            let mut reply = [0; 11];
            f.read_exact(&mut reply)?;
            response(&reply, feature)
        })();
        match result {
            Ok(v) => return Ok(v),
            Err(e) => last = e,
        }
        wait(Duration::from_millis(50));
    }
    Err(last)
}
pub fn adjust(path: &Path, feature: u8, delta: i8, target: Option<u8>) -> io::Result<u8> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    if unsafe { ioctl(f.as_raw_fd(), 0x0703, 0x37i32) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if delta == 0 && target.is_none() {
        let (v, m) = get(&mut f, feature, std::thread::sleep)?;
        return Ok((v as u32 * 100 / m as u32) as u8);
    }
    adjust_transport(&mut f, feature, delta, target, std::thread::sleep)
}
fn adjust_transport(
    f: &mut (impl Read + Write),
    feature: u8,
    delta: i8,
    target: Option<u8>,
    wait: impl Fn(Duration),
) -> io::Result<u8> {
    let (value, max) = get(f, feature, &wait)?;
    let step =
        (max as u32 * delta.unsigned_abs() as u32).div_ceil(100) as i32 * delta.signum() as i32;
    let next = match target {
        Some(v) => ((max as u32 * v as u32 + 50) / 100) as u16,
        None => (value as i32 + step).clamp(0, max as i32) as u16,
    };
    if next == value {
        return Ok((value as u32 * 100 / max as u32) as u8);
    }
    let [hi, lo] = next.to_be_bytes();
    f.write_all(&packet(&[3, feature, hi, lo]))?;
    wait(Duration::from_millis(50));
    let (actual, max) = get(f, feature, &wait)?;
    Ok((actual as u32 * 100 / max as u32) as u8)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packets() {
        assert_eq!(packet(&[1, 0x10]), [0x51, 0x82, 1, 0x10, 0xac]);
        let mut r = [0x6e, 0x88, 2, 0, 0x10, 0, 0, 100, 0, 42, 0];
        r[10] = r[..10].iter().fold(0x50, |a, b| a ^ b);
        assert_eq!(response(&r, 0x10).unwrap(), (42, 100));
        r[9] ^= 1;
        assert!(response(&r, 0x10).is_err());
    }
}

pub fn device(output: &str) -> io::Result<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("MY_WM_DDC_DEVICE") {
        return Ok(p.into());
    }
    let root = Path::new("/sys/class/drm");
    discover(root, output).or_else(|_| discover_edid(root, output))
}
// Read-only EDID identification for drivers that omit the DRM ddc symlink.
fn discover_edid(root: &Path, output: &str) -> io::Result<std::path::PathBuf> {
    let mut edids = Vec::new();
    for e in std::fs::read_dir(root)? {
        let p = e?.path();
        if p.file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(&format!("-{output}")))
            && std::fs::read_to_string(p.join("status"))
                .unwrap_or_default()
                .trim()
                == "connected"
        {
            if let Ok(edid) = std::fs::read(p.join("edid")) {
                if valid_edid(&edid) {
                    edids.push(edid);
                }
            }
        }
    }
    if edids.len() != 1 {
        return Err(io::Error::other("no unique output EDID"));
    }
    let mut matches = Vec::new();
    for e in std::fs::read_dir("/sys/class/i2c-dev")? {
        let p = e?.path();
        let name = std::fs::read_to_string(p.join("name")).unwrap_or_default();
        if !(name.contains("NVIDIA i2c adapter")
            || name.contains("gmbus")
            || name.contains("AUX")
            || name.contains("DDC"))
        {
            continue;
        }
        let dev = Path::new("/dev").join(p.file_name().unwrap());
        if let Ok(edid) = read_edid(&dev) {
            if edid_matches(&edids[0], &edid) {
                matches.push(dev);
            }
        }
    }
    if matches.len() == 1 {
        Ok(matches.remove(0))
    } else {
        Err(io::Error::other(
            "no unique EDID-matched DDC bus; set MY_WM_DDC_DEVICE",
        ))
    }
}
fn valid_edid(e: &[u8]) -> bool {
    e.len() >= 128
        && e[..8] == [0, 255, 255, 255, 255, 255, 255, 0]
        && e[..128].iter().fold(0u8, |a, b| a.wrapping_add(*b)) == 0
}
fn edid_matches(a: &[u8], b: &[u8]) -> bool {
    valid_edid(a) && valid_edid(b) && a[..128] == b[..128]
}
fn read_edid(path: &Path) -> io::Result<[u8; 128]> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    if unsafe { ioctl(f.as_raw_fd(), 0x0703, 0x50i32) } < 0 {
        return Err(io::Error::last_os_error());
    }
    f.write_all(&[0])?;
    let mut edid = [0; 128];
    f.read_exact(&mut edid)?;
    Ok(edid)
}
#[cfg(test)]
#[test]
fn edid_identity() {
    let mut a = [0u8; 128];
    a[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
    a[127] = 6;
    assert!(edid_matches(&a, &a));
    let mut b = a;
    b[12] = 1;
    b[127] = 5;
    assert!(valid_edid(&b));
    assert!(!edid_matches(&a, &b));
    b[13] = 1;
    assert!(!valid_edid(&b));
}
fn discover(root: &Path, output: &str) -> io::Result<std::path::PathBuf> {
    let mut matches = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let p = entry?.path();
        if !p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(&format!("-{output}")))
        {
            continue;
        }
        if std::fs::read_to_string(p.join("status"))
            .unwrap_or_default()
            .trim()
            != "connected"
        {
            continue;
        }
        if let Ok(ddc) = p.join("ddc").canonicalize() {
            if let Some(name) = ddc.file_name() {
                if name.to_string_lossy().starts_with("i2c-") {
                    matches.push(Path::new("/dev").join(name));
                }
            }
        }
    }
    if matches.len() == 1 {
        Ok(matches.remove(0))
    } else {
        Err(io::Error::other(
            "no unique DDC bus for output; set MY_WM_DDC_DEVICE",
        ))
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    #[test]
    fn connected_output_only() {
        let root = tempfile::tempdir().unwrap();
        let bus = root.path().join("i2c-17");
        std::fs::create_dir(&bus).unwrap();
        for (name, status) in [
            ("card0-HDMI-A-1", "connected"),
            ("card1-HDMI-A-1", "disconnected"),
        ] {
            let p = root.path().join(name);
            std::fs::create_dir(&p).unwrap();
            std::fs::write(p.join("status"), status).unwrap();
            std::os::unix::fs::symlink(&bus, p.join("ddc")).unwrap();
        }
        assert_eq!(
            discover(root.path(), "HDMI-A-1").unwrap(),
            Path::new("/dev/i2c-17")
        );
        assert!(discover(root.path(), "DP-1").is_err());
        std::fs::write(root.path().join("card1-HDMI-A-1/status"), "connected").unwrap();
        assert!(discover(root.path(), "HDMI-A-1").is_err());
    }
}

#[cfg(test)]
mod virtual_monitor {
    use super::*;
    struct Monitor {
        values: [u16; 2],
        max: u16,
        reply: std::io::Cursor<Vec<u8>>,
        writes: usize,
        corrupt: bool,
    }
    impl Monitor {
        fn new() -> Self {
            Self {
                values: [40, 70],
                max: 100,
                reply: Default::default(),
                writes: 0,
                corrupt: false,
            }
        }
    }
    impl Write for Monitor {
        fn write(&mut self, p: &[u8]) -> io::Result<usize> {
            assert_eq!(p[0], 0x51);
            assert_eq!(p[1] & 0x7f, p.len() as u8 - 3);
            assert_eq!(p.iter().fold(0x6e, |a, b| a ^ b), 0);
            let i = match p[3] {
                0x10 => 0,
                0x12 => 1,
                _ => return Err(io::Error::other("unsupported feature")),
            };
            match p[2] {
                1 => {
                    let [mh, ml] = self.max.to_be_bytes();
                    let [vh, vl] = self.values[i].to_be_bytes();
                    let mut r = vec![0x6e, 0x88, 2, 0, p[3], 0, mh, ml, vh, vl];
                    r.push(r.iter().fold(0x50, |a, b| a ^ b) ^ u8::from(self.corrupt));
                    self.reply = std::io::Cursor::new(r);
                }
                3 => {
                    self.values[i] = u16::from_be_bytes([p[4], p[5]]);
                    self.writes += 1;
                }
                _ => panic!("invalid command"),
            }
            Ok(p.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Read for Monitor {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.reply.read(b)
        }
    }
    #[test]
    fn full_adjustment() {
        let mut m = Monitor::new();
        assert_eq!(adjust_transport(&mut m, 0x10, 5, None, |_| {}).unwrap(), 45);
        assert_eq!(
            adjust_transport(&mut m, 0x12, -10, None, |_| {}).unwrap(),
            60
        );
        assert_eq!(m.values, [45, 60]);
        assert_eq!(
            adjust_transport(&mut m, 0x10, 100, None, |_| {}).unwrap(),
            100
        );
        assert_eq!(
            adjust_transport(&mut m, 0x12, -100, None, |_| {}).unwrap(),
            0
        );
        assert_eq!(m.writes, 4);
        assert_eq!(
            adjust_transport(&mut m, 0x10, 0, Some(12), |_| {}).unwrap(),
            12
        );
        assert_eq!(
            adjust_transport(&mut m, 0x10, 0, Some(12), |_| {}).unwrap(),
            12
        );
        assert_eq!(m.writes, 5);
    }
    #[test]
    fn corrupt_reply_prevents_write() {
        let mut m = Monitor::new();
        m.corrupt = true;
        assert!(adjust_transport(&mut m, 0x10, 5, None, |_| {}).is_err());
        assert_eq!(m.writes, 0);
    }
    #[test]
    fn small_range() {
        let mut m = Monitor::new();
        m.max = 10;
        m.values = [4, 7];
        assert_eq!(adjust_transport(&mut m, 0x10, 1, None, |_| {}).unwrap(), 50);
    }
}

#[test]
fn host_monitor_read_only() {
    if std::env::var_os("MY_WM_TEST_HOST_DDC").is_none() {
        return;
    }
    let path = device("HDMI-A-1").unwrap();
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    assert_eq!(unsafe { ioctl(f.as_raw_fd(), 0x0703, 0x37i32) }, 0);
    for feature in [0x10, 0x12] {
        let (value, max) = get(&mut f, feature, std::thread::sleep).unwrap();
        eprintln!("DDC {} VCP {feature:#04x}: {value}/{max}", path.display());
    }
}
