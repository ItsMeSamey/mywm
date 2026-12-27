"""Pure contract regressions. These do not start any compositor or bus."""
import hashlib
import json
import os
import signal
import socket
import stat
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from private_headless import read_small_json, recv_bounded, result_receipt, safe_path


class ContractTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()

    def test_path_boundary_and_symlinked_parent(self):
        self.assertEqual(safe_path(self.root, self.root / "child"), self.root / "child")
        with self.assertRaises(ValueError):
            safe_path(self.root, self.root / ".." / "escape")
        (self.root / "alias").symlink_to(self.root)
        with self.assertRaises(ValueError):
            safe_path(self.root, self.root / "alias" / "child")

    def test_real_readiness_record_or_not_ready(self):
        path = self.root / "ready.json"
        self.assertIsNone(read_small_json(self.root, path))
        path.write_text("{")
        self.assertIsNone(read_small_json(self.root, path))
        path.write_text('{"width":800,"height":600}')
        self.assertEqual(read_small_json(self.root, path), {"width": 800, "height": 600})
        alias = self.root / "readiness-link"
        alias.symlink_to(path)
        with self.assertRaises(OSError):
            read_small_json(self.root, alias)

    def test_fifo_readiness_without_writer_is_rejected_immediately(self):
        path = self.root / "fifo"
        os.mkfifo(path)
        # The regression must fail in finite time even if a future change
        # accidentally performs a blocking open before fstat.
        def alarm(signum, frame):
            raise TimeoutError("FIFO readiness open blocked")
        previous = signal.signal(signal.SIGALRM, alarm)
        try:
            signal.setitimer(signal.ITIMER_REAL, 1.0)
            with self.assertRaises(ValueError):
                read_small_json(self.root, path)
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0.0)
            signal.signal(signal.SIGALRM, previous)

    def test_slow_trickle_has_absolute_deadline_in_both_modes(self):
        for newline in (True, False):
            with self.subTest(newline=newline):
                left, right = socket.socketpair()
                stop = threading.Event()
                first = threading.Event()
                sent = []
                def trickle():
                    # No newline or EOF until asked to stop. Every byte is
                    # individually prompt, so inactivity alone cannot bound
                    # the response.
                    while not stop.is_set():
                        try:
                            right.sendall(b"x")
                        except OSError:
                            break
                        sent.append(1)
                        first.set()
                        if stop.wait(0.025):
                            break
                worker = threading.Thread(target=trickle, daemon=True)
                with left, right:
                    worker.start()
                    try:
                        self.assertTrue(first.wait(1.0))
                        started = time.monotonic()
                        with self.assertRaises(TimeoutError):
                            recv_bounded(left, deadline=started+0.2,
                                         newline=newline)
                        self.assertLess(time.monotonic()-started, 1.0)
                        self.assertGreaterEqual(len(sent), 2)
                    finally:
                        stop.set()
                        worker.join(1.0)
                    self.assertFalse(worker.is_alive())

    def test_bounded_receive_line_eof_and_oversize(self):
        left, right = socket.socketpair()
        with left, right:
            right.sendall(b'{"ok":true}\n')
            self.assertEqual(recv_bounded(left, deadline=time.monotonic()+1,
                                         newline=True), b'{"ok":true}\n')
        left, right = socket.socketpair()
        with left, right:
            right.sendall(b'{}')
            right.shutdown(socket.SHUT_WR)
            self.assertEqual(recv_bounded(left, deadline=time.monotonic()+1,
                                         newline=False), b'{}')
        left, right = socket.socketpair()
        with left, right:
            right.sendall(b'12345')
            right.shutdown(socket.SHUT_WR)
            with self.assertRaises(ValueError):
                recv_bounded(left, deadline=time.monotonic()+1,
                             newline=False, limit=4)

    def test_failed_check_never_claims_success_and_no_overwrite(self):
        actual = self.root / "wire.log"
        actual.write_bytes(b"fixture wire evidence")
        pin = hashlib.sha256(b"approved artifact").hexdigest()
        # This unit test checks the receipt contract only, not outer namespace
        # admission. Production calls use the real owned_root check.
        with patch("private_headless.owned_root", return_value=self.root):
            real_fsync = os.fsync
            modes = []
            def observe_sync(fd):
                modes.append(stat.S_IFMT(os.fstat(fd).st_mode))
                real_fsync(fd)
            with patch("private_headless.os.fsync", side_effect=observe_sync):
                receipt = result_receipt(self.root, "case", {"native-wire": False},
                                         {"app": pin}, [actual])
            self.assertIn(stat.S_IFREG, modes)
            self.assertIn(stat.S_IFDIR, modes)
            data = json.loads(receipt.read_text())
            self.assertFalse(data["passed"])
            self.assertEqual(data["evidence"]["wire.log"]["sha256"],
                             hashlib.sha256(actual.read_bytes()).hexdigest())
            with self.assertRaises(FileExistsError):
                result_receipt(self.root, "case", {"native-wire": True},
                               {"app": pin}, [actual])
            self.assertFalse(json.loads(receipt.read_text())["passed"])

    def test_symlink_evidence_is_not_dereferenced(self):
        target = self.root / "source"
        target.write_bytes(b"actual source")
        link = self.root / "link"
        link.symlink_to(target)
        pin = hashlib.sha256(b"approved artifact").hexdigest()
        with patch("private_headless.owned_root", return_value=self.root):
            receipt = result_receipt(self.root, "link-case", {"identity": True},
                                     {"app": pin}, [target, link])
            data = json.loads(receipt.read_text())
            self.assertEqual(data["evidence"]["link"], {"kind": "link", "target": str(target)})
            bad = self.root / "bad"
            bad.symlink_to(self.root.parent)
            with self.assertRaises(ValueError):
                result_receipt(self.root, "bad-case", {"identity": True}, {"app": pin}, [bad])


if __name__ == "__main__":
    unittest.main()
