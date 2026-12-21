use crate::ui::Control;
use std::{io, process::Command};
fn run(program: &str, args: &[&str]) -> io::Result<String> {
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
static MUTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn muted() -> bool {
    MUTED.load(std::sync::atomic::Ordering::Relaxed)
}
fn volume(s: &str) -> io::Result<u8> {
    MUTED.store(s.contains("[MUTED]"), std::sync::atomic::Ordering::Relaxed);
    let n: f64 = s
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| io::Error::other("missing volume"))?
        .parse()
        .map_err(io::Error::other)?;
    Ok((n * 100.).round().clamp(0., 200.) as u8)
}
fn read_number(path: &std::path::Path) -> io::Result<u64> {
    std::fs::read_to_string(path)?
        .trim()
        .parse()
        .map_err(io::Error::other)
}
fn backlight(dir: &std::path::Path, delta: i8, target: Option<u8>) -> io::Result<u8> {
    let max = read_number(&dir.join("max_brightness"))?;
    if max == 0 {
        return Err(io::Error::other("zero maximum brightness"));
    }
    let current = read_number(&dir.join("brightness"))?;
    if delta == 0 && target.is_none() {
        return Ok((current * 100 / max).min(100) as u8);
    }
    let step = (max * delta.unsigned_abs() as u64).div_ceil(100);
    let next = if let Some(v) = target {
        ((max * v as u64 + 50) / 100).max(1)
    } else if delta >= 0 {
        current.saturating_add(step).min(max)
    } else {
        current.saturating_sub(step).max(1)
    };
    match std::fs::write(dir.join("brightness"), next.to_string()) {
        Ok(()) => {}
        Err(e)
            if e.kind() == io::ErrorKind::PermissionDenied
                && dir.starts_with("/sys/class/backlight") =>
        {
            logind_brightness(dir, next)?
        }
        Err(e) => return Err(e),
    }
    Ok((read_number(&dir.join("brightness"))? * 100 / max).min(100) as u8)
}
fn logind_brightness(dir: &std::path::Path, value: u64) -> io::Result<()> {
    let name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| io::Error::other("invalid backlight name"))?;
    let value = u32::try_from(value).map_err(io::Error::other)?;
    let bus = zbus::blocking::Connection::system().map_err(io::Error::other)?;
    bus.call_method(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1/session/auto",
        Some("org.freedesktop.login1.Session"),
        "SetBrightness",
        &("backlight", name, value),
    )
    .map_err(io::Error::other)?;
    Ok(())
}
fn adjust_backlight(delta: i8, target: Option<u8>) -> io::Result<u8> {
    let root = std::path::Path::new("/sys/class/backlight");
    let mut devices = std::fs::read_dir(root)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect::<Vec<_>>();
    devices.sort_by_key(|p| p.file_name().is_none_or(|n| n != "intel_backlight"));
    backlight(
        &devices
            .into_iter()
            .next()
            .ok_or_else(|| io::Error::other("no backlight"))?,
        delta,
        target,
    )
}
pub fn adjust(kind: Control, delta: i8) -> io::Result<u8> {
    let step = delta.unsigned_abs();
    match kind {
        Control::Volume => {
            let arg = format!("{step}%{}", if delta >= 0 { '+' } else { '-' });
            run(
                "wpctl",
                &["set-volume", "-l", "2.0", "@DEFAULT_AUDIO_SINK@", &arg],
            )?;
            volume(&run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])?)
        }
        Control::Brightness => adjust_backlight(delta, None),
        Control::Contrast => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "contrast requires native output color control",
        )),
    }
}
pub fn set_value(kind: Control, v: u8) -> io::Result<u8> {
    match kind {
        Control::Brightness => adjust_backlight(0, Some(v.min(100))),
        Control::Volume => {
            run(
                "wpctl",
                &[
                    "set-volume",
                    "-l",
                    "2.0",
                    "@DEFAULT_AUDIO_SINK@",
                    &format!("{}%", v.min(200)),
                ],
            )?;
            current_volume()
        }
        Control::Contrast => Err(io::Error::other("DDC required")),
    }
}
pub fn current_volume() -> io::Result<u8> {
    volume(&run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])?)
}
pub fn mute() -> io::Result<u8> {
    run("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])?;
    volume(&run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])?)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_actual_values() {
        assert_eq!(volume("Volume: 0.42").unwrap(), 42);
        assert_eq!(volume("Volume: 1.75").unwrap(), 175);
        assert_eq!(volume("Volume: 0.42 [MUTED]").unwrap(), 42);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("max_brightness"), "2000").unwrap();
        std::fs::write(dir.path().join("brightness"), "500").unwrap();
        assert_eq!(backlight(dir.path(), 5, None).unwrap(), 30);
        assert_eq!(backlight(dir.path(), -10, None).unwrap(), 20);
        assert_eq!(backlight(dir.path(), -100, None).unwrap(), 0);
        assert_eq!(read_number(&dir.path().join("brightness")).unwrap(), 1);
    }
}
