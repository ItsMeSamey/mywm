//! Explicit trusted IME connection. No provider or privileged global is enabled
//! without a deliberately configured private inherited socket.
use std::io;
use std::os::unix::net::UnixDatagram;
use std::os::fd::AsRawFd;
#[cfg(debug_assertions)]
use std::os::fd::FromRawFd;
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
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o6022 != 0 || meta.mode() & 0o111 == 0 {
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

// Standalone provider role, not an alternate executable or shell command.
// The same root-owned installed MyKB binary may also expose GUI/wake roles;
// compositor always enters only the explicitly selected input-method role.
fn provider_command(program: PathBuf) -> Command {
    let mut command=Command::new(program);
    command.arg("ime");
    command
}

/// Private, never-public Wayland connection for one explicitly selected
/// foreground provider. Its server end alone may receive a trusted client
/// data bit; ordinary listening-socket clients cannot acquire that bit.
/// This function is not invoked automatically. The caller must register only
/// this returned server end and replace both channels when restarting the child.
pub(crate) fn spawn_opt_in(program: &Path) -> io::Result<(UnixStream, Child, UnixDatagram)> {
    let program = trusted_program(program)?;
    let (server, client) = UnixStream::pair()?;
    let fd = client.as_raw_fd();
    let parent = unsafe { libc::getpid() };
    let mut command = provider_command(program);
    let (control, endpoint) = UnixDatagram::pair()?;
    control.set_nonblocking(true)?;
    command.stdin(std::os::fd::OwnedFd::from(endpoint)).env("MYWM_DICTATION", "1");
    command
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("LD_PRELOAD")
        .env_remove("LD_AUDIT")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("GCONV_PATH")
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .env_remove("PYTHONPATH")
        .env("WAYLAND_SOCKET", fd.to_string());
    // Socket pair descriptors are CLOEXEC before fork. Only the chosen
    // provider child clears its endpoint's flag. No public listener, UID
    // equivalence, process-name matching or shell command grants authority.
    // The root-owned program is launched as this compositor's ordinary UID.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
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
    Ok((server, child, control))
}

/// The test-only inherited server socket is an explicit nested-fixture
/// capability, never accepted from a public client or in native mode.
#[cfg(debug_assertions)]
fn inherited_test_socket(fd: i32) -> io::Result<UnixStream> {
    if fd <= 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid private IME fd",
        ));
    }
    let mut kind = 0i32;
    let mut len = std::mem::size_of::<i32>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut kind as *mut i32).cast(),
            &mut len,
        )
    } < 0
        || kind != libc::SOCK_STREAM
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IME fixture requires a stream socket",
        ));
    }
    let mut domain = 0i32;
    let mut len = std::mem::size_of::<i32>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_DOMAIN,
            (&mut domain as *mut i32).cast(),
            &mut len,
        )
    } < 0
        || domain != libc::AF_UNIX
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IME fixture requires Unix socket",
        ));
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // Explicit fixture ownership transfer; the fd was validated before
    // constructing the owning descriptor, and cannot escape to subprocesses.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    if !stream.local_addr()?.is_unnamed() || !stream.peer_addr()?.is_unnamed() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "IME fixture requires an unnamed connected socketpair",
        ));
    }
    Ok(stream)
}

#[cfg(debug_assertions)]
pub(crate) fn fixture_endpoint() -> io::Result<UnixStream> {
    if let Some(fd) = std::env::var_os("MYWM_PRIVATE_IME_SERVER_FD") {
        let nested = !std::env::args().any(|arg| arg == "--native")
            && std::env::args().any(|arg| arg == "--test-ime-private")
            && std::env::var_os("MYWM_PRIVATE_IME_FIXTURE").as_deref()
                == Some(std::ffi::OsStr::new("1"));
        if !nested {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "private IME fixture is nested-test only",
            ));
        }
        let fd = fd
            .to_str()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid private IME fd"))?;
        return inherited_test_socket(fd);
    }
    Err(io::Error::other("missing fixture socket"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn standalone_provider_role_uses_exact_binary_and_argument() {
        let command=provider_command(PathBuf::from("/usr/bin/mykb"));
        assert_eq!(command.get_program(),std::ffi::OsStr::new("/usr/bin/mykb"));
        assert_eq!(command.get_args().collect::<Vec<_>>(),vec![std::ffi::OsStr::new("ime")]);
    }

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
