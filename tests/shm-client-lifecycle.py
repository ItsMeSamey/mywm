"""Bounded real wl_shm client lifetime stress in the reusable private session.

Only nested Winit/software GL, not native DRM/KMS/VT or physical VRAM.
The outer runner must verify every runtime artifact and retire its namespace.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import resource
import signal
import stat
import sys
import time

from private_headless import PrivateHeadlessSession, require_isolation, result_receipt, wait_for

BATCHES, PER_BATCH = 8, 8
SIZE = (640, 360)
SHM_BYTES = SIZE[0] * SIZE[1] * 4
CLIENT_CLASSES = (
    "gbm_allocator_owned", "gbm_external_wrapper", "owned_shm_dmabuf",
    "dmabuf_cpu_mapping", "gl_shm_upload", "gl_external_import", "gl_readback_pbo",
)
CLASSES = set(CLIENT_CLASSES) | {
    "gl_memory_upload", "gl_offscreen_raw", "gl_renderbuffer",
}
CURRENT = ("live_handles", "known_bytes", "unknown_size_handles")
STATS_KEYS = ("windows", "mapped", "surfaces", "opened", "closed", "created",
              "destroyed", "buffers_destroyed", "rss_kib", "anon_kib",
              "file_kib", "shared_kib", "swap_kib", "peak_kib")
ROOT_KEYS = ("desktop_candidate_only", "explicit_live_capture_only",
             "desktop_candidate_and_explicit_live_capture", "neither_current_candidate")


def require(condition, message):
    if not condition:
        raise AssertionError(message)


class Client:
    def __init__(self, session, executable, tag):
        self.p = session.launch_client([executable], tag, command_pipe=True)
        self.path = session.root / (tag + ".log")
        self.fd = os.open(self.path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        self.pending = bytearray()
        self.total = 0
        try:
            require(stat.S_ISREG(os.fstat(self.fd).st_mode), "client log is not regular")
            require(self.line() == "READY", "client did not become ready")
        except BaseException:
            self.close_log()
            raise

    def line(self):
        end = time.monotonic() + 4.0
        while time.monotonic() < end:
            newline = self.pending.find(b"\n")
            if newline >= 0:
                line = bytes(self.pending[:newline]).decode("ascii")
                del self.pending[:newline + 1]
                return line
            data = os.read(self.fd, min(4096, 65537 - self.total))
            if data:
                self.total += len(data)
                require(self.total <= 65536, "client reply log exceeded bound")
                self.pending.extend(data)
                continue
            require(self.p.poll() is None, "client exited before reply")
            time.sleep(0.02)
        raise TimeoutError("client reply deadline")

    def command(self, cmd):
        require(cmd in {"make", "retain", "discard", "replace", "resize", "status", "destroy"}, cmd)
        data = (cmd + "\n").encode("ascii")
        # At most one tiny request outstanding; a non-reading child cannot
        # block or accumulate an unbounded request pipe.
        fd = self.p.stdin.fileno()
        os.set_blocking(fd, False)
        require(os.write(fd, data) == len(data), "short client command")
        words = self.line().split()
        require(words[:2] == ["DONE", cmd] and len(words) == 8, words)
        values = tuple(int(v) for v in words[2:])
        require(all(v >= 0 for v in values), values)
        return values  # total, live, released, frames, configs, suspended

    def finish(self, graceful):
        try:
            if graceful:
                report = self.command("destroy")
                require(report[1] == 0, report)
                require(os.write(self.p.stdin.fileno(), b"quit\n") == 5,
                        "short client quit")
                self.p.wait(timeout=4)
                require(self.p.returncode == 0, self.p.returncode)
            else:
                # Only this Popen's own synthetic client, no object destroy
                # requests or signal directed at the compositor.
                self.p.kill()
                self.p.wait(timeout=4)
                require(self.p.returncode == -signal.SIGKILL, self.p.returncode)
        finally:
            # Retire the owned command pipe immediately, rather than holding
            # a descriptor for each completed client until session teardown.
            try:
                self.p.stdin.close()
            finally:
                self.close_log()

    def close_log(self):
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None


def windows(session):
    # session.windows() deliberately excludes unmapped windows, inappropriate
    # when checking whether a hidden root was actually destroyed.
    return {w["id"]: w for w in session.ipc("windows")}


def mapping(pid):
    """Only the owned child processes' private procfs, never host PIDs."""
    values = dict(maps=0, capacity_kib=0, rss_kib=0, pss_kib=0)
    selected = False
    for line in Path(f"/proc/{pid}/smaps").read_text().splitlines():
        if re.match(r"^[0-9a-f]+-[0-9a-f]+ ", line):
            selected = "memfd:mywm-synthetic-shm" in line
            if selected:
                lo, hi = line.split()[0].split("-")
                values["maps"] += 1
                values["capacity_kib"] += (int(hi, 16) - int(lo, 16)) // 1024
        elif selected:
            for key, label in (("rss_kib", "Rss:"), ("pss_kib", "Pss:")):
                if line.startswith(label):
                    values[key] += int(line.split()[1])
    return values


def sample(session):
    res = session.ipc("resources")
    stats = session.stats()
    pid = session.wm.pid
    require(res["pid"] == stats["pid"] == pid and session.wm.poll() is None,
            "resource samples must belong to the owned live WM")
    gpu = res["gpu_resource_accounting"]
    require(gpu["native_cache_counts"] is None and "not physical VRAM" in gpu["semantics"],
            "this fixture requires nested software backend semantics")
    require(set(gpu["classes"]) == CLASSES, "accounting class schema changed")
    totals = {}
    for name, v in gpu["classes"].items():
        # Same-thread quiescent samples; if concurrent counters are transiently
        # skewed, the settle predicate retries rather than inventing a leak.
        totals[name] = (v["allocations"] - v["releases"] == v["live_handles"]
                        and v["cumulative_known_allocated_bytes"]
                        - v["cumulative_known_released_bytes"] == v["known_bytes"])
    proc = Path(f"/proc/{pid}")
    rollup = {}
    for line in (proc / "smaps_rollup").read_text().splitlines():
        name, _, rest = line.partition(":")
        if name in ("Rss", "Pss", "Private_Clean", "Private_Dirty", "Swap"):
            rollup[name] = int(rest.split()[0])
    require(len(rollup) == 5, "incomplete process memory sample")
    return {
        "stats": {k: stats[k] for k in STATS_KEYS},
        "roots": {k: res["current_root_owners"][k]["roots"] for k in ROOT_KEYS},
        "dirty_roots": res["hidden_import_dirty_roots"],
        "dma_history_roots": res["dma_weak_history_roots"],
        "pending": (res["dmabuf_pending_requests"], res["dmabuf_pending_charged_bytes"]),
        "capture": res["capture_active_or_parked"],
        "classes": gpu["classes"], "accounting_balanced": totals,
        "gl_storage_requests": gpu["gl_storage_requests"],
        "gl_texture_delete_requests": gpu["gl_texture_delete_requests"],
        "owned_shm_mappings": mapping(pid), "process_memory_kib": rollup,
        "process_fd_count": len(list((proc / "fd").iterdir())),
    }


def current(sample, names=CLASSES):
    return {k: tuple(sample["classes"][k][f] for f in CURRENT) for k in names}


def semantic(sample, expected_windows, expected_maps):
    s = sample["stats"]
    m = sample["owned_shm_mappings"]
    return (s["windows"] == s["mapped"] == s["surfaces"] == expected_windows
            and sample["roots"]["desktop_candidate_only"] == expected_windows
            and all(sample["roots"][k] == 0 for k in ROOT_KEYS[1:])
            and not sample["capture"] and sample["dirty_roots"] == 0
            and sample["dma_history_roots"] == 0 and sample["pending"] == (0, 0)
            and m["maps"] == expected_maps and m["capacity_kib"] == expected_maps * SHM_BYTES // 1024
            and all(sample["accounting_balanced"].values())
            and current(sample, ("gl_shm_upload",))["gl_shm_upload"]
                == (expected_maps, expected_maps * SHM_BYTES, 0))


def settle(session, predicate, label):
    # Two consecutive independently sampled matches, separated by actual
    # redraw opportunities. Keep the most recent mismatch in failure output.
    last = None
    good = 0
    def attempt():
        nonlocal last, good
        last = sample(session)
        good = good + 1 if predicate(last) else 0
        return last if good >= 2 else None
    try:
        return wait_for(attempt, label, timeout=8)
    except TimeoutError as exc:
        raise AssertionError(f"{label}: {last}") from exc


def make(session, client):
    before = set(windows(session))
    report = client.command("make")
    require(report[1] == 1 and report[4] >= 1, report)
    def mapped():
        fresh = set(windows(session)) - before
        require(len(fresh) <= 1, fresh)
        if fresh:
            ident = next(iter(fresh))
            if windows(session)[ident]["rect"]:
                return ident
    ident = wait_for(mapped, "new real xdg toplevel")
    # A visible client must actually receive a frame; a hidden replacement
    # must not wait on that frame callback.
    wait_for(lambda: client.command("status")[3] > 0, "initial visible frame")
    require(mapping(client.p.pid)["maps"] == 1, "client SHM pool not mapped")
    return ident


def one(session, executable, sentinel, index, journal):
    hidden, graceful = bool(index & 1), not bool(index & 2)
    tag = f"client-{index:03}"
    client = Client(session, executable, tag)
    try:
        ident = make(session, client)
        original = client.command("status")
        retained = client.command("retain")
        require(retained[0] == original[0] + 1 and retained[1] == 2, retained)
        # Two genuine protocol buffers coexist; observe a release callback
        # before dropping spares (not a proxy based on framebuffer counters).
        def presented_and_released():
            report = client.command("status")
            return report if report[3] > original[3] and report[2] > 0 else None
        released = wait_for(presented_and_released, "visible buffer frame and release")
        require(mapping(client.p.pid)["maps"] == 2, "retained pools not mapped")
        prior = client.command("discard")
        require(prior[1] == 1, prior)
        if hidden:
            session.ipc("move_workspace", id=ident, workspace=1)
            wait_for(lambda: (w := windows(session).get(ident)) is not None
                     and w["workspace"] == 1 and w["rect"] is None,
                     "hidden workspace membership")
            # Fresh buffer after hiding, then prove protocol processing using
            # roundtrip reply, not a hidden frame callback.
            after = client.command("replace")
            require(after[0] == prior[0] + 1 and after[1] == 1, after)
        else:
            after = client.command("resize")
            require(after[0] == prior[0] + 1 and after[1] == 1, after)
            wait_for(lambda: client.command("status")[3] > prior[3], "visible resized frame")
        require(mapping(client.p.pid)["maps"] == 1, "replacement pool count")
        require(set(windows(session)) == {sentinel, ident}, "unexpected temporary root")
        client.finish(graceful)
    except BaseException:
        # Session owns and retires the process even when a protocol step fails.
        client.close_log()
        raise
    wait_for(lambda: set(windows(session)) == {sentinel}, "retired temporary toplevel")
    journal.write(json.dumps({"client": index, "hidden": hidden,
                              "graceful": graceful, "initial": original, "released": released,
                              "before": prior, "after": after,
                              "exit": client.p.returncode}) + "\n")
    journal.flush()


def main():
    root, weston, binary, executable = map(Path, sys.argv[1:5])
    parent_mnt = os.environ["MYWM_TEST_PARENT_MNT_NS"]
    parent_pid = os.environ["MYWM_TEST_PARENT_PID_NS"]
    require_isolation(root, parent_mnt, parent_pid)
    require(resource.getrlimit(resource.RLIMIT_FSIZE) == (16 * 1024 * 1024,) * 2,
            "private runner lacks exact inherited hard/soft file limit")
    # Exact external pin set (including the complete Weston runtime manifest)
    # is provided by the outer runner; independently confirm direct ELFs.
    pins = json.loads(Path(sys.argv[5]).read_text())
    for name, path in (("mywm", binary), ("client", executable)):
        with path.open("rb") as f:
            require(hashlib.file_digest(f, "sha256").hexdigest() == pins[name],
                    f"{name} input hash mismatch")
    evidence = root / "lifecycle.jsonl"
    with evidence.open("x") as journal, PrivateHeadlessSession(
        root, weston, binary, parent_mnt=parent_mnt,
        parent_pid=parent_pid, executables=[executable],
        size=(1280, 720), bus=False,
    ) as session:
        def record(label, value):
            journal.write(json.dumps({"sample": label, "value": value}, sort_keys=True) + "\n")
            journal.flush()
        initial = settle(session, lambda s: semantic(s, 0, 0), "initial empty scene")
        record("initial", initial)
        sentinel_client = Client(session, executable, "sentinel")
        sentinel = make(session, sentinel_client)
        # Warm every combination before comparing caches; no need to build or
        # restart the compositor between independent connections.
        for index in range(4):
            one(session, executable, sentinel, index, journal)
        baseline = settle(session, lambda s: semantic(s, 1, 1), "warm sentinel scene")
        record("warm", baseline)
        for batch in range(BATCHES):
            for n in range(PER_BATCH):
                one(session, executable, sentinel, 4 + batch * PER_BATCH + n, journal)
            settled = settle(session, lambda s: semantic(s, 1, 1)
                              and current(s) == current(baseline)
                              and s["process_fd_count"] == baseline["process_fd_count"],
                              f"batch {batch + 1} baseline")
            # Exact root/client object deltas, not just snapshots after a quit.
            for counter in ("opened", "closed", "created", "destroyed"):
                require(settled["stats"][counter] - baseline["stats"][counter]
                        == (batch + 1) * PER_BATCH, (counter, settled))
            record(f"batch-{batch + 1}", settled)
        sentinel_client.finish(True)
        wait_for(lambda: not windows(session), "retired sentinel")
        empty = settle(session, lambda s: semantic(s, 0, 0)
                       and current(s, CLIENT_CLASSES) == current(initial, CLIENT_CLASSES),
                       "all synthetic clients retired")
        record("empty", empty)
        # Not a Winit idle CPU benchmark: Winit intentionally requests redraw.
        # Every quiet point checks logical handles, not allocator RSS/VRAM.
        deadline = time.monotonic() + 10
        for i in range(10):
            time.sleep(max(0, deadline - (9 - i) - time.monotonic()))
            quiet = sample(session)
            require(semantic(quiet, 0, 0) and current(quiet) == current(empty)
                    and quiet["process_fd_count"] == empty["process_fd_count"], quiet)
            for k in CLIENT_CLASSES:
                require(quiet["classes"][k] == empty["classes"][k], (k, quiet))
            record(f"quiet-{i+1}", quiet)
    result_receipt(root, "shm-client-lifecycle",
                   {"64-independent-client-lifecycles": True,
                    "hidden-and-abrupt-retirement": True, "sentinel-owner-preserved": True,
                    "all-class-settled-accounting": True, "empty-quiet-10s": True},
                   pins, [evidence, root / "wm.log", root / "weston-render.log",
                          root / "sentinel.log", *sorted(root.glob("client-*.log"))])


if __name__ == "__main__":
    main()
