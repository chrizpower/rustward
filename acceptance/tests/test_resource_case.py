from pathlib import Path
import os
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import resource_case as resources
from fixtures import resource_probe as probe


class ResourceTests(unittest.TestCase):
    def test_existing_group_requires_explicit_empty_evidence(self):
        with tempfile.TemporaryDirectory() as folder:
            group = Path(folder) / "run"
            self.assertTrue(resources.empty_or_removed(group))
            group.mkdir()
            self.assertFalse(resources.empty_or_removed(group))
            events = group / "cgroup.events"
            events.write_text("populated 1\nfrozen 0\n")
            self.assertFalse(resources.empty_or_removed(group))
            events.write_text("populated 0\nfrozen 0\n")
            self.assertTrue(resources.empty_or_removed(group))

    def test_pressure_needs_kernel_evidence_for_each_limit_without_oom(self):
        with tempfile.TemporaryDirectory() as folder:
            group = Path(folder)
            controls = {"pids.max": resources.TASKS, "cpu.max": "50000 100000",
                        "memory.max": resources.MEMORY}
            for name, value in controls.items():
                (group / name).write_text(str(value))
            for name, value in controls.items():
                (group / name).write_text("25000 100000" if name == "cpu.max" else "1")
                with self.assertRaisesRegex(RuntimeError, "configured limits"):
                    resources.check_limits(group)
                (group / name).write_text(str(value))
            self.assertEqual(resources.check_limits(group)["cpu"], [50000, 100000])
            counts = {"pids.events": "max 1", "cpu.stat": "nr_throttled 1",
                      "memory.events": "high 1\noom_kill 0"}
            for name, value in counts.items():
                (group / name).write_text(value)
            for name, value in counts.items():
                (group / name).write_text(value.replace("1", "0"))
                with self.assertRaisesRegex(RuntimeError, "kernel resource pressure"):
                    resources.check_pressure(group)
                (group / name).write_text(value)
            self.assertEqual(resources.check_pressure(group)["memory_high"], 1)
            (group / "pressure-observed").touch()
            self.assertEqual(len(probe.memory_pressure(group)), 1)
            (group / "memory.events").write_text("high 1\noom_kill 1")
            with self.assertRaisesRegex(RuntimeError, "memory kill"):
                resources.check_pressure(group)

    def test_checks_group_ownership_before_applying_memory_pressure(self):
        identity = "a" * 64
        for owner, path in [("native", f"/unit/{identity}"),
                            ("systemd", f"/unit/rustward-run-{identity}.service")]:
            with patch.object(resources.dual, "rows", return_value=[(identity, owner, path)]):
                self.assertEqual(resources.group_for(None, owner, identity),
                                 resources.dual.CGROUP / path.lstrip("/"))
            for unsafe in ("../" + path, "/other/../" + path, path + ".other", "/", None):
                with patch.object(resources.dual, "rows", return_value=[(identity, owner, unsafe)]):
                    with self.assertRaisesRegex(RuntimeError, "cgroup identity"):
                        resources.group_for(None, owner, identity)

    def test_probe_does_not_accept_missing_controls_as_permission_denials(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "missing"
            with self.assertRaises(FileNotFoundError):
                probe.denied(path, os.O_WRONLY)
            probe.denied(path, os.O_RDONLY, hidden=True)
            path.write_bytes(b"synthetic")
            with self.assertRaisesRegex(RuntimeError, "Unexpected access"):
                probe.denied(path, os.O_WRONLY)
            self.assertEqual(path.read_bytes(), b"synthetic")
