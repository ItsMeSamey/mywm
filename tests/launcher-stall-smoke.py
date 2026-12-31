"""Private light-theme 1280x720 fixture. Hold one synthetic desktop file
across startup, drawer opening and typing. Never use a live catalog."""
import fcntl
import os
from pathlib import Path
import signal
import sys
import time

from private_drag_frame_reader import child_endpoint, sample
from private_headless import PrivateHeadlessSession, wait_for


def verify(parent, session, gate):
    def until(predicate):
        # All probes share the compositor's sixteen-sample budget.
        for _ in range(4):
            frame, _ = sample(parent, False, (0, 0, 720, 720))
            seen = time.monotonic_ns()
            if predicate(frame):
                return frame, seen
        raise AssertionError("expected launcher scene was not composed")

    def bar(frame):
        offset = (680 * 720 + 500) * 4
        return frame[offset:offset + 3]

    def text(frame):
        return b"".join(frame[(720*y+368)*4:(720*y+495)*4] for y in range(670, 690))

    def search_visible(frame):
        # The light Qt field is neutral. Look for both the magnifier and
        # placeholder strokes against the field in either renderer.
        def contrast(left, right):
            values = b"".join(frame[(720*y+left)*4:(720*y+right)*4] for y in range(670, 690))
            return max(max(values[c::4]) - min(values[c::4]) for c in range(3))
        return contrast(336, 361) > 40 and contrast(368, 470) > 40

    # Wait for the actual light desktop, then the search field.
    until(lambda frame: min(bar(frame)) > 180)
    start = time.monotonic_ns()
    session.ipc("input_sequence", events=[
        dict(action="key", code=code, pressed=pressed)
        for code, pressed in ((125, True), (30, True), (30, False), (125, False))
    ])
    ack = time.monotonic_ns()
    shell, paint = until(search_visible)
    assert not gate.closed
    session.key(30, True)
    session.key(30, False)
    typed, _ = until(lambda frame: text(frame) != text(shell))
    assert not gate.closed
    print("LAUNCHER_PENDING_US", "ack", (ack-start)//1000,
          "observed", (paint-start)//1000, flush=True)
    # The landing area above the search bar must acquire application cells.
    # Ignore isolated changes such as the clock or cursor.
    release = time.monotonic_ns()
    gate.close()
    rows = slice(720*40*4, 720*600*4, 16)
    def populated(frame):
        return sum(x != y for x, y in zip(frame[rows], typed[rows])) > 500
    _, seen = until(populated)
    print("LAUNCHER_REFRESH_OBSERVED_US", (seen-release)//1000, flush=True)


def main():
    root, weston, wm = map(Path, sys.argv[1:4])
    parent, child = child_endpoint()
    session = PrivateHeadlessSession(
        root, weston, wm, size=(1280, 720), focus_config=True, executables=[],
        parent_mnt=os.environ["MYWM_TEST_PARENT_MNT_NS"],
        parent_pid=os.environ["MYWM_TEST_PARENT_PID_NS"],
        drag_frame_fd=child.fileno(),
    )
    apps = session.root / "data" / "applications"
    apps.mkdir(mode=0o700)
    with parent, child, (apps / "fixture.desktop").open("xb") as gate:
        gate.write(b"[Desktop Entry]\nName=A Fixture\nType=Application\nExec=true\n")
        gate.flush()
        blocked = []
        # A conflicting open signals the owner of this private Linux lease.
        # Closing the file releases the worker even on a failed assertion.
        signal.signal(signal.SIGIO, lambda *_: blocked.append(True))
        fcntl.fcntl(gate, fcntl.F_SETLEASE, fcntl.F_WRLCK)
        try:
            session.start()
            child.close()
            wait_for(lambda: blocked, "synthetic catalog read")
            verify(parent, session, gate)
        finally:
            gate.close()
            session.close()


if __name__ == "__main__":
    main()
