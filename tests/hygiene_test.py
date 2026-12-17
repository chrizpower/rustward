"""Exercise repository checks with an isolated working tree."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"
sys.path.insert(0, str(SCRIPTS))
import doctor


class RepositoryTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        local = subprocess.check_output(["git", "rev-parse", "--local-env-vars"], text=True).splitlines()
        self.env = {k: v for k, v in os.environ.items() if k not in local}
        self.git("init", "-q")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, env=self.env, check=True)

    def check(self, expected):
        result = subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "check_repository.py"],
                                cwd=self.root, env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, expected, result.stderr)
        return result.stderr

    def test_working_tree_sizes_attributes_and_ignored_files(self):
        (self.root / ".gitattributes").write_text("generated -token-limit\n")
        (self.root / ".gitignore").write_text("ignored\n")
        for name in ("generated", "ignored", "new file"):
            (self.root / name).write_bytes(b"x" * 20001)
        error = self.check(1)
        self.assertIn("new file has 20001", error)
        self.assertNotIn("generated", error)
        self.assertNotIn("ignored", error)
        source = self.root / "new file"
        source.write_bytes(b"x" * 20000)
        self.git("add", ".")
        self.check(0)
        source.write_bytes(b"x" * 20001)
        self.assertIn("new file has 20001", self.check(1))

    def test_domain_terms_in_prose_source_and_tests(self):
        cases = [
            ("guide.md", "QuEuEd " "TASKS", "queued run"),
            ("queue.rs", "fn cancel_queued_" "request() {}", "queued run"),
            ("schedule.py", "MISSED_" "RUNS = 0", "missed occurrence"),
            ("action.spec.ts", "expectExecution" "Retries()", "run again"),
            ("Review.svelte", "<h1>External " "review</h1>", "review external work"),
            ("output.ts", "const perRun" "LogLimit = 1", "output limit per run"),
        ]
        for name, text, _ in cases:
            (self.root / name).write_text(f"\n{text}\n")
        self.git("add", "guide.md")
        errors = self.check(1).splitlines()
        self.assertEqual(len(errors), len(cases), errors)
        for name, _, term in cases:
            self.assertTrue(any(f"{name}:2 " in error and term in error for error in errors), errors)

    def test_domain_term_boundaries_and_exclusions(self):
        (self.root / "source.rs").write_text(
            "DEFAULT_LOG_LIMIT log_capacity cleanup_grace\n"
            "systemd job, attempt, service log limit, queued runs, missed occurrences\n"
            "dequeued_tasks missed_runtime external_reviewer\n")
        sample = "queued-" "request"
        (self.root / "guide.md").write_text(f"```\n{sample}\n```\n")
        (self.root / ".gitattributes").write_text("generated.ts -token-limit\n")
        (self.root / "generated.ts").write_text(sample)
        (self.root / "link.ts").symlink_to("generated.ts")
        self.check(0)

    def test_relative_paths_headings_and_code_examples(self):
        (self.root / "docs").mkdir()
        (self.root / "docs/guide.md").write_text(
            "# Guide\n[home](../README.md#start-here) [guide](#guide) [web](https://example.org)\n"
            "`[inline](missing)`\n```md\n[example](missing)\n```\n")
        home = self.root / "README.md"
        home.write_text("## Start here!\n")
        self.check(0)
        home.write_text("## Renamed\n")
        self.assertIn("guide.md:2 missing heading", self.check(1))
        home.unlink()
        self.assertIn("guide.md:2 missing local target", self.check(1))


class ToolTests(unittest.TestCase):
    def test_node_versions(self):
        for version in ("v20.18.9", "v21.9.0", "v22.11.0"):
            self.assertFalse(doctor.supports_node(version))
        for version in ("v20.19.0", "v22.12.0", "v24.0.0"):
            self.assertTrue(doctor.supports_node(version))

    def test_python_override_and_bundled_pip(self):
        self.assertIn("absolute", doctor.check_python("relative"))
        with patch.object(doctor, "output", side_effect=[FileNotFoundError(), "22.2", "22.3"]):
            self.assertIn("RUSTWARD_TEST_PYTHON", doctor.check_python("/python"))
            self.assertIn("22.3", doctor.check_python("/python"))
            self.assertIsNone(doctor.check_python("/python"))


if __name__ == "__main__":
    unittest.main()
