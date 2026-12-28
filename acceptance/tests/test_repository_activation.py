import contextlib
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

if sys.platform == "linux":
    import repository_activation as activation


@unittest.skipUnless(sys.platform == "linux", "the fixture checks Linux Unix socket credentials")
class RepositoryActivation(unittest.TestCase):
    def test_repository_allows_only_named_workload_traversal_outside_group(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            root.chmod(0o750)
            activation.allow_traversal(root, 12345)
            self.assertEqual(root.stat().st_mode & 0o777, 0o750)
            acl = os.getxattr(root, "system.posix_acl_access")
            self.assertEqual(acl[12:20], bytes.fromhex("0200 0100 39300000"))
            self.assertEqual(len(acl), 44)

    def test_worker_gets_original_socket_and_stops_on_shutdown(self):
        program = """
import os, socket, struct
peer = socket.socket(fileno=0)
pid, uid, _ = struct.unpack('iII', peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
peer.sendall(f'{pid}:{uid}'.encode())
peer.recv(1)
"""
        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
            parent = Path(tmp)
            path = parent / "prepare.sock"
            children = []
            clients = []

            @contextlib.contextmanager
            def launch(number, connection):
                command = [sys.executable, "-I", "-B", "-c", program]
                with activation.worker(parent, number, connection, command, subprocess.DEVNULL) as child:
                    children.append(child)
                    yield child

            def client():
                stream = stack.enter_context(socket.socket(socket.AF_UNIX))
                stream.settimeout(3)
                stream.connect(str(path))
                clients.append(stream)
                return stream

            def check_peer(stream):
                self.assertEqual(stream.recv(128), f"{os.getpid()}:{os.geteuid()}".encode())

            with patch.object(activation, "request_group",
                              side_effect=lambda *_: contextlib.nullcontext(parent)):
                with activation.listen(path, os.geteuid(), launch):
                    self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                    for _ in range(activation.CONNECTIONS):
                        check_peer(client())
                    queued = client()
                    queued.settimeout(0.15)
                    with self.assertRaises(TimeoutError):
                        queued.recv(1)
                    clients[0].sendall(b"x")
                    queued.settimeout(3)
                    check_peer(queued)
            self.assertEqual((parent / "cgroup.procs").read_text(), "0\n")
            self.assertEqual(len(children), activation.CONNECTIONS + 1)
            self.assertTrue(all(child.poll() is not None for child in children))
            self.assertFalse(path.exists())

    def test_rejects_unexpected_peer_before_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "prepare.sock"
            with patch.object(activation.os, "chown"):
                with activation.listen(path, os.geteuid() + 1, self.fail):
                    with socket.socket(socket.AF_UNIX) as stream:
                        stream.settimeout(3)
                        stream.connect(str(path))
                        self.assertEqual(stream.recv(1), b"")
            self.assertFalse(path.exists())
