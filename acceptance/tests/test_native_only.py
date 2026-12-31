import os
from pathlib import Path
import pwd
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import native_only


class NativeOnlyTests(unittest.TestCase):
    def test_standalone_manifest_and_task_contracts(self):
        def copy(source, target):
            target.write_bytes(b"synthetic")
            target.chmod(0o755)

        def identify(tool, kind, path):
            data = tomllib.loads(path.read_text())
            self.assertEqual(tool, tools / "acceptance")
            if kind == "host":
                self.assertEqual(data["version"], 2)
                self.assertNotIn("launcher", data)
                return "a" * 64
            self.assertEqual(kind, "runtime")
            self.assertEqual(data["host"], "a" * 64)
            self.assertEqual(list(data["files"]), ["bin/printf"])
            return "b" * 64

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "jail"
            tools = Path(directory) / "tools"
            with patch.object(native_only.shutil, "copy", side_effect=copy), \
                    patch.object(native_only.NativeHost, "libraries"), \
                    patch.object(native_only, "identify", side_effect=identify):
                runtime, _ = native_only.prepare(root, tools, pwd.getpwuid(os.getuid()))
            service = tomllib.loads((root / "rustward.toml").read_text())
            self.assertEqual(service["execution"]["supervisor"], "native")
            marker = root / "state/new-installation"
            self.assertEqual(marker.read_bytes(), b"/state\n")
            self.assertEqual(marker.stat().st_mode & 0o777, 0o600)
            tasks = root / "tasks"
            ordinary = tomllib.loads((tasks / "ordinary.toml").read_text())
            protected = tomllib.loads((tasks / "protected.toml").read_text())
            self.assertEqual(ordinary["executable"], f"/runtimes/{runtime}/bin/printf")
            self.assertNotIn("credential", ordinary)
            self.assertEqual(protected["credential"], {"name": "not-provisioned", "delivery": "file"})
            self.assertEqual(protected["arguments"], ordinary["arguments"])

    def test_systemd_library_is_rejected_before_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            host = native_only.NativeHost(Path(directory))
            with self.assertRaisesRegex(RuntimeError, "systemd dependency"):
                host.pin(Path("/lib/libsystemd.so.0"))


if __name__ == "__main__":
    unittest.main()
