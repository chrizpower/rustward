#![cfg(target_os = "linux")]
use rusqlite::Connection;
use rustward::admission::Store;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn run(root: &Path, action: &str, success: bool) -> serde_json::Value {
    let result = Command::new(env!("CARGO_BIN_EXE_rustward"))
        .current_dir(root)
        .args(["state", action, "rustward.toml"])
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{action} {result:?}");
    if result.stdout.is_empty() {
        return serde_json::Value::Null;
    }
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn inspection_refuses_first_use_and_drift_without_side_effects() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["state", "tasks", "schedules"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let state = root.join("state");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        root.join("rustward.toml"),
        "version=2\n[storage]\nstate_directory='state'\nautomatic_upgrade=false\n",
    )
    .unwrap();
    let marker = state.join("new-installation");
    fs::write(&marker, format!("{}\n", state.display())).unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
    for action in ["status", "verify", "upgrade"] {
        run(root, action, false);
        assert!(marker.is_file());
        assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    }
    fs::remove_file(marker).unwrap();
    let path = state.join("state.db");
    drop(Store::initialize(&path).unwrap());
    let snapshot = || {
        (
            fs::read(&path).unwrap(),
            fs::metadata(&path).unwrap().modified().unwrap(),
        )
    };
    let before = snapshot();
    let status = run(root, "status", true);
    assert_eq!(status["pending"], serde_json::json!([]));
    assert_eq!(status["automatic_upgrade"], false);
    assert_eq!(status["upgrade_ready"], true);
    assert_eq!(run(root, "verify", true)["verified"], true);
    assert_eq!(
        run(root, "upgrade", true)["completed"],
        serde_json::json!([])
    );
    assert_eq!(before, snapshot());
    assert_eq!(fs::read_dir(state.join("maintenance")).unwrap().count(), 1);
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE schema_history SET checksum=zeroblob(32)", [])
        .unwrap();
    drop(db);
    for wal in [false, true] {
        if wal {
            Connection::open(&path)
                .unwrap()
                .execute_batch("PRAGMA journal_mode=WAL;")
                .unwrap();
        }
        let before = snapshot();
        let status = run(root, "status", false);
        assert_eq!(status["upgrade_ready"], false);
        assert!(
            status["blocker"]
                .as_str()
                .unwrap()
                .contains("UnsupportedSchema")
        );
        run(root, "verify", false);
        run(root, "upgrade", false);
        assert_eq!(before, snapshot());
        for file in ["state.db-journal", "state.db-wal", "state.db-shm"] {
            assert!(!state.join(file).exists());
        }
    }
}
