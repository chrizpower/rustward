from contextlib import closing
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import dual


class DualTests(unittest.TestCase):
    def test_generated_credential_modes_are_exclusive(self):
        with tempfile.TemporaryDirectory() as directory:
            case = Path(directory)
            (case / "tasks").mkdir()
            runtime = case / "runtime"
            for mode, delivery in (("file", "file"), ("pipe", "stdin")):
                dual.task(case, runtime, "probe", "dual_probe.py", [mode, case / "data"],
                          delivery)
                task = tomllib.loads((case / "tasks/probe.toml").read_text())
                self.assertEqual(task["credential"], {"name": "vault", "delivery": delivery})
                self.assertEqual(task["arguments"][3], {"literal": mode})
                self.assertNotIn("supervisor", task)

    def test_recovery_refusal_must_name_the_owner_and_preserve_state(self):
        with tempfile.TemporaryDirectory() as directory:
            case = Path(directory)
            (case / "state").mkdir()
            database = case / "state/state.db"
            with closing(sqlite3.connect(database)) as db:
                for table in ("runs", "launches", "dispatch_control"):
                    db.execute(f"CREATE TABLE {table}(id INTEGER)")
            reason = "Restart with supervisor native to recover unfinished runs, then retry"

            def refuse(code):
                return [sys.executable, "-c", f"{code}raise SystemExit({reason!r})", str(database)]

            self.assertEqual(dual.rejected_switch(case, refuse(""), "native"), reason)
            with self.assertRaisesRegex(RuntimeError, "recovery instructions"):
                dual.rejected_switch(case, refuse(""), "systemd")
            for table in ("runs", "launches", "dispatch_control"):
                insert = ("import sqlite3, sys; db = sqlite3.connect(sys.argv[1]); "
                          f"db.execute('INSERT INTO {table} VALUES (1)'); db.commit(); db.close(); ")
                with self.assertRaisesRegex(RuntimeError, "changed admission"):
                    dual.rejected_switch(case, refuse(insert), "native")

    def test_delegation_enters_the_service_leaf_without_expanding_arguments(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            parent = root / "rustward-case"
            service = parent / "service"
            account = SimpleNamespace(pw_uid=2000, pw_gid=2000)
            with patch.object(dual, "CGROUP", root), patch("os.chown"), patch.object(Path, "rmdir"):
                with dual.delegation(account, "case") as enter:
                    (parent / "cgroup.events").write_text("populated 0\n")
                    command = enter(["/usr/bin/printf", "%s", "$HOME *"])
                    output = subprocess.check_output(command, timeout=5)
                    self.assertEqual(output, b"$HOME *")
                    self.assertEqual((service / "cgroup.procs").read_text(), "0\n")
                    self.assertEqual((parent / "cgroup.subtree_control").read_text(),
                                     "+cpu +memory +pids")
                    (service / "cgroup.procs").write_text("")
                self.assertEqual((parent / "cgroup.kill").read_text(), "1")

    def test_delegation_rejects_root_and_unsafe_names(self):
        for uid, name in [(0, "case"), (2000, "../path")]:
            with self.assertRaises(RuntimeError):
                with dual.delegation(SimpleNamespace(pw_uid=uid), name):
                    self.fail("Unsafe delegation")
