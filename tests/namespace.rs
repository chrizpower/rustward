#![cfg(target_os = "linux")]

use std::{fs, process::Command};

#[test]
fn production_launcher_uses_the_workload_namespace_and_cleans_private_files() {
    let scratch = tempfile::tempdir().unwrap();
    let host = "version=2\n[files]\n";
    let host_id = rustward::runtime::host::manifest_id(host).unwrap();
    use sha2::{Digest, Sha256};
    let sample = hex::encode(Sha256::digest(b"sample"));
    let runtime = format!("version=1\nhost='{host_id}'\n[files.sample]\nsha256='{sample}'\n");
    let runtime_id = rustward::runtime::manifest_id(&runtime).unwrap();
    fs::write(scratch.path().join("host.toml"), host).unwrap();
    fs::write(scratch.path().join("runtime.toml"), runtime).unwrap();
    let result = Command::new("python3")
        .args(["-I", "-B", "tests/namespace.py"])
        .arg(scratch.path())
        .arg(env!("CARGO_BIN_EXE_rustward"))
        .args([host_id, runtime_id])
        .status()
        .unwrap();
    assert!(result.success());
}
