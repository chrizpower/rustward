#![cfg(target_os = "linux")]

use rusqlite::Connection;
use rustward::{
    admission::{Admission, Error, Store},
    config,
    dispatch::{Claim, Limits, Session},
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn state(root: &Path, args: &[&str], success: bool) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_rustward"))
        .current_dir(root)
        .arg("state")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{args:?} {output:?}");
    output
}

fn directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

#[test]
fn cli_preserves_admissions_and_enforces_restore_review() {
    let temp = directory();
    let root = temp.path();
    for name in ["live", "tasks", "schedules"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        root.join("rustward.toml"),
        "version=2\n[storage]\nstate_directory='live'\n",
    )
    .unwrap();
    fs::write(
        root.join("tasks/report.toml"),
        include_str!("../examples/tasks/synthetic-report.toml"),
    )
    .unwrap();
    let config = config::load(root.join("rustward.toml")).unwrap();
    let db = root.join("live/state.db");
    let mut store = Store::initialize(&db).unwrap();
    let submit = |store: &mut Store, key: &str| {
        store.admit(
            key,
            &config,
            "report",
            &BTreeMap::from([("name".into(), "synthetic".into())]),
            "runtime",
        )
    };
    let key = store.issue_key().unwrap();
    let unused = store.issue_key().unwrap();
    let Admission::Admitted { run_id } = submit(&mut store, &key).unwrap() else {
        panic!()
    };
    let other = store.issue_key().unwrap();
    let Admission::Admitted { run_id: cancelled } = submit(&mut store, &other).unwrap() else {
        panic!()
    };
    store.cancel_queued(&cancelled).unwrap();
    drop(store);
    state(root, &["backup", "rustward.toml", "live/backup"], false);
    state(root, &["backup", "rustward.toml", "archive"], true);
    let archived = root.join("archive/state.db");
    let saved = fs::read(&archived).unwrap();
    let result = state(root, &["runtime-references", "archive/state.db"], true);
    assert_eq!(
        serde_json::from_slice::<Vec<String>>(&result.stdout).unwrap(),
        ["runtime"]
    );
    state(root, &["repository-references", "archive/state.db"], true);
    assert_eq!(fs::read(&archived).unwrap(), saved);
    state(root, &["restore", "archive", "copy"], true);
    let manifest = root.join("archive/manifest.json");
    let original = fs::read(&manifest).unwrap();
    let mut changed: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let files = changed["files"].as_array_mut().unwrap();
    let mut conflicting = files[0].clone();
    conflicting[1]["digest"] = serde_json::json!("0".repeat(64));
    files.push(conflicting);
    fs::write(&manifest, serde_json::to_vec(&changed).unwrap()).unwrap();
    state(root, &["runtime-references", "archive/state.db"], false);
    state(root, &["restore", "archive", "ambiguous"], false);
    assert!(!root.join("ambiguous").exists());
    fs::write(&manifest, original).unwrap();
    fs::write(&archived, []).unwrap();
    state(root, &["runtime-references", "archive/state.db"], false);
    let restored = root.join("copy/state.db");
    assert_eq!(
        Session::open(&restored, Limits::default()).err(),
        Some(Error::Closed)
    );
    let reviews = state(root, &["reviews", "copy"], true);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&reviews.stdout).unwrap()[0]["run_id"],
        run_id
    );
    state(root, &["release", "copy"], false);
    state(
        root,
        &["decide", "copy", &run_id, "keep", "Checked synthetic state"],
        true,
    );
    state(root, &["release", "copy"], true);
    for action in ["runtime-references", "repository-references"] {
        state(root, &[action, "copy/state.db"], true);
    }
    let mut session = Session::open(&restored, Limits::default()).unwrap();
    assert!(matches!(session.claim_next().unwrap(), Claim::Blocked(_)));
    let mut store = Store::open(&restored).unwrap();
    assert_eq!(
        submit(&mut store, &key),
        Ok(Admission::AlreadyAdmitted { run_id })
    );
    assert_eq!(submit(&mut store, &unused), Err(Error::InvalidKey));
    drop(session);
    drop(store);
    if let Some(base) = std::env::var_os("RUSTWARD_BASE_EXECUTABLE") {
        let legacy = root.join("legacy");
        fs::create_dir(&legacy).unwrap();
        fs::set_permissions(&legacy, fs::Permissions::from_mode(0o700)).unwrap();
        let copy = legacy.join("state.db");
        fs::copy(&restored, &copy).unwrap();
        let before = fs::read(&copy).unwrap();
        let refusal = Command::new(&base)
            .args(["state", "reviews"])
            .arg(&legacy)
            .output()
            .unwrap();
        assert!(!refusal.status.success());
        assert!(
            String::from_utf8_lossy(&refusal.stderr).contains("UnsupportedSchema"),
            "{refusal:?}"
        );
        assert_eq!(fs::read(&copy).unwrap(), before);
        fs::write(&copy, []).unwrap();
        let created = Command::new(base)
            .args(["state", "reviews"])
            .arg(&legacy)
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");
        assert_eq!(
            Connection::open(&copy)
                .unwrap()
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            14
        );
        fs::copy(copy, &restored).unwrap();
        let before = fs::read(&restored).unwrap();
        let refusal = state(root, &["reviews", "copy"], false);
        assert!(
            String::from_utf8_lossy(&refusal.stderr).contains("UnsupportedSchema"),
            "{refusal:?}"
        );
        assert_eq!(fs::read(&restored).unwrap(), before);
        println!(
            "Both executables rejected the other format and left the database bytes unchanged."
        );
    }
}

#[test]
fn ordinary_opens_reject_incompatible_or_incomplete_state_without_repair() {
    for change in [
        "PRAGMA user_version=14",
        "PRAGMA user_version=0x52570001",
        "PRAGMA application_id=0",
        "DROP TRIGGER launch_evidence_update",
        "CREATE TABLE foreign_object(x)",
        "DELETE FROM schema_history",
        "UPDATE schema_history SET checksum=zeroblob(32)",
        "INSERT INTO schema_history VALUES('extra',zeroblob(32))",
        "DELETE FROM restore_control",
        "UPDATE installation SET identity=zeroblob(32)",
        "DELETE FROM sqlite_sequence",
        "INSERT INTO sqlite_sequence VALUES('runs',1)",
        "UPDATE sqlite_sequence SET seq=-1",
    ] {
        let temp = directory();
        let db = temp.path().join("state.db");
        Store::initialize(&db).unwrap();
        Connection::open(&db)
            .unwrap()
            .execute_batch(change)
            .unwrap();
        let before = fs::read(&db).unwrap();
        assert!(Store::open(&db).is_err(), "{change}");
        assert_eq!(before, fs::read(db).unwrap());
    }
}

#[test]
fn cli_lists_saved_work_and_blocks_a_stored_keep_for_one_time_delivery() {
    for scope in ["task", "shared"] {
        check_review(scope);
    }
}

fn check_review(scope: &str) {
    use serde_json::{Value, json};

    let temp = directory();
    let root = temp.path();
    for name in ["live", "tasks", "schedules"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let service = root.join("rustward.toml");
    fs::write(&service, "version=2\n[storage]\nstate_directory='live'\n").unwrap();
    let source = root.join("live/state.db");
    let mut store = Store::initialize(&source).unwrap();
    let mut admit = |label: &str, delivery: Option<&str>| {
        let credential = delivery
            .map(|mode| {
                format!(
                    "\n[credential]\nname='private-reference'\nscope='{scope}'\ndelivery='{mode}'"
                )
            })
            .unwrap_or_default();
        fs::write(
            root.join("tasks/report.toml"),
            format!(
                "label='{label}'\nexecutable='/synthetic/run'\nworking_directory='/synthetic'\n\
            arguments=[{{literal='private-argument'}},{{input='name'}}]\n\
            inputs=[{{id='name',type='string',required=true}}]{credential}"
            ),
        )
        .unwrap();
        let config = config::load(&service).unwrap();
        let key = store.issue_key().unwrap();
        let Admission::Admitted { run_id } = store
            .admit(
                &key,
                &config,
                "report",
                &BTreeMap::from([("name".to_owned(), "private-input".into())]),
                "runtime",
            )
            .unwrap()
        else {
            panic!()
        };
        run_id
    };
    let active = admit("First report", None);
    let queued = admit("Daily report", None);
    let file = admit("File report", Some("file"));
    let stdin = admit("One-time report", Some("stdin"));
    drop(store);
    let mut session = Session::open(&source, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    assert!(matches!(session.claim_next(), Ok(Claim::Ready(_))));
    drop(session);
    drop(Session::open(&source, Limits::default()).unwrap());
    let dir = root.join("live/output").join(&active);
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let output = dir.join("stdout.log");
    fs::write(&output, b"private-output").unwrap();
    fs::set_permissions(&output, fs::Permissions::from_mode(0o600)).unwrap();
    state(root, &["backup", "rustward.toml", "archive"], true);
    fs::remove_file(root.join("tasks/report.toml")).unwrap();
    fs::remove_file(service).unwrap();
    state(root, &["restore", "archive", "copy"], true);
    let restored = root.join("copy/state.db");
    let db = Connection::open(&restored).unwrap();
    let reviews = || {
        let response = state(root, &["reviews", "copy"], true);
        assert!(response.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&response.stdout).contains("private-"));
        serde_json::from_slice::<Vec<Value>>(&response.stdout).unwrap()
    };
    let listed = reviews();
    assert_eq!(listed.len(), 4);
    for (id, label, phase, result, delivery, options) in [
        (
            &active,
            "First report",
            "cleaning_up",
            Some("interruption"),
            None,
            json!(["interrupt"]),
        ),
        (
            &queued,
            "Daily report",
            "queued",
            None,
            None,
            json!(["keep", "cancel"]),
        ),
        (
            &file,
            "File report",
            "queued",
            None,
            Some("file"),
            json!(["keep", "cancel"]),
        ),
        (
            &stdin,
            "One-time report",
            "queued",
            None,
            Some("stdin"),
            json!(["cancel"]),
        ),
    ] {
        assert!(listed.contains(&json!({
            "run_id": id, "task_id":"report", "task_label":label,
            "original_phase":phase,"original_result":result,
            "credential_scope":delivery.map(|_| scope),
            "credential_delivery":delivery,"applicable_decisions":options,
            "decision":null,"note":null,"reviewed_at_ms":null
        })));
    }
    for (id, action, reason) in [
        (&stdin, "keep", "One-time delivery"),
        (&active, "cancel", "Use interrupt"),
        (&file, "interrupt", "Use keep or cancel"),
    ] {
        let refusal = state(root, &["decide", "copy", id, action, "Checked"], false);
        let diagnostic = String::from_utf8_lossy(&refusal.stderr);
        assert!(diagnostic.contains(reason), "{diagnostic}");
        assert!(!diagnostic.contains("private-"));
    }
    for (id, action) in [(&active, "interrupt"), (&queued, "keep"), (&file, "cancel")] {
        state(
            root,
            &["decide", "copy", id, action, "Checked synthetic work"],
            true,
        );
    }
    let reviewed = reviews();
    let recorded = reviewed.iter().find(|v| v["run_id"] == active).unwrap();
    assert_eq!(recorded["decision"], "interrupt");
    assert_eq!(recorded["note"], "Checked synthetic work");
    assert_eq!(recorded["original_phase"], "cleaning_up");
    assert!(recorded["reviewed_at_ms"].is_u64());
    assert_eq!(recorded["applicable_decisions"], json!([]));

    assert_eq!(db.execute(
        "UPDATE restore_reviews SET decision='keep',note='Checked',reviewed_at=1 WHERE run_id=?1",
        [&stdin],
    ).unwrap(),1);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    state(root, &["release", "copy"], false);
    let held:bool = db.query_row(
        "SELECT phase='review' AND closed AND paused FROM restore_control CROSS JOIN issuer CROSS JOIN dispatch_control",
        [],|row| row.get(0)
    ).unwrap();
    assert!(held);
    assert_eq!(
        Session::open(&restored, Limits::default()).err(),
        Some(Error::Closed)
    );
    assert_eq!(
        Store::open(&restored).unwrap().set_closed(false),
        Err(Error::Closed)
    );

    db.execute(
        "UPDATE restore_reviews SET decision=NULL,note=NULL,reviewed_at=NULL WHERE run_id=?1",
        [&stdin],
    )
    .unwrap();
    state(root, &["decide", "copy", &stdin, "cancel", "Checked"], true);
    state(root, &["release", "copy"], true);
    assert!(
        reviews()
            .iter()
            .all(|r| r["applicable_decisions"] == json!([]))
    );
}
