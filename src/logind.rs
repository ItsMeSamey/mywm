//! A single logind controller owns the DRM and input devices for this VT.
use smithay::reexports::{
    calloop::channel::{channel, Channel},
    input::LibinputInterface,
    rustix::fs::{major, minor},
};
use std::{
    io,
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::Path,
};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{OwnedFd as BusFd, OwnedObjectPath},
};

const LOGIN: &str = "org.freedesktop.login1";
type Device = (u32, u32);
fn device(path: &Path) -> io::Result<Device> {
    let dev = path.metadata()?.rdev();
    Ok((major(dev), minor(dev)))
}
pub enum Event {
    Pause(bool),
    Resume,
    Removed,
}
#[derive(Clone)]
pub struct Session {
    proxy: Proxy<'static>,
    drm: Device,
    pub seat: String,
}
impl Session {
    pub fn new(card: &Path) -> Result<(Self, Channel<Event>), Box<dyn std::error::Error>> {
        let bus = Connection::system()?;
        let manager = Proxy::new(
            &bus,
            LOGIN,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )?;
        let path: OwnedObjectPath = manager.call("GetSessionByPID", &(std::process::id(),))?;
        let proxy = Proxy::new_owned(bus.clone(), LOGIN, path, "org.freedesktop.login1.Session")?;
        let (seat, _): (String, OwnedObjectPath) = proxy.get_property("Seat")?;
        let drm = device(card)?;
        let mut signals = proxy.receive_all_signals()?;
        proxy.call::<_, _, ()>("TakeControl", &(false,))?;
        let (tx, rx) = channel();
        mywm::worker::spawn(move || {
            for msg in &mut signals {
                let header = msg.header();
                let event = match header.member().map(|m| m.as_str()) {
                    Some("PauseDevice") => {
                        let Ok((a, b, kind)) = msg.body().deserialize::<(u32, u32, String)>()
                        else {
                            continue;
                        };
                        if (a, b) != drm {
                            continue;
                        }
                        if kind == "gone" {
                            Event::Removed
                        } else {
                            Event::Pause(kind == "pause")
                        }
                    }
                    Some("ResumeDevice") => {
                        let Ok((a, b, _fd)) = msg.body().deserialize::<(u32, u32, BusFd)>() else {
                            continue;
                        };
                        // login1 reactivates the existing DRM file description.
                        // Evdev devices are reopened by libinput on resume.
                        if (a, b) != drm {
                            continue;
                        }
                        Event::Resume
                    }
                    _ => continue,
                };
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Ok((Self { proxy, drm, seat }, rx))
    }
    fn take(&self, id: Device) -> io::Result<OwnedFd> {
        let (fd, _paused): (BusFd, bool) = self
            .proxy
            .call("TakeDevice", &id)
            .map_err(io::Error::other)?;
        Ok(fd.into())
    }
    pub fn card(&self) -> io::Result<OwnedFd> {
        self.take(self.drm)
    }
    pub fn paused(&self) {
        if let Err(e) = self
            .proxy
            .call::<_, _, ()>("PauseDeviceComplete", &self.drm)
        {
            eprintln!("logind pause: {e}");
        }
    }
}
impl LibinputInterface for Session {
    fn open_restricted(&mut self, path: &Path, _flags: i32) -> Result<OwnedFd, i32> {
        device(path)
            .and_then(|id| self.take(id))
            .map_err(|e| e.raw_os_error().unwrap_or(13))
    }
    fn close_restricted(&mut self, fd: OwnedFd) {
        if let Ok(stat) = smithay::reexports::rustix::fs::fstat(&fd) {
            let id = (major(stat.st_rdev), minor(stat.st_rdev));
            let _ = self.proxy.call::<_, _, ()>("ReleaseDevice", &id);
        }
    }
}
