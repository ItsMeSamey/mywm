//! Explicit trusted IME connection primitive. Not registered by the compositor
//! until native provider and two-client protocol acceptance are complete.
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::{fs::MetadataExt, net::UnixStream, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

/// A provider executable must be explicitly chosen, absolute, regular,
/// root-owned and not replaceable through an untrusted writable ancestor.
fn trusted_program(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IME path must be absolute",
        ));
    }
    let resolved = path.canonicalize()?;
    let meta = resolved.metadata()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.mode() & 0o111 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "IME executable is not a trusted system program",
        ));
    }
    for ancestor in resolved.ancestors().skip(1) {
        let meta = ancestor.metadata()?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "IME executable has an untrusted path component",
            ));
        }
    }
    Ok(resolved)
}

/// Private, never-public Wayland connection for one explicitly selected
/// foreground provider. Its server end alone may receive a trusted client
/// data bit; ordinary listening-socket clients cannot acquire that bit.
/// This function is not invoked automatically. The caller must register only
/// this returned server end and retain/reap the child without restarting it.
pub(crate) fn spawn_opt_in(program: &Path) -> io::Result<(UnixStream, Child)> {
    let program = trusted_program(program)?;
    let (server, client) = UnixStream::pair()?;
    let fd = client.as_raw_fd();
    let parent = unsafe { libc::getpid() };
    let mut command = Command::new(program);
    command
        .env_remove("WAYLAND_DISPLAY")
        .env("WAYLAND_SOCKET", fd.to_string());
    // Socket pair descriptors are CLOEXEC before fork. Only the chosen
    // provider child clears its endpoint's flag. No public listener, UID
    // equivalence, process-name matching or shell command grants authority.
    // The root-owned program is launched as this compositor's ordinary UID.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ECHILD));
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    drop(client);
    Ok((server, child))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn private_ime_socket_has_cloexec_and_no_public_listener() {
        let (mut server, mut client) = UnixStream::pair().unwrap();
        for fd in [server.as_raw_fd(), client.as_raw_fd()] {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
        }
        assert!(server.local_addr().unwrap().is_unnamed());
        assert!(client.local_addr().unwrap().is_unnamed());
        client.write_all(b"private synthetic endpoint").unwrap();
        let mut received = [0; b"private synthetic endpoint".len()];
        server.read_exact(&mut received).unwrap();
        assert_eq!(&received, b"private synthetic endpoint");
        assert!(trusted_program(Path::new("relative-program")).is_err());
        assert!(trusted_program(Path::new("/dev/null")).is_err());
    }
}
