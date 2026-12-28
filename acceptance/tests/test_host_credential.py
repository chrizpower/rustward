from base64 import b64decode
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ACCEPTANCE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ACCEPTANCE))
from fixtures.host_credential import HEADER
from prepare import install_credential_client
from ssh_credentials import encrypt


class HostCredentialTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "linux", "The test client uses a Linux memory file")
    def test_forwards_the_encrypted_bytes_and_name_for_path_and_stdin(self):
        with tempfile.TemporaryDirectory() as directory:
            runtime = Path(directory)
            (runtime / "bin").mkdir()
            (runtime / "bin/python3").symlink_to(sys.executable)
            shutil.copyfile(ACCEPTANCE / "fixtures/host_credential.py", runtime / "host_credential.py")
            helper = runtime / "test-client"
            helper.write_text('#!/bin/sh\n[ "$4" = "--name=expected" ] && [ "$5" = "-" ] || exit 1\nexec /bin/cat\n')
            install_credential_client(runtime, helper)
            args = [runtime / "bin/systemd-creds", "--user", "--newline=no", "decrypt"]
            source = runtime / "mock.cred"
            ciphertext = b"synthetic ciphertext"
            for prefix in (HEADER, b""):
                source.write_bytes(prefix + ciphertext)
                for path in (source, "-"):
                    result = subprocess.run([*args, "--name=expected", path, "-"], env={},
                                            input=source.read_bytes() if path == "-" else b"",
                                            capture_output=True, check=True, timeout=5)
                    self.assertEqual(result.stdout, ciphertext)
                result = subprocess.run([*args, "--name=wrong", source, "-"],
                                        env={}, capture_output=True, timeout=5)
                self.assertEqual(result.returncode, 1)
                self.assertFalse(result.stdout)

    def test_synthetic_header_is_limited_to_the_host_only_fixture(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "vault.cred"
            account = SimpleNamespace(pw_uid=1000, pw_gid=1001)
            def client(args, **options):
                self.assertIn("--with-key=host", args)
                self.assertIn("--uid=1000", args)
                self.assertIn("--name=vault", args)
                Path(args[-1]).write_bytes(b"ciphertext")
            with patch("ssh_credentials.subprocess.run", side_effect=client), patch("os.chown") as owner:
                encrypt(account, source, "vault", b"test")
            owner.assert_called_once_with(source.with_suffix(".pending"), 0, account.pw_gid)
            self.assertEqual(source.stat().st_mode & 0o777, 0o640)
            self.assertEqual(source.read_bytes(), HEADER + b"ciphertext")
            self.assertEqual(b64decode(HEADER[:24])[:16].hex(), "ef4ac13679a9480ea7db68897f9f165d")
