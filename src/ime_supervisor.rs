//! MyWM owns the private Wayland endpoint and the dictation socket as one pair.
use super::ClipboardWork;
use super::{child_pidfd, ClientState, FenceToken, MyWm};
use smithay::reexports::calloop::{
    channel::Sender,
    generic::Generic,
    timer::{TimeoutAction, Timer},
    Interest, Mode, PostAction,
};
use std::{
    io,
    path::PathBuf,
    process::Child,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct ImeSupervisor {
    program: PathBuf,
    fences: Arc<Sender<Vec<(u64, FenceToken)>>>,
    disconnect:Arc<Sender<crate::session_domain::DomainDisconnect>>,
    child: Option<Child>,
    reader: Option<FenceToken>,
    timer: Option<FenceToken>,
    requested: bool,
    failures: u32,
}

fn backoff(failures: u32) -> Duration {
    Duration::from_millis((250u64 << failures.min(7)).min(30_000))
}

impl ImeSupervisor {
    pub(super) fn new(fences: Arc<Sender<Vec<(u64, FenceToken)>>>,disconnect:Arc<Sender<crate::session_domain::DomainDisconnect>>) -> Self {
        Self {
            program: std::env::var_os("MYWM_IME_EXEC").unwrap().into(),
            fences,
            disconnect,
            child: None,
            reader: None,
            timer: None,
            requested: false,
            failures: 0,
        }
    }
}

impl MyWm {
    pub(crate) fn restart_ime(&mut self) -> Result<(), String> {
        let ime = self.ime.as_mut().ok_or("no configured keyboard provider")?;
        if ime.requested {
            return Ok(());
        }
        if let Some(token) = ime.timer.take() {
            self.loop_handle.remove(token);
        }
        ime.failures = 0;
        if let Some(child) = &mut ime.child {
            // Only this loop reaps the child, so its PID cannot be reused here.
            if unsafe { libc::kill(child.id() as i32, libc::SIGTERM) } != 0 {
                return Err(io::Error::last_os_error().to_string());
            }
            ime.requested = true;
            // The exit handler cancels this deadline before creating a replacement.
            ime.timer = self
                .loop_handle
                .insert_source(
                    Timer::from_duration(Duration::from_secs(2)),
                    |_, _, data| {
                        let ime = data.state.ime.as_mut().unwrap();
                        ime.timer = None;
                        if ime.requested {
                            if let Some(child) = &mut ime.child {
                                let _ = child.kill();
                            }
                        }
                        TimeoutAction::Drop
                    },
                )
                .ok();
            if ime.timer.is_none() {
                child.kill().map_err(|e| e.to_string())?;
            }
        } else {
            self.start_ime();
        }
        Ok(())
    }

    pub(super) fn start_ime(&mut self) {
        let ime = self.ime.as_mut().unwrap();
        if ime.child.is_some() {
            return;
        }
        ime.timer = None;
        if let Err(e) = self.attach_ime() {
            eprintln!("could not start keyboard provider: {e}");
            self.retry_ime();
        }
    }

    fn attach_ime(&mut self) -> io::Result<()> {
        let ime = self.ime.as_mut().unwrap();
        let (stream, mut child, control) = crate::ime_connection::spawn_opt_in(&ime.program)?;
        let started = Instant::now();
        let setup = (|| -> io::Result<()> {
            let fd = child_pidfd(child.id())?;
            let reader = control.try_clone()?;
            let mut client = ClientState::new(ime.fences.clone());
            client.trusted_ime = true;
            client.domain_disconnect=Some(ime.disconnect.clone());
            let admitted=self.display_handle.insert_client(stream, Arc::new(client))?;
            self.domain_displays.register_internal(crate::session_domain::DomainClientId{domain:crate::session_domain::DomainId::INITIAL,client:admitted.id()});
            let mut buf = vec![0u8; 65536];
            ime.reader = Some(
                self.loop_handle
                    .insert_source(
                        Generic::new(reader, Interest::READ, Mode::Level),
                        move |_, socket, data| {
                            if let Ok(n) = socket.recv(&mut buf) {
                                let state = &mut data.state;
                                if let [b'k', key] = &buf[..n] {
                                    state.dictation_key = if key.is_ascii_lowercase() {
                                        *key as u32
                                    } else {
                                        0
                                    };
                                } else if n > 9
                                    && n < buf.len()
                                    && buf[0] == b't'
                                    && !state.locked
                                    && buf[1..9] == state.clipboard_lock_epoch.to_le_bytes()
                                    && std::str::from_utf8(&buf[9..n]).is_ok()
                                {
                                    if let Some(job) = state
                                        .clipboard
                                        .copy_job(Arc::new(buf[9..n].to_vec()), false)
                                    {
                                        state.advance_clipboard_generation();
                                        state.clipboard_loader.submit_owned(ClipboardWork::Copy(
                                            job,
                                            state.clipboard_generation,
                                            true,
                                        ));
                                    }
                                }
                            }
                            Ok(PostAction::Continue)
                        },
                    )
                    .map_err(|e| io::Error::other(e.error))?,
            );
            self.loop_handle
                .insert_source(
                    Generic::new(fd, Interest::READ, Mode::Level),
                    move |_, _, data| {
                        data.state.ime_exited(started.elapsed());
                        Ok(PostAction::Remove)
                    },
                )
                .map_err(|e| io::Error::other(e.error))?;
            Ok(())
        })();
        if let Err(error) = setup {
            if let Some(token) = ime.reader.take() {
                self.loop_handle.remove(token);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        ime.child = Some(child);
        self.ime_provider_domain=crate::session_domain::DomainId::INITIAL;
        self.dictation = Some(control);
        Ok(())
    }

    fn ime_exited(&mut self, uptime: Duration) {
        let ime = self.ime.as_mut().unwrap();
        let status = ime.child.take().unwrap().wait();
        if let Some(token) = ime.reader.take() {
            self.loop_handle.remove(token);
        }
        if let Some(token) = ime.timer.take() {
            self.loop_handle.remove(token);
        }
        self.dictation = None;
        self.dictation_key = 0;
        self.dictating = None;
        // Keep tracking swallowed key-downs until their physical releases.
        if uptime >= Duration::from_secs(30) {
            ime.failures = 0;
        }
        if !ime.requested {
            eprintln!("keyboard provider exited: {status:?}");
        }
        self.retry_ime();
    }

    fn retry_ime(&mut self) {
        let ime = self.ime.as_mut().unwrap();
        let delay = if std::mem::take(&mut ime.requested) {
            Duration::from_millis(50)
        } else {
            let delay = backoff(ime.failures);
            ime.failures = ime.failures.saturating_add(1);
            delay
        };
        match self
            .loop_handle
            .insert_source(Timer::from_duration(delay), |_, _, data| {
                data.state.start_ime();
                TimeoutAction::Drop
            }) {
            Ok(token) => ime.timer = Some(token),
            Err(e) => eprintln!("could not schedule keyboard restart: {}", e.error),
        }
    }
}

#[test]
fn ime_retry_delay_is_bounded() {
    assert_eq!(backoff(0).as_millis(), 250);
    assert_eq!(backoff(2).as_secs(), 1);
    assert_eq!(backoff(u32::MAX).as_secs(), 30);
}
