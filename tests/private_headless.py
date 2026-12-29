"""Reusable private MyWM/Weston test session; no system display or real portal.

The caller must first create an isolated, resource-bounded namespace and
verify its build/runtime artifact pins. App-specific assertions belong in
the caller. This module provides actual compositor readiness, private
socket ownership, native input, process lifetime, and evidence admission.
"""
from __future__ import annotations

from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import stat
import struct
import subprocess
import time
from typing import Iterable

MAX_JSON = 1024 * 1024
MAX_RECEIPT = 16 * 1024 * 1024
_NAME = re.compile(r"[A-Za-z0-9_.-]{1,96}\Z")
_HASH = re.compile(r"[0-9a-f]{64}\Z")
_FORBIDDEN_ADD = frozenset({
    "PATH", "HOME", "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET",
    "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS",
    "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME",
    "XDG_DATA_HOME", "TMPDIR", "LD_PRELOAD", "LD_LIBRARY_PATH",
    "QT_PLUGIN_PATH", "QT_QPA_PLATFORM_PLUGIN_PATH", "QT_QPA_PLATFORM",
    "QT_QPA_PLATFORMTHEME", "QT_STYLE_OVERRIDE", "DBUS_STARTER_ADDRESS",
    "DBUS_STARTER_BUS_TYPE", "LD_AUDIT", "LD_DEBUG", "PYTHONPATH", "PYTHONHOME",
    "GIO_MODULE_DIR", "GIO_EXTRA_MODULES", "GI_TYPELIB_PATH", "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
})


def owned_root(path: Path) -> Path:
    path = Path(path)
    st = path.lstat()
    if (not path.is_absolute() or path.resolve() != path
            or not path.is_relative_to("/work")
            or not stat.S_ISDIR(st.st_mode) or st.st_uid != os.getuid()
            or stat.S_IMODE(st.st_mode) != 0o700):
        raise ValueError("expected a private caller-owned /work fixture root")
    return path


def require_isolation(root: Path, parent_mnt: str, parent_pid: str) -> None:
    owned_root(root)
    if os.getuid() == 0 or not parent_mnt or not parent_pid:
        raise RuntimeError("non-root, explicit parent namespace identities required")
    if (os.readlink("/proc/self/ns/mnt") == parent_mnt
            or os.readlink("/proc/self/ns/pid") == parent_pid):
        raise RuntimeError("test is not in its own mount/PID namespaces")
    status = Path("/proc/self/status").read_text()
    for name in ("CapEff", "CapPrm"):
        if not re.search(rf"^{name}:\s+0+$", status, re.M):
            raise RuntimeError("fixture retained capabilities")
    if not re.search(r"^NoNewPrivs:\s+1$", status, re.M):
        raise RuntimeError("fixture must run with NoNewPrivileges")
    interfaces = {line.split(":", 1)[0].strip()
                  for line in Path("/proc/net/dev").read_text().splitlines()[2:]}
    if interfaces != {"lo"}:
        raise RuntimeError("fixture has non-private network interfaces")
    for name in ("/dev/dri", "/dev/nvidiactl", "/dev/snd", "/dev/bus/usb",
                 "/dev/fuse", "/run/user", "/home"):
        if Path(name).exists():
            raise RuntimeError(f"fixture exposes forbidden host resource {name}")


def _synthetic_run_identity(parent_run_device: str) -> tuple:
    """Admit only a fresh, private writable tmpfs mounted exactly at /run."""
    if not re.fullmatch(r"[0-9]+:[0-9]+", parent_run_device):
        raise RuntimeError("explicit host /run device identity required")
    run = Path("/run")
    st = run.lstat()
    if (run.resolve() != run or not stat.S_ISDIR(st.st_mode) or st.st_uid != os.getuid()
            or stat.S_IMODE(st.st_mode) != 0o700):
        raise RuntimeError("expected an owner-only synthetic /run")
    device = f"{os.major(st.st_dev)}:{os.minor(st.st_dev)}"
    if device == parent_run_device:
        raise RuntimeError("synthetic /run aliases the host device")
    mount = []
    for line in Path("/proc/self/mountinfo").read_text().splitlines():
        left, right = line.split(" - ", 1)
        fields, filesystem = left.split(), right.split()
        if fields[4].startswith("/run/"):
            raise RuntimeError("synthetic /run contains a subordinate mount")
        if fields[4] == "/run":
            mount.append((fields, filesystem))
    if len(mount) != 1:
        raise RuntimeError("expected exactly one synthetic /run mount")
    fields, filesystem = mount[0]
    options = set(fields[5].split(","))
    superoptions = set(filesystem[2].split(","))
    if (fields[2] != device or fields[3] != "/" or fields[6:]
            or filesystem[:2] != ["tmpfs", "tmpfs"]
            or not {"rw", "nosuid", "nodev"} <= options
            or "rw" not in superoptions
            or f"uid={os.getuid()}" not in superoptions
            or f"gid={os.getgid()}" not in superoptions):
        raise RuntimeError("untrusted synthetic /run mount identity")
    return (fields[0], device, st.st_ino)


@contextmanager
def synthetic_user_runtime(root: Path, *, parent_mnt: str, parent_pid: str,
                           parent_run_device: str, marker_name: str, marker: bytes):
    """Explicit test-only runtime for a client with a fixed /run/user/euid path.

    The outer bwrap must mount a fresh --tmpfs /run --chmod 0700 /run.
    Initial and final ordinary isolation checks still reject /run/user.
    The fixture owns only the two directories and exact bounded marker it
    creates here; unknown files/sockets are never removed by this helper.
    """
    require_isolation(root, parent_mnt, parent_pid)
    if (not _NAME.fullmatch(marker_name) or marker_name in (".", "..")
            or not isinstance(marker, bytes) or not 1 <= len(marker) <= 4096):
        raise ValueError("invalid bounded synthetic runtime marker")
    run = Path("/run")
    identity = _synthetic_run_identity(parent_run_device)
    if list(run.iterdir()):
        raise RuntimeError("synthetic /run was not empty")
    namespace = (os.readlink("/proc/self/ns/mnt"), os.readlink("/proc/self/ns/pid"))
    user = run / "user"
    runtime = user / str(os.getuid())
    path = runtime / marker_name
    user.mkdir(mode=0o700)
    runtime.mkdir(mode=0o700)

    def directory_identity(directory: Path) -> tuple:
        st = directory.lstat()
        if (directory.resolve() != directory or not stat.S_ISDIR(st.st_mode)
                or st.st_uid != os.getuid() or stat.S_IMODE(st.st_mode) != 0o700
                or st.st_dev != run.lstat().st_dev):
            raise RuntimeError("untrusted synthetic runtime directory")
        return (st.st_dev, st.st_ino)

    directories = (directory_identity(user), directory_identity(runtime))
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as stream:
        stream.write(marker)
    marker_stat = path.lstat()
    if (not stat.S_ISREG(marker_stat.st_mode) or marker_stat.st_uid != os.getuid()
            or stat.S_IMODE(marker_stat.st_mode) != 0o600 or marker_stat.st_nlink != 1
            or marker_stat.st_dev != run.lstat().st_dev
            or _synthetic_run_identity(parent_run_device) != identity
            or (os.readlink("/proc/self/ns/mnt"), os.readlink("/proc/self/ns/pid")) != namespace):
        raise RuntimeError("synthetic runtime creation identity changed")

    def cleanup() -> None:
        if ((os.readlink("/proc/self/ns/mnt"), os.readlink("/proc/self/ns/pid")) != namespace
                or _synthetic_run_identity(parent_run_device) != identity
                or (directory_identity(user), directory_identity(runtime)) != directories
                or list(run.iterdir()) != [user] or list(user.iterdir()) != [runtime]
                or list(runtime.iterdir()) != [path]):
            raise RuntimeError("synthetic runtime changed or contains unretired fixture resources")
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as stream:
            st = os.fstat(stream.fileno())
            if (not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid()
                    or stat.S_IMODE(st.st_mode) != 0o600 or st.st_nlink != 1
                    or (st.st_dev, st.st_ino) != (marker_stat.st_dev, marker_stat.st_ino)
                    or stream.read(4097) != marker):
                raise RuntimeError("synthetic runtime marker changed")
        path.unlink()
        runtime.rmdir()
        user.rmdir()
        require_isolation(root, parent_mnt, parent_pid)
        if _synthetic_run_identity(parent_run_device) != identity or list(run.iterdir()):
            raise RuntimeError("synthetic /run did not retire exactly")

    try:
        yield runtime
    except BaseException as exc:
        try:
            cleanup()
        except BaseException as removal:
            exc.add_note(f"owned synthetic runtime cleanup also failed: {removal}")
        raise
    else:
        cleanup()


def safe_path(root: Path, path: Path) -> Path:
    """A caller-supplied named path, with no symlinked parent or traversal."""
    path = Path(path)
    if not path.is_absolute() or not path.is_relative_to(root) or path == root:
        raise ValueError("path must be strictly inside fixture root")
    if ".." in path.parts or path.parent.resolve() != path.parent:
        raise ValueError("symlinked/traversing fixture parent")
    return path


def read_small_json(root: Path, path: Path) -> object | None:
    path = safe_path(root, path)
    try:
        # A malicious/stale FIFO must not block before fstat rejects it.
        fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    try:
        st = os.fstat(fd)
        if (not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid()
                or st.st_nlink != 1 or st.st_size > MAX_JSON):
            raise ValueError("invalid private readiness record")
        with os.fdopen(fd, "rb", closefd=False) as stream:
            payload = stream.read(MAX_JSON + 1)
        if len(payload) > MAX_JSON:
            raise ValueError("oversized readiness record")
        try:
            return json.loads(payload)
        except (UnicodeError, ValueError):
            # An atomic publisher is recommended. A partially written
            # record is not readiness; caller's bounded wait still applies.
            return None
    finally:
        os.close(fd)


def wait_for(predicate, description: str, timeout: float = 12.0):
    if not 0 < timeout <= 120:
        raise ValueError("unbounded fixture timeout")
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        value = predicate()
        if value:
            return value
        time.sleep(0.035)
    raise TimeoutError(description)


def recv_bounded(sock: socket.socket, *, deadline: float, newline: bool,
                 limit: int = MAX_JSON) -> bytes:
    """One bounded response, with a fixed absolute deadline.

    A socket's ordinary inactivity timeout is insufficient: a peer can
    otherwise trickle data indefinitely while never reaching a full line
    or EOF. Limit both cumulative bytes and the remaining time per recv.
    """
    if not 0 < limit <= MAX_JSON:
        raise ValueError("invalid private IPC byte bound")
    if not deadline <= time.monotonic() + 120:
        raise ValueError("unbounded private IPC deadline")
    data = bytearray()
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("private IPC absolute reply deadline")
        sock.settimeout(remaining)
        block = sock.recv(min(65536, limit + 1 - len(data)))
        if time.monotonic() >= deadline:
            raise TimeoutError("private IPC absolute reply deadline")
        if not block:
            return bytes(data)
        if newline:
            end = block.find(b"\n")
            if end >= 0:
                # One request has one JSON frame. Extra bytes in this
                # read are not part of its first reply.
                if end + 1 != len(block):
                    raise ValueError("unexpected additional private IPC reply")
                data.extend(block)
                if len(data) > limit:
                    raise ValueError("oversized private IPC response")
                return bytes(data)
        data.extend(block)
        if len(data) > limit:
            raise ValueError("oversized private IPC response")


class PrivateHeadlessSession:
    """Own only processes launched by this private fixture, never a live WM.

    Artifact SHA checks and cgroup/memory/CPU/disk guards stay in the
    outer caller. All inputs must be exact approved executables or generated
    binaries within the private test root.
    """

    def __init__(self, root: Path, weston_prefix: Path, mywm: Path,
                 *, parent_mnt: str, parent_pid: str,
                 executables: Iterable[Path] = (), size=(1600, 900),
                 private_capture: bool = False, bus: bool = True, isolated_domains: bool = False, focus_config: bool | None = None, drag_frame_fd: int | None = None):
        self.drag_frame_fd=drag_frame_fd
        if drag_frame_fd is not None and (drag_frame_fd<3 or private_capture or isolated_domains):
            raise ValueError("invalid explicit drag-frame fixture descriptor")
        self.root = owned_root(root)
        require_isolation(self.root, parent_mnt, parent_pid)
        self.width, self.height = size
        if (not 320 <= self.width <= 4096 or not 240 <= self.height <= 2160
                or self.width * self.height > 8_847_360):
            raise ValueError("bounded headless output size required")
        self.weston = Path(weston_prefix).resolve(strict=True)
        self.mywm = Path(mywm).resolve(strict=True)
        self.capture = bool(private_capture)
        self.isolated_domains=bool(isolated_domains)
        self.enable_bus = bool(bus)
        self.approved = {Path(x).resolve(strict=True) for x in executables}
        self.approved.update((self.weston / "bin/weston", self.mywm,
                              Path("/usr/bin/dbus-daemon")))
        self.processes: list[tuple[str, subprocess.Popen]] = []
        self.closed = False
        self.runtime = self.root / "runtime"
        for name in ("runtime", "home", "config", "cache", "state", "data", "tmp"):
            (self.root / name).mkdir(mode=0o700, exist_ok=False)
        if focus_config is not None:
            # Ordinary product config, not a compositor fixture switch.
            config=self.root/"config"/"mywm"
            config.mkdir(mode=0o700)
            (config/"focus.conf").write_text(f"retain_workspace_focus = {'true' if focus_config else 'false'}\n")
        self.bus_path = self.runtime / "bus"
        self.outer_path = self.runtime / "outer"
        if len(os.fsencode(self.bus_path)) >= 104:
            raise ValueError("private socket path too long")
        self.env = {
            "PATH": "/usr/bin", "LC_ALL": "C",
            "HOME": str(self.root / "home"),
            "XDG_RUNTIME_DIR": str(self.runtime),
            "XDG_CONFIG_HOME": str(self.root / "config"),
            "XDG_CACHE_HOME": str(self.root / "cache"),
            "XDG_STATE_HOME": str(self.root / "state"),
            "XDG_DATA_HOME": str(self.root / "data"),
            "TMPDIR": str(self.root / "tmp"),
            "QT_QPA_PLATFORM": "wayland",
            "QT_WAYLAND_DISABLE_WINDOWDECORATION": "1",
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "LP_NUM_THREADS": "1",
            "DBUS_SESSION_BUS_ADDRESS": "unix:path=" + str(self.bus_path),
            "DBUS_SYSTEM_BUS_ADDRESS": "unix:path=/run/no-system",
        }
        self.bus = self.outer = self.wm = None
        self.display = None

    def _spawn(self, args, env, tag, *, command_pipe=False):
        pass_fds=()
        if tag=="wm" and self.drag_frame_fd is not None:
            args=[*args,"--test-drag-frame"]
            env=dict(env,MYWM_TEST_DRAG_FRAME_FD=str(self.drag_frame_fd),
                     MYWM_TEST_PARENT_MNT_NS=os.environ["MYWM_TEST_PARENT_MNT_NS"],
                     MYWM_TEST_PARENT_PID_NS=os.environ["MYWM_TEST_PARENT_PID_NS"])
            pass_fds=(self.drag_frame_fd,)
        if self.closed or not _NAME.fullmatch(tag):
            raise ValueError("invalid fixture process tag")
        exe = Path(args[0]).resolve(strict=True)
        if exe not in self.approved and not exe.is_relative_to(self.root):
            raise ValueError("unapproved fixture executable")
        if not exe.is_file() or not os.access(exe, os.X_OK):
            raise ValueError("fixture executable missing")
        log = safe_path(self.root, self.root / (tag + ".log"))
        fd = os.open(log, os.O_WRONLY | os.O_CREAT | os.O_EXCL
                     | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
        try:
            p = subprocess.Popen([str(exe), *map(str, args[1:])], env=env,
                                 stdin=subprocess.PIPE if command_pipe else None,
                                 stdout=fd, stderr=subprocess.STDOUT, pass_fds=pass_fds)
        finally:
            os.close(fd)
        self.processes.append((tag, p))
        return p

    def _connect(self, path, owner):
        path = safe_path(self.root, path)
        if owner.poll() is not None:
            raise RuntimeError("fixture socket owner exited")
        st = path.lstat()
        if not stat.S_ISSOCK(st.st_mode) or st.st_uid != os.getuid():
            raise ValueError("unexpected socket path/type/owner")
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            sock.settimeout(4)
            sock.connect(str(path))
            pid, uid, _ = struct.unpack(
                "3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            if (pid, uid) != (owner.pid, os.getuid()):
                raise RuntimeError("private socket belongs to another process")
            return sock
        except BaseException:
            sock.close()
            raise

    def _ready_socket(self, path, owner):
        def ready():
            if owner.poll() is not None:
                raise RuntimeError("fixture exited before socket readiness")
            try:
                with self._connect(path, owner):
                    return True
            except FileNotFoundError:
                return False
            except ConnectionRefusedError:
                return False
        wait_for(ready, "private owned socket readiness")

    @staticmethod
    def _find_module(prefix, name):
        found = list((prefix / "lib").rglob(name))
        if len(found) != 1 or not found[0].is_file():
            raise ValueError(f"missing/ambiguous verified Weston module {name}")
        return found[0]

    def start(self):
        try:
            if self.enable_bus:
                # Private session bus has EXTERNAL auth, no service dirs
                # and no host activation/fallback. Outer private NSS is needed.
                config = self.root / "private-dbus.conf"
                listen = str(self.bus_path)
                if not re.fullmatch(r"[A-Za-z0-9_./-]+", listen):
                    raise ValueError("unsafe private bus socket spelling")
                with config.open("x") as stream:
                    stream.write('<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" '
                                 '"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">\n'
                                 "<busconfig><type>session</type>"
                                 f"<listen>unix:path={listen}</listen>"
                                 "<auth>EXTERNAL</auth>"
                                 '<policy context="default"><allow own="*"/>'
                                 '<allow send_destination="*"/>'
                                 '<allow receive_sender="*"/></policy></busconfig>\n')
                self.bus = self._spawn(
                    ["/usr/bin/dbus-daemon", "--nofork", f"--config-file={config}",
                     "--print-address=1"], self.env, "private-bus")
                self._ready_socket(self.bus_path, self.bus)
            headless = self._find_module(self.weston, "headless-backend.so")
            pixman = self._find_module(self.weston, "pixman-renderer.so")
            kiosk = self._find_module(self.weston, "kiosk-shell.so")
            env = dict(self.env, LD_LIBRARY_PATH=f"{self.weston}/lib:{self.weston}/lib/weston",
                       WESTON_MODULE_MAP=f"headless-backend.so={headless};"
                       f"pixman-renderer.so={pixman};kiosk-shell.so={kiosk}")
            args = [self.weston / "bin/weston", "--backend=headless",
                    "--renderer=pixman", "--shell=kiosk", "--socket=outer",
                    f"--width={self.width}", f"--height={self.height}",
                    "--no-config", "--idle-time=0",
                    f"--log={self.root}/weston-render.log"]
            if self.capture:
                args.append("--debug")  # ONLY this isolated synthetic output.
            self.outer = self._spawn(args, env, "weston")
            self._ready_socket(self.outer_path, self.outer)
            self.wm = self._spawn([self.mywm,*(["--test-isolated-domains"] if self.isolated_domains else [])],
                                  dict(self.env, WAYLAND_DISPLAY="outer"), "wm")

            def nested():
                if self.wm.poll() is not None:
                    raise RuntimeError("nested compositor exited")
                with (self.root / "wm.log").open("rb") as stream:
                    raw = stream.read(MAX_JSON + 1)
                if len(raw) > MAX_JSON:
                    raise RuntimeError("nested readiness log exceeded budget")
                data = raw.decode(errors="replace")
                match = re.search(r"mywm nested socket: (\S+)", data)
                if not match:
                    return None
                name = match.group(1)
                if not _NAME.fullmatch(name) or name == "outer":
                    raise ValueError("unexpected nested display name")
                return name if (self.runtime / name).is_socket() else None

            self.display = wait_for(nested, "nested display readiness")
            self.ctl = self.runtime / f"mywm-{self.display}.ctl"
            self.stat_socket = self.runtime / f"mywm-{self.display}.stats"
            for path in (self.runtime / self.display, self.ctl):
                self._ready_socket(path, self.wm)
            # Instrumented debug binaries also expose this socket. Release
            # product tests must not depend on diagnostic counters to start.
            if self.stat_socket.exists():
                self._ready_socket(self.stat_socket, self.wm)
            return self
        except BaseException as exc:
            try:
                self.close()
            except BaseException as cleanup:
                exc.add_note(f"owned fixture cleanup also failed: {cleanup}")
            raise

    def client_env(self, additions=None, *, outer=False):
        if self.closed or not self.display:
            raise RuntimeError("private compositor not started")
        additions = dict(additions or {})
        if set(additions) & _FORBIDDEN_ADD:
            raise ValueError("test may not replace private routing")
        if outer and not self.capture:
            raise ValueError("private outer capture not enabled")
        return dict(self.env, WAYLAND_DISPLAY="outer" if outer else self.display,
                    **additions)

    def launch_client(self, args, tag, additions=None, *, command_pipe=False):
        return self._spawn(args, self.client_env(additions), tag,
                           command_pipe=command_pipe)

    def _reply(self, path, owner, request=None):
        with self._connect(path, owner) as sock:
            deadline = time.monotonic() + 4.0
            if request is not None:
                body = json.dumps(request, separators=(",", ":")).encode() + b"\n"
                if len(body) > MAX_JSON:
                    raise ValueError("oversized IPC request")
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError("private IPC absolute request deadline")
                sock.settimeout(remaining)
                sock.sendall(body)
            raw = recv_bounded(sock, deadline=deadline, newline=request is not None)
        if not raw or len(raw) > MAX_JSON:
            raise ValueError("empty/oversized private IPC response")
        result = json.loads(raw)
        if request is not None:
            if not isinstance(result, dict) or result.get("ok") is not True:
                raise RuntimeError(f"private compositor rejected request: {result}")
            return result["result"]
        return result

    def ipc(self, action, **fields):
        if not self.display or self.closed or not _NAME.fullmatch(action):
            raise ValueError("invalid private compositor request")
        return self._reply(self.ctl, self.wm, dict(action=action, **fields))

    def stats(self):
        if not self.stat_socket.exists():
            raise RuntimeError("diagnostic counters require a debug MyWM build")
        return self._reply(self.stat_socket, self.wm)

    def windows(self):
        return {w["id"]: w for w in self.ipc("windows") if w.get("rect")}

    def new_window(self, args, tag, ready: Path, additions=None):
        ready = safe_path(self.root, ready)
        if ready.exists() or ready.is_symlink():
            raise ValueError("stale readiness record")
        prior = set(self.windows())
        p = self.launch_client(args, tag, additions)

        def mapped():
            if p.poll() is not None:
                raise RuntimeError(f"{tag} exited before mapping")
            fresh = set(self.windows()) - prior
            if len(fresh) > 1:
                raise AssertionError(f"ambiguous new windows: {fresh}")
            if fresh and read_small_json(self.root, ready):
                return next(iter(fresh))
        return p, wait_for(mapped, f"{tag} native window mapped")

    def settled_points(self, probes, *, exact=True, hold=0.3):
        """probes: (window ID, private ready JSON path, tuple of local keys)."""
        if not 0.2 <= hold <= 2.0:
            raise ValueError("invalid stable geometry interval")
        probes = tuple(probes)
        if not probes or len({p[0] for p in probes}) != len(probes):
            raise ValueError("uniquely identified probe windows required")

        def sample():
            windows = self.windows()
            rects = {ident: tuple(windows[ident]["rect"])
                     for ident, _, _ in probes if ident in windows}
            if len(rects) != len(probes) or (exact and set(rects) != set(windows)):
                return None
            points = {}
            for ident, ready, keys in probes:
                r = read_small_json(self.root, ready)
                if not isinstance(r, dict):
                    return None
                x, y, w, h = rects[ident]
                if (w, h) != (r.get("width"), r.get("height")):
                    return None
                for key in keys:
                    point = r.get(key)
                    if not point:
                        return None
                    a, b = point
                    if not (0 <= a < w and 0 <= b < h):
                        raise AssertionError("local probe outside actual window")
                    points[ident, key] = (x + a, y + b)
            return rects, points

        last = None
        since = None

        def stable():
            nonlocal last, since
            now = time.monotonic()
            current = sample()
            if current is None or current != last:
                last, since = current, now
                return None
            return current if now - since >= hold else None

        return wait_for(stable, "atomic native geometry settled")

    @staticmethod
    def assert_hit(rects, ident, point):
        hits = [i for i, (x, y, w, h) in rects.items()
                if x <= point[0] < x+w and y <= point[1] < y+h]
        if hits != [ident]:
            raise AssertionError(("native hit-test ambiguity", ident, point, hits))

    def move(self, x, y):
        if not (0 <= x < self.width and 0 <= y < self.height):
            raise ValueError("private pointer outside test output")
        return self.ipc("pointer", x=x, y=y)

    def button(self, code, pressed):
        return self.ipc("button", code=int(code), pressed=bool(pressed))

    def key(self, code, pressed):
        return self.ipc("key", code=int(code), pressed=bool(pressed))

    def close(self):
        if self.closed:
            return
        self.closed = True
        errors = []
        for tag, p in reversed(self.processes):
            if p.stdin is not None:
                p.stdin.close()
            if p.poll() is None:
                try:
                    p.terminate()
                    try:
                        p.wait(4)
                    except subprocess.TimeoutExpired:
                        p.kill()
                        p.wait(4)
                except (OSError, subprocess.TimeoutExpired) as exc:
                    errors.append((tag, type(exc).__name__))
        # The caller's private PID namespace/cgroup retires any orphan
        # descendants. Never enumerate or signal external processes.
        if errors:
            raise RuntimeError(f"owned process cleanup failed: {errors}")

    def __enter__(self):
        return self.start()

    def __exit__(self, kind, value, trace):
        try:
            self.close()
        except BaseException as cleanup:
            if value is None:
                raise
            value.add_note(f"owned fixture cleanup also failed: {cleanup}")
        return False


def result_receipt(root: Path, case: str, checks: dict[str, bool],
                   artifacts: dict[str, str], evidence: Iterable[Path]) -> Path:
    """Explicit app checks drive status; this never invents a pass.

    Called after the session exits. Only bounded named fixture evidence
    is hashed. Symlinks are recorded as links, never read through.
    """
    root = owned_root(root)
    if (not _NAME.fullmatch(case) or not checks
            or any(not _NAME.fullmatch(k) or type(v) is not bool for k, v in checks.items())):
        raise ValueError("explicit named boolean assertions required")
    if not artifacts or any(not _NAME.fullmatch(k) or not _HASH.fullmatch(v) for k, v in artifacts.items()):
        raise ValueError("exact artifact hashes required")
    files = {}
    total = 0
    for path in evidence:
        path = safe_path(root, path)
        rel = str(path.relative_to(root))
        if rel in files:
            raise ValueError("duplicate evidence")
        st = path.lstat()
        if st.st_uid != os.getuid():
            raise ValueError("foreign evidence")
        if stat.S_ISLNK(st.st_mode):
            target = os.readlink(path)
            absolute = Path(target) if target.startswith("/") else path.parent / target
            if not absolute.resolve().is_relative_to(root):
                raise ValueError("evidence symlink escapes private fixture")
            files[rel] = {"kind": "link", "target": target}
            continue
        if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_size > MAX_RECEIPT:
            raise ValueError("unexpected/oversized evidence node")
        total += st.st_size
        if total > 64 * 1024 * 1024:
            raise ValueError("fixture evidence budget exceeded")
        fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW | os.O_NONBLOCK)
        try:
            other = os.fstat(fd)
            if (not stat.S_ISREG(other.st_mode) or other.st_uid != os.getuid()
                    or other.st_nlink != 1
                    or (other.st_dev, other.st_ino, other.st_size) != (st.st_dev, st.st_ino, st.st_size)):
                raise RuntimeError("evidence replaced")
            remaining = st.st_size
            hasher = hashlib.sha256()
            while remaining:
                block = os.read(fd, min(remaining, 65536))
                if not block:
                    raise RuntimeError("evidence shortened")
                hasher.update(block)
                remaining -= len(block)
            if os.read(fd, 1):
                raise RuntimeError("evidence grew")
            value = hasher.hexdigest()
            final = os.fstat(fd)
            if (final.st_size, final.st_mtime_ns, final.st_ctime_ns) != (st.st_size, st.st_mtime_ns, st.st_ctime_ns):
                raise RuntimeError("evidence modified")
        finally:
            os.close(fd)
        files[rel] = {"kind": "file", "sha256": value, "size": st.st_size}
    if not files:
        raise ValueError("no actual evidence")
    receipt = root / (case + ".result.json")
    payload = {"case": case, "passed": all(checks.values()), "checks": checks,
               "artifacts": artifacts, "evidence": files}
    with receipt.open("x", encoding="utf-8") as stream:
        json.dump(payload, stream, sort_keys=True, separators=(",", ":"))
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())
    # File fsync alone does not make its new directory entry durable.
    dirfd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        os.fsync(dirfd)
    finally:
        os.close(dirfd)
    return receipt
