"""Check version bumps and the Git publication gate."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/version.py"


class VersionGate(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        local_variables = subprocess.check_output(["git", "rev-parse", "--local-env-vars"], text=True)
        self.environment = {key: value for key, value in os.environ.items() if key not in local_variables.splitlines()}
        self.git("init", "-q")
        self.git("config", "user.name", "Version test")
        self.git("config", "user.email", "version@example.invalid")
        self.git("config", "commit.gpgSign", "false")
        self.git("config", "core.hooksPath", os.devnull)
        self.write("Cargo.toml", '[package]\nname = "rustward"\nversion = "0.1.9"\n')
        self.write("Cargo.lock", 'version = 4\n\n[[package]]\nname = "rustward"\nversion = "0.1.9"\n'
                                  '\n[[package]]\nname = "other"\nversion = "1.2.3"\n')
        self.write("src/lib.rs", "pub fn operation() {}\n")
        self.base = self.commit()

    def write(self, name, content):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.environment, text=True).strip()

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-qm", "Add version fixture")
        return self.git("rev-parse", "HEAD")

    def run_version(self, *args, updates=None):
        return subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), *args],
            cwd=self.root, env=self.environment, text=True, input=updates, capture_output=True,
        )

    def test_bump_changes_only_the_package_version(self):
        for kind, version in [("patch", "0.1.10"), ("minor", "0.2.0")]:
            result = self.run_version("bump", kind)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                (self.root / "Cargo.toml").read_text(),
                f'[package]\nname = "rustward"\nversion = "{version}"\n',
            )
            lock = (self.root / "Cargo.lock").read_text()
            self.assertIn(f'name = "rustward"\nversion = "{version}"', lock)
            self.assertIn('name = "other"\nversion = "1.2.3"', lock)
            head = self.commit()
            result = self.run_version("check", self.base, head)
            self.assertEqual((result.returncode, result.stdout.strip()), (0, "true"), result.stderr)
            self.base = head

    def test_main_push_requires_one_bump_for_multiple_commits(self):
        self.write("src/lib.rs", "pub fn new_operation() {}\n")
        head = self.commit()
        push = lambda branch, revision: f"{branch} {revision} {branch} {self.base}\n"
        rejected = self.run_version("pre-push", updates=push("refs/heads/main", head))
        self.assertEqual(rejected.returncode, 1, rejected.stderr)
        self.assertIn("Product changes require a version above 0.1.9", rejected.stderr)
        ignored = self.run_version("pre-push", updates=push("refs/heads/topic", head))
        self.assertEqual(ignored.returncode, 0, ignored.stderr)
        bumped = self.run_version("bump", "minor")
        self.assertEqual(bumped.returncode, 0, bumped.stderr)
        accepted = self.run_version("pre-push", updates=push("refs/heads/main", self.commit()))
        self.assertEqual(accepted.returncode, 0, accepted.stderr)

    def test_documentation_only_does_not_publish(self):
        self.write("README.md", "# Notes\n")
        self.write("docs/guide.md", "# Guide\n")
        result = self.run_version("check", self.base, self.commit())
        self.assertEqual((result.returncode, result.stdout.strip()), (0, "false"), result.stderr)

    def test_moving_product_code_to_docs_requires_a_bump(self):
        (self.root / "docs").mkdir()
        (self.root / "src/lib.rs").rename(self.root / "docs/example.md")
        result = self.run_version("check", self.base, self.commit())
        self.assertEqual(result.returncode, 1, result.stderr)

    def test_mismatched_lockfile_cannot_pass_or_be_bumped(self):
        manifest = (self.root / "Cargo.toml").read_text().replace("0.1.9", "0.2.0")
        self.write("Cargo.toml", manifest)
        result = self.run_version("check", self.base, self.commit())
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("must have the same package version", result.stderr)
        self.assertEqual(self.run_version("bump", "minor").returncode, 1)
        self.assertEqual((self.root / "Cargo.toml").read_text(), manifest)


if __name__ == "__main__":
    unittest.main()
