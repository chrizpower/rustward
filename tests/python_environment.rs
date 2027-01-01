#![cfg(target_os = "linux")]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Barrier,
    thread,
};

const WHEEL: &str = include_str!("../acceptance/python_wheel.py");

fn python_environment(action: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rustward"));
    command.args(["python-environment", action]);
    command
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

struct Fixture {
    root: tempfile::TempDir,
    catalog: PathBuf,
    python: PathBuf,
    wheels: PathBuf,
    lock: PathBuf,
    host: String,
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
            root,
            catalog,
            python,
            wheels,
            lock,
            host: "a".repeat(64),
            uid,
        }
    }

    fn command(&self, action: &str) -> Command {
        let mut command = python_environment(action);
        command
            .arg(&self.catalog)
            .args([&self.uid, "shared-tools"])
            .env("PIP_REQUIREMENT", "/synthetic/missing")
            .env("SYNTHETIC_CREDENTIAL", "private");
        command
    }

    fn set_host(&mut self, extra: &[&Path]) {
        let source = success(
            python_environment("host-manifest")
                .arg(&self.python)
                .args(extra)
                .output()
                .unwrap(),
        );
        let path = self.root.path().join("host.toml");
        fs::write(&path, source).unwrap();
        self.host = success(python_environment("host-id").arg(path).output().unwrap())
            .trim()
            .to_owned();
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

    fn provision(&self, action: &str) -> Output {
        self.command(action)
            .arg(&self.host)
            .args([&self.python, &self.lock, &self.wheels])
            .output()
            .unwrap()
    }

    fn prepare(&self) -> Output {
        self.provision("prepare")
    }

    fn ensure(&self) -> Value {
        serde_json::from_str(&success(self.provision("ensure"))).unwrap()
    }

    fn ensure_new_version(&self) -> String {
        let result = self.ensure();
        let version = result["version"].as_str().unwrap();
        assert_eq!(
            result,
            json!({"version": version, "changed": true, "created": true})
        );
        assert_eq!(self.inspect()["active"], version);
        version.to_owned()
    }

    fn check_rejection(&self, active: &str) -> String {
        let pointer = self.path("active");
        let before = snapshot(&pointer);
        let failure = self.provision("ensure");
        assert!(!failure.status.success(), "{failure:?}");
        assert!(failure.stdout.is_empty());
        assert_eq!(fs::read_to_string(&pointer).unwrap(), active);
        assert_eq!(snapshot(&pointer), before);
        String::from_utf8(failure.stderr).unwrap()
    }

    fn inspect(&self) -> Value {
        serde_json::from_str(&success(self.command("inspect").output().unwrap())).unwrap()
    }

    fn check_versions(&self, active: &str, retained: &str) {
        assert_ne!(active, retained);
        let mut versions = [active, retained];
        versions.sort();
        let catalog = self.inspect();
        assert_eq!(catalog["active"], active);
        assert_eq!(catalog["versions"], json!(versions));
    }

    fn path(&self, version: &str) -> PathBuf {
        self.catalog.join("shared-tools").join(version)
    }

    fn program(&self, version: &str, executable: &str) -> Command {
        let path = self.path(version);
        let mut command = Command::new(env!("CARGO_BIN_EXE_rustward-exec"));
        command
            .arg("--python-environment")
            .arg(&path)
            .arg("/synthetic/runtime")
            .arg(self.root.path())
            .arg(path.join("bin").join(executable))
            .env("SYNTHETIC_CREDENTIAL", "private");
        command
    }

    fn launch(&self, version: &str) -> String {
        success(
            self.program(version, "sample-tool")
                .args(["two words", "$HOME;*", ""])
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
    assert_eq!(fixture.inspect()["active"], Value::Null);
    assert_eq!(fixture.inspect()["versions"], json!([first]));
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
    assert_eq!(fixture.inspect()["versions"], json!([first]));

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

fn snapshot(path: &Path) -> BTreeMap<PathBuf, (u64, i64, i64)> {
    let metadata = fs::symlink_metadata(path).unwrap();
    let identity = (metadata.ino(), metadata.ctime(), metadata.ctime_nsec());
    let mut entries = BTreeMap::from([(path.to_owned(), identity)]);
    if metadata.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            entries.extend(snapshot(&entry.unwrap().path()));
        }
    }
    entries
}

#[test]
fn ensure_preserves_the_catalog_on_repeat_and_reuses_a_retained_version() {
    let fixture = Fixture::new();
    fixture.set_lock("1.0", true);
    let first = fixture.ensure_new_version();
    let before = snapshot(&fixture.catalog);
    let unchanged = json!({"version": first, "changed": false, "created": false});
    assert_eq!(fixture.ensure(), unchanged);
    assert_eq!(snapshot(&fixture.catalog), before);

    let lock = fs::read_to_string(&fixture.lock).unwrap();
    fs::write(&fixture.lock, lock.replace("\\\n", " ")).unwrap();
    assert_eq!(fixture.ensure(), unchanged);
    assert_eq!(snapshot(&fixture.catalog), before);

    fixture.set_lock("2.0", true);
    let second = fixture.ensure_new_version();
    fixture.check_versions(&second, &first);

    let mut running = fixture
        .program(&second, "python")
        .args([
            "-B",
            "-c",
            "input('>'); import sample_tool; print(sample_tool.VERSION)",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut prompt = [0];
    running
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut prompt)
        .unwrap();
    assert_eq!(prompt, *b">");
    fixture.set_lock("1.0", true);
    assert_eq!(
        fixture.ensure(),
        json!({"version": first, "changed": true, "created": false})
    );
    fixture.check_versions(&first, &second);
    running.stdin.take().unwrap().write_all(b"\n").unwrap();
    assert_eq!(success(running.wait_with_output().unwrap()), "2.0\n");
    assert_eq!(fixture.launch(&first), "1.0|two words|$HOME;*|\n");
    assert_eq!(fixture.launch(&second), "2.0|two words|$HOME;*|\n");

    fs::write(fixture.path(&second).join("bin/sample-tool"), b"changed").unwrap();
    fixture.set_lock("2.0", true);
    fixture.check_rejection(&first);
}

#[test]
fn ensure_reuses_a_manual_preparation_until_the_host_manifest_changes() {
    let mut fixture = Fixture::new();
    fixture.set_lock("1.0", true);
    fixture.set_host(&[]);
    let first = success(fixture.prepare()).trim().to_owned();
    assert_eq!(
        fixture.ensure(),
        json!({"version": first, "changed": true, "created": false})
    );
    assert_eq!(fixture.inspect()["active"], first);

    let extra = fixture.root.path().join("report-template");
    fs::write(&extra, "synthetic report").unwrap();
    fixture.set_host(&[&extra]);
    let second = fixture.ensure_new_version();
    fixture.check_versions(&second, &first);
    let source = fs::read_to_string(fixture.path(&second).join("runtime.toml")).unwrap();
    let manifest: toml::Table = toml::from_str(&source).unwrap();
    assert_eq!(manifest["host"].as_str(), Some(fixture.host.as_str()));
}

#[test]
fn ensure_detects_a_new_interpreter_at_the_same_path() {
    let mut fixture = Fixture::new();
    fixture.set_lock("1.0", true);
    let mut interpreter = fs::read(&fixture.python).unwrap();
    fixture.python = fixture.root.path().join("python3");
    interpreter.push(0);
    fs::write(&fixture.python, &interpreter).unwrap();
    fs::set_permissions(&fixture.python, fs::Permissions::from_mode(0o755)).unwrap();
    let first = fixture.ensure_new_version();

    *interpreter.last_mut().unwrap() = 1;
    fs::write(&fixture.python, interpreter).unwrap();
    let second = fixture.ensure_new_version();
    fixture.check_versions(&second, &first);
}

#[test]
fn concurrent_ensure_calls_prepare_only_one_version() {
    let fixture = Fixture::new();
    fixture.set_lock("1.0", true);
    let start = Barrier::new(2);
    let mut results = thread::scope(|scope| {
        let calls = [(); 2].map(|_| {
            scope.spawn(|| {
                start.wait();
                fixture.ensure()
            })
        });
        calls.map(|call| call.join().unwrap())
    });
    results.sort_by_key(|result| result["created"].as_bool().unwrap());
    let version = results[1]["version"].as_str().unwrap();
    assert_eq!(
        results[0],
        json!({"version": version, "changed": false, "created": false})
    );
    assert_eq!(
        results[1],
        json!({"version": version, "changed": true, "created": true})
    );
    let catalog = fixture.inspect();
    assert_eq!(catalog["active"], version);
    assert_eq!(catalog["versions"], json!([version]));
    assert_eq!(fixture.launch(version), "1.0|two words|$HOME;*|\n");
}

#[test]
fn ensure_rejects_a_wrong_wheel_hash_and_an_altered_active_version() {
    let fixture = Fixture::new();
    fixture.set_lock("1.0", true);
    let active = fixture.ensure_new_version();
    fixture.set_lock("1.0", false);
    assert!(
        fixture
            .check_rejection(&active)
            .contains("DO NOT MATCH THE HASHES")
    );
    assert_eq!(fixture.inspect()["versions"], json!([active]));

    fixture.set_lock("1.0", true);
    let inputs = fixture.path(&active).join(".rustward-python-inputs");
    let saved = fixture.root.path().join("inputs");
    fs::rename(&inputs, &saved).unwrap();
    fixture.check_rejection(&active);
    fs::rename(&saved, &inputs).unwrap();
    assert_eq!(
        fixture.ensure(),
        json!({"version": active, "changed": false, "created": false})
    );

    fs::write(fixture.path(&active).join("bin/sample-tool"), b"changed").unwrap();
    fixture.check_rejection(&active);
}

#[test]
fn a_version_without_recorded_inputs_remains_available_for_manual_rollback() {
    let fixture = Fixture::new();
    fixture.set_lock("1.0", true);
    let legacy = success(fixture.prepare()).trim().to_owned();
    let path = fixture.path(&legacy);
    let manifest = path.join("runtime.toml");
    let mut content: toml::Table = toml::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    let inputs = ".rustward-python-inputs";
    fs::remove_file(path.join(inputs)).unwrap();
    content["files"]
        .as_table_mut()
        .unwrap()
        .remove(inputs)
        .unwrap();
    let source = toml::to_string(&content).unwrap();
    fs::write(manifest, &source).unwrap();
    fs::write(
        fixture.path(&format!("ready-{legacy}")),
        rustward::runtime::manifest_id(&source).unwrap(),
    )
    .unwrap();

    success(fixture.activate(&legacy));
    let current = fixture.ensure_new_version();
    fixture.check_versions(&current, &legacy);
    success(fixture.activate(&legacy));
    assert_eq!(fixture.launch(&legacy), "1.0|two words|$HOME;*|\n");
}
