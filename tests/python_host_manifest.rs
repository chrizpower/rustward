#![cfg(target_os = "linux")]

#[path = "runtime/common.rs"]
mod common;

use common::{RuntimeFixture, mode};
use rustward::runtime::{Error, Limits, host};
use std::{
    fs,
    io::Write,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn python() -> PathBuf {
    std::env::var_os("RUSTWARD_TEST_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/bin/python3"))
}

fn command(action: &str, path: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rustward"));
    command.args(["python-environment", action]).arg(path);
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

fn publish(catalog: &host::Catalog, source: &str) -> String {
    let reviewed = catalog.path().join("reviewed.toml");
    fs::write(&reviewed, format!("# Reviewed dependencies\n{source}")).unwrap();
    mode(&reviewed, 0o644);
    let id = success(command("host-id", &reviewed).output().unwrap());
    let id = id.trim();
    assert_eq!(id, host::manifest_id(source).unwrap());
    fs::rename(&reviewed, catalog.path().join(format!("{id}.toml"))).unwrap();
    catalog.verify_native(id).unwrap();
    id.to_owned()
}

#[test]
fn repeated_generation_pins_python_and_workload_dependencies() {
    let fixture = RuntimeFixture::new();
    let root = fixture.outer.path();
    let interpreter = root.join("cpython");
    fs::copy(python(), &interpreter).unwrap();
    mode(&interpreter, 0o755);
    let alias = root.join("python3");
    symlink("cpython", &alias).unwrap();
    let helper = root.join("report tool");
    fs::write(&helper, "#!/usr/bin/env sh\nprintf 'report'\n").unwrap();
    mode(&helper, 0o755);

    let workload = Command::new(&alias)
        .args([
            "-I",
            "-B",
            "-c",
            "import subprocess, sys; subprocess.run([sys.argv[1]], check=True)",
        ])
        .arg(&helper)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert_eq!(success(workload), "report");

    let mut generate = command("host-manifest", &alias);
    generate.arg(&helper);
    let output = generate.output().unwrap();
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("imports") && diagnostic.contains("subprocesses"),
        "{diagnostic}"
    );
    let source = success(output);
    assert!(source == success(generate.output().unwrap()));
    let manifest: toml::Table = toml::from_str(&source).unwrap();
    assert_eq!(manifest["version"].as_integer(), Some(2));
    assert_eq!(
        manifest["links"][alias.to_str().unwrap()].as_str(),
        Some("cpython")
    );
    let files = manifest["files"].as_table().unwrap();
    for path in [
        &interpreter,
        &helper,
        Path::new("/usr/bin/env"),
        Path::new("/bin/sh"),
    ] {
        let path = path.canonicalize().unwrap();
        assert_eq!(
            files[path.to_str().unwrap()]["executable"].as_bool(),
            Some(true),
            "{path:?}"
        );
    }
    assert!(files.keys().any(|path| path.ends_with("/json/__init__.py")));
    assert!(files.keys().any(|path| path.ends_with("/libc.so.6")));
    let catalog = host::Catalog::open(root, fixture.policy, Limits::default()).unwrap();
    let id = publish(&catalog, &source);

    fs::OpenOptions::new()
        .append(true)
        .open(&interpreter)
        .unwrap()
        .write_all(b"update")
        .unwrap();
    assert_eq!(catalog.verify_native(&id), Err(Error::Changed));
    let updated = success(generate.output().unwrap());
    let next: toml::Table = toml::from_str(&updated).unwrap();
    let key = interpreter.to_str().unwrap();
    assert_ne!(files[key]["sha256"], next["files"][key]["sha256"]);
    assert_ne!(id, publish(&catalog, &updated));
}

#[test]
fn missing_script_launcher_reports_its_path_without_a_partial_manifest() {
    let fixture = RuntimeFixture::new();
    let script = fixture.outer.path().join("report");
    fs::write(&script, "#!/synthetic/absent-launcher\n").unwrap();
    mode(&script, 0o755);
    let output = command("host-manifest", &python())
        .arg(script)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("/synthetic/absent-launcher"),
        "{diagnostic}"
    );
}

#[test]
fn invalid_reviewed_manifest_has_no_host_id() {
    let fixture = RuntimeFixture::new();
    let path = fixture.outer.path().join("invalid.toml");
    fs::write(&path, "version = 2\n[files]\nunknown = true\n").unwrap();
    let output = command("host-id", &path).output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn a_script_cannot_launch_itself() {
    let fixture = RuntimeFixture::new();
    let script = fixture.outer.path().join("loop");
    fs::write(&script, format!("#!{}\n", script.display())).unwrap();
    mode(&script, 0o755);
    let output = command("host-manifest", &python())
        .arg(script)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("launcher cycle"));
}

#[test]
fn rejects_a_missing_elf_loader_and_accepts_a_static_program() {
    let fixture = RuntimeFixture::new();
    let root = fixture.outer.path();
    let source = root.join("tool.c");
    let tool = root.join("tool");
    fs::write(&source, "int main(void) { return 0; }\n").unwrap();
    let build = |flags: &[&str]| {
        success(
            Command::new("cc")
                .args(flags)
                .arg(&source)
                .arg("-o")
                .arg(&tool)
                .output()
                .unwrap(),
        );
    };
    let mut generate = command("host-manifest", &python());
    generate.arg(&tool);
    build(&["-Wl,--dynamic-linker=/synthetic/absent-loader"]);
    let output = generate.output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("/synthetic/absent-loader"));
    build(&["-static", "-nostdlib", "-Wl,-e,main"]);
    let manifest: toml::Table = toml::from_str(&success(generate.output().unwrap())).unwrap();
    assert_eq!(
        manifest["files"][tool.to_str().unwrap()]["executable"].as_bool(),
        Some(true)
    );
}
