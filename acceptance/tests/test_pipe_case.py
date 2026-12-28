import json
import os
from pathlib import Path
from secrets import token_hex
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ACCEPTANCE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ACCEPTANCE))
from fixtures import pipe_ssh
from pipe_case import fingerprint, verify


class PipeWorkloadTests(unittest.TestCase):
    def test_executable_vault_helper_requires_one_complete_pipe_input(self):
        with tempfile.TemporaryDirectory() as directory:
            runtime = Path(directory)
            (runtime / "bin").mkdir()
            (runtime / "bin/python3").symlink_to(sys.executable)
            helper = runtime / "vault_stdin"
            shutil.copy(ACCEPTANCE / "fixtures/vault_stdin", helper)
            password = token_hex(32).encode()
            with subprocess.Popen([helper], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as task:
                output = task.communicate(password, timeout=5)[0]
                self.assertEqual(task.returncode, 0)
                self.assertTrue(output == password)
            for invalid in (b"", password[:-1], password + b"x", b"g" * 64):
                result = subprocess.run([helper], input=invalid, capture_output=True, timeout=5)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(result.stdout or result.stderr)
            with helper.open("rb") as regular:
                result = subprocess.run([helper], stdin=regular, capture_output=True, timeout=5)
                self.assertNotEqual(result.returncode, 0)

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("ssh-agent") and
                         shutil.which("ssh-add"), "Linux OpenSSH client required")
    def test_fresh_agent_has_no_identity_and_closes_after_failure(self):
        runtime = Path(shutil.which("ssh-agent")).parent.parent
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory) / ("a" * 110)
            work.mkdir()
            with self.assertRaisesRegex(RuntimeError, "synthetic failure"):
                with pipe_ssh.empty_agent(runtime, work) as socket:
                    self.assertTrue(Path(socket).is_socket())
                    raise RuntimeError("synthetic failure")
            self.assertFalse((work / "agent.sock").exists())
            start = json.loads((work / "agent-start.json").read_text())
            stop = json.loads((work / "agent-stop.json").read_text())
            self.assertTrue(start["empty"] and stop["reaped"])
            self.assertEqual(start["pid"], stop["pid"])
            with self.assertRaises(ChildProcessError):
                os.waitpid(start["pid"], os.WNOHANG)

    def test_options_use_strict_pin_and_only_the_new_agent(self):
        with patch.dict(os.environ, {}, clear=True):
            args = pipe_ssh.arguments(Path("/runtime"), Path("/fixture"), "/agent")
            self.assertIn("/runtime/vault_stdin", args)
            self.assertIn("@/fixture/vars.vault", args)
            self.assertEqual(os.environ["ANSIBLE_SSH_AGENT"], "/agent")
            flags = shlex.split(os.environ["ANSIBLE_SSH_ARGS"])
            for expected in ("StrictHostKeyChecking=yes", "UserKnownHostsFile=/fixture/known_hosts",
                             "IdentityAgent=/agent", "IdentitiesOnly=yes", "ControlPath=none",
                             "ForwardAgent=no", "PasswordAuthentication=no"):
                self.assertIn(expected, flags)
            self.assertNotIn("IdentityAgent=none", flags)

    def test_server_fingerprint_and_wrong_pin_are_both_required(self):
        public = b"ssh-ed25519 YWJj"
        accepted = b"Accepted publickey for rustward-target ED25519 " + fingerprint(public)
        confirmed = b"PIPE_REMOTE_CONFIRMED"
        rejected = b"Host key verification failed"
        verify("wrong-pin", rejected, False, b"", public)
        verify("correct-pin", confirmed, True, accepted, public)
        with self.assertRaises(RuntimeError):
            verify("wrong-pin", rejected, False, accepted, public)
        with self.assertRaises(RuntimeError):
            verify("wrong-pin", b"Permission denied", False, b"", public)
        with self.assertRaises(RuntimeError):
            verify("correct-pin", confirmed, True, accepted, b"ssh-ed25519 ZGVm")
