#![cfg(target_os = "linux")]

use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const WHEEL: &str = include_str!("../acceptance/python_wheel.py");

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

struct Fixture {
    _root: tempfile::TempDir,
    catalog: PathBuf,
    python: PathBuf,
    wheels: PathBuf,
    lock: PathBuf,
    uid: String,
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::var_os("RUSTWARD_TEST_FIXTURE_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let root = tempfile::Builder::new()
            .prefix(".runtime-fixture-python-")
            .tempdir_in(base)
            .unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let catalog = root.path().join("python environments");
        let wheels = root.path().join("wheels");
        let lock = root.path().join("requirements.txt");
        for directory in [&catalog, &wheels] {
            fs::create_dir(directory).unwrap();
            fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let python = std::env::var_os("RUSTWARD_TEST_PYTHON")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/usr/bin/python3"));
        let uid = (rustix::process::geteuid().as_raw() + 1).to_string();
        for version in ["1.0", "2.0"] {
            success(
                Command::new(&python)
                    .args(["-I", "-c", WHEEL])
                    .arg(&wheels)
                    .arg(version)
                    .output()
                    .unwrap(),
            );
        }
        Self {
            _root: root,
            catalog,
            python,
            wheels,
            lock,
            uid,
        }
    }

    fn command(&self, action: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rustward"));
        command
            .args(["python-environment", action])
            .arg(&self.catalog)
            .args([&self.uid, "shared-tools"])
            .env("PIP_REQUIREMENT", "/synthetic/missing")
            .env("SYNTHETIC_CREDENTIAL", "private");
        command
    }

    fn set_lock(&self, version: &str, valid: bool) {
        let data = fs::read(
            self.wheels
                .join(format!("sample_tool-{version}-py3-none-any.whl")),
        )
        .unwrap();
        let hash = if valid {
            hex::encode(Sha256::digest(data))
        } else {
            "0".repeat(64)
        };
        fs::write(
            &self.lock,
            format!("# Synthetic wheel\nsample-tool=={version} \\\n  --hash=sha256:{hash}  # from the local fixture\n"),
        )
        .unwrap();
    }

    fn prepare(&self) -> Output {
        self.command("prepare")
            .arg("a".repeat(64))
            .args([&self.python, &self.lock, &self.wheels])
            .output()
            .unwrap()
    }

    fn inspect(&self) -> serde_json::Value {
        serde_json::from_str(&success(self.command("inspect").output().unwrap())).unwrap()
    }

    fn path(&self, version: &str) -> PathBuf {
        self.catalog.join("shared-tools").join(version)
    }

    fn launch(&self, version: &str) -> String {
        let path = self.path(version);
        success(
            Command::new(env!("CARGO_BIN_EXE_rustward-exec"))
                .arg("--python-environment")
                .arg(&path)
                .arg("/synthetic/runtime")
                .arg(self._root.path())
                .arg(path.join("bin/sample-tool"))
                .args(["two words", "$HOME;*", ""])
                .env("SYNTHETIC_CREDENTIAL", "private")
                .output()
                .unwrap(),
        )
    }

    fn activate(&self, version: &str) -> Output {
        self.command("activate").arg(version).output().unwrap()
    }
}

#[test]
fn publishes_hash_checked_wheels_at_stable_paths_and_rolls_back() {
    let fixture = Fixture::new();
    fixture.set_lock("1.0", true);
    let first = success(fixture.prepare()).trim().to_owned();
    assert_eq!(fixture.inspect()["active"], serde_json::Value::Null);
    assert_eq!(fixture.inspect()["versions"], serde_json::json!([first]));
    success(fixture.activate(&first));
    assert_eq!(fixture.launch(&first), "1.0|two words|$HOME;*|\n");

    let partial = "b".repeat(64);
    fs::create_dir(fixture.path(&partial)).unwrap();
    assert!(!fixture.activate(&partial).status.success());
    fixture.set_lock("2.0", false);
    let failure = fixture.prepare();
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("DO NOT MATCH THE HASHES"));
    assert_eq!(fixture.inspect()["active"], first);
    assert_eq!(fixture.inspect()["versions"], serde_json::json!([first]));

    for invalid in [
        "--index-url https://invalid.example/simple",
        "sample-tool @ https://invalid.example/sample.whl",
        "-r other-requirements.txt",
        "sample-tool>=2.0",
        "sample-tool==2.0",
    ] {
        fs::write(&fixture.lock, invalid).unwrap();
        assert!(!fixture.prepare().status.success(), "{invalid}");
    }
    fixture.set_lock("2.0", true);
    let second = success(fixture.prepare()).trim().to_owned();
    assert_ne!(first, second);
    assert_eq!(fixture.inspect()["active"], first);
    success(fixture.activate(&second));
    assert_eq!(fixture.inspect()["active"], second);
    assert_eq!(fixture.launch(&second), "2.0|two words|$HOME;*|\n");
    assert_eq!(fixture.launch(&first), "1.0|two words|$HOME;*|\n");

    success(fixture.activate(&first));
    assert_eq!(fixture.inspect()["active"], first);
    assert_eq!(fixture.launch(&first), "1.0|two words|$HOME;*|\n");

    fs::write(
        fixture.path(&second).join(Path::new("bin/sample-tool")),
        b"changed",
    )
    .unwrap();
    assert!(!fixture.activate(&second).status.success());
    assert_eq!(fixture.inspect()["active"], first);
}
