use super::*;
use crate::{
    admission::{Admission, Error, RunPhase, RunResult},
    dispatch::{Block, Claim, Limits, Session},
};
use rusqlite::{Connection, params};
use std::{collections::BTreeMap, os::unix::fs::PermissionsExt};

struct Fixture {
    root: tempfile::TempDir,
    config: config::Config,
}

impl Fixture {
    fn new() -> Self {
        let root = crate::installation::tests::private_directory();
        for name in ["tasks", "schedules", "state"] {
            fs::create_dir(root.path().join(name)).unwrap();
        }
        fs::set_permissions(root.path().join("state"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            root.path().join("tasks/report.toml"),
            include_str!("../../../examples/tasks/synthetic-report.toml"),
        )
        .unwrap();
        let path = root.path().join("rustward.toml");
        fs::write(&path, "version=2\n[storage]\nstate_directory='state'\n").unwrap();
        let config = config::load(path).unwrap();
        Store::initialize(config.service().storage.state_database()).unwrap();
        Self { root, config }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn submit(&self, store: &mut Store, key: &str) -> Result<Admission, Error> {
        store.admit(
            key,
            &self.config,
            "report",
            &BTreeMap::from([("name".into(), "sample".into())]),
            "synthetic-runtime",
        )
    }

    fn queue(&self, store: &mut Store) -> (String, String) {
        let key = store.issue_key().unwrap();
        let Ok(Admission::Admitted { run_id }) = self.submit(store, &key) else {
            panic!("admission failed");
        };
        (key, run_id)
    }

    fn output_file(&self, id: &str) -> PathBuf {
        let path = self.config.service().storage.log_directory().join(id);
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let file = path.join("stdout.log");
        fs::write(&file, b"synthetic output\n").unwrap();
        files::set_private_file(&file).unwrap();
        file
    }
}

fn run(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    command(args.iter().map(|arg| arg.to_os_string()))
}

mod cleanup;
mod reclamation;
mod restore_review;
mod upgrade;

#[test]
fn retention_retries_partial_output_removal_and_keeps_protected_history() {
    let fixture = Fixture::new();
    let path = fixture.config.service().storage.state_database();
    let mut store = Store::open(&path).unwrap();
    let (old_key, old) = fixture.queue(&mut store);
    let (retry_key, retry) = fixture.queue(&mut store);
    let (_, unknown) = fixture.queue(&mut store);
    let (_, future) = fixture.queue(&mut store);
    let (_, queued) = fixture.queue(&mut store);
    let (_, protected) = fixture.queue(&mut store);
    let (_, active) = fixture.queue(&mut store);
    for id in [&unknown, &future] {
        store.cancel_queued(id).unwrap();
    }
    let db = Connection::open(&path).unwrap();
    for id in [&old, &retry] {
        db.execute(
            "UPDATE runs SET phase='completed', dispatched=1, result='success' WHERE run_id=?1",
            [id],
        )
        .unwrap();
        db.execute("INSERT INTO launches(run_id,start_state,cleanup_confirmed,log_bytes) VALUES(?1,'accepted',1,17)",[id]).unwrap();
    }
    db.execute("UPDATE runs SET completed_at=CASE run_id WHEN ?1 THEN 10 WHEN ?2 THEN 11 WHEN ?3 THEN NULL ELSE 100 END WHERE phase='completed'",
        params![old, retry, unknown]).unwrap();
    db.execute("UPDATE runs SET phase='completed',dispatched=1,result='interruption',completed_at=5 WHERE run_id=?1", [&protected]).unwrap();
    db.execute(
        "UPDATE runs SET phase='running',dispatched=1 WHERE run_id=?1",
        [&active],
    )
    .unwrap();
    db.execute("INSERT INTO launches (run_id,start_state,cleanup_confirmed,review_required,log_bytes) VALUES (?1,'accepted',1,1,17),(?2,'accepted',0,0,17)",
        params![protected,active]).unwrap();
    let old_output = fixture.output_file(&old);
    let retry_output = fixture.output_file(&retry);
    let protected_output = fixture.output_file(&protected);
    let output_root = WorkRoot::open(fixture.config.service().storage.log_directory()).unwrap();
    let root = output_root.checked_directory().unwrap();
    assert_eq!(
        store.expire(11, |id| {
            if id.as_str() == retry {
                return Err(Error::Storage);
            }
            crate::capture::remove_output(root, id).map_err(|_| Error::Storage)
        }),
        Err(Error::Storage)
    );
    assert!(!old_output.exists());
    assert!(retry_output.exists());
    let mut store = Store::open(&path).unwrap();
    assert!(store.run_state(&old).unwrap().is_some());
    assert_eq!(
        store.expire(11, |id| crate::capture::remove_output(root, id)
            .map_err(|_| Error::Storage)),
        Ok(2)
    );
    assert!(!retry_output.exists());
    assert!(protected_output.exists());
    assert_eq!(
        fixture.submit(&mut store, &old_key),
        Ok(Admission::HistoryRemoved { run_id: old })
    );
    assert_eq!(
        fixture.submit(&mut store, &retry_key),
        Ok(Admission::HistoryRemoved { run_id: retry })
    );
    for id in [unknown, future, queued, protected, active] {
        assert!(store.run_state(&id).unwrap().is_some());
    }
    for _ in 0..33 {
        let (_, id) = fixture.queue(&mut store);
        store.cancel_queued(&id).unwrap();
    }
    assert_eq!(store.expire(i64::MAX, |_| Ok(())), Ok(32));
    assert_eq!(store.expire(i64::MAX, |_| Ok(())), Ok(2));
    assert_eq!(store.expire(i64::MAX, |_| Ok(())), Ok(0));
}

#[test]
fn backup_rejects_unsafe_files_and_invalid_manifest() {
    let fixture = Fixture::new();
    let mut store = Store::open(fixture.config.service().storage.state_database()).unwrap();
    let (_, id) = fixture.queue(&mut store);
    let mut dispatch = Session::open(
        fixture.config.service().storage.state_database(),
        Limits::default(),
    )
    .unwrap();
    dispatch.set_paused(false).unwrap();
    assert!(matches!(dispatch.claim_next(), Ok(Claim::Ready(_))));
    drop(dispatch);
    let output_file = fixture.output_file(&id);
    let archive = fixture.path("backup");
    let config = fixture.path("rustward.toml");
    let bad = output_file.with_file_name("unexpected");
    fs::write(&bad, b"extra").unwrap();
    assert!(backup(&config, &archive).is_err());
    fs::remove_file(bad).unwrap();
    fs::set_permissions(&output_file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(backup(&config, &archive).is_err());
    files::set_private_file(&output_file).unwrap();
    assert!(backup(&config, &fixture.path("state/recovery/backup")).is_err());
    backup(&config, &archive).unwrap();
    assert!(restore(&archive, &archive.join("nested")).is_err());
    let manifest = archive.join(MANIFEST);
    let mut contents: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    contents["format"] = serde_json::json!(2);
    fs::write(&manifest, serde_json::to_vec(&contents).unwrap()).unwrap();
    assert!(
        restore(&archive, &fixture.path("invalid"))
            .unwrap_err()
            .contains("Unsupported backup format")
    );
    assert!(backup(&archive.join("missing.toml"), &fixture.path("invalid")).is_err());
    fs::write(archive.join(MANIFEST), b"invalid").unwrap();
    assert!(restore(&archive, &fixture.path("invalid")).is_err());
    assert!(!fixture.path("invalid").exists());
}

#[test]
fn backup_requires_protected_completed_output() {
    let fixture = Fixture::new();
    let database = fixture.config.service().storage.state_database();
    let mut store = Store::open(&database).unwrap();
    let (_, id) = fixture.queue(&mut store);
    let db = Connection::open(&database).unwrap();
    db.execute(
        "UPDATE runs SET phase='completed',dispatched=1,result='interruption',completed_at=1 WHERE run_id=?1",
        [&id],
    ).unwrap();
    db.execute(
        "INSERT INTO launches (run_id,start_state,cleanup_confirmed,review_required,log_bytes)
         VALUES (?1,'accepted',1,1,17)",
        [&id],
    )
    .unwrap();
    let archive = fixture.path("backup");
    let config = fixture.path("rustward.toml");
    assert!(
        backup(&config, &archive)
            .unwrap_err()
            .contains("retained output")
    );
    assert!(!archive.exists());
    fixture.output_file(&id);
    backup(&config, &archive).unwrap();
    let target = fixture.path("restored");
    restore(&archive, &target).unwrap();
    let mut store = Store::open(target.join(DATABASE)).unwrap();
    assert!(store.restore_reviews().unwrap().is_empty());
    assert_eq!(store.pending_reviews(None, 10).unwrap()[0].run_id, id);
    assert!(backup(&config, &target.join("missing/backup")).is_err());
    fs::write(
        &config,
        "version=2\n[storage]\nstate_directory='restored'\n",
    )
    .unwrap();
    assert!(
        backup(&config, &fixture.path("too-early"))
            .unwrap_err()
            .contains("Finish restore review")
    );
    run(&["release".as_ref(), target.as_os_str()]).unwrap();
    backup(&config, &fixture.path("second-backup")).unwrap();

    let review = store.review(&id).unwrap().unwrap();
    let request = crate::review::new_acknowledgement_id().unwrap();
    store
        .acknowledge(&request, &review, "Verified synthetic work")
        .unwrap();
    let output = WorkRoot::open(target.join("output")).unwrap();
    let root = output.checked_directory().unwrap();
    assert_eq!(
        store.expire(i64::MAX, |id| crate::capture::remove_output(root, id)
            .map_err(|_| Error::Storage)),
        Ok(1)
    );
    backup(&config, &fixture.path("expired")).unwrap();
    let db = Connection::open(target.join(DATABASE)).unwrap();
    let trigger: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name='definition_immutable'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.execute_batch("DROP TRIGGER definition_immutable")
        .unwrap();
    assert_eq!(db.execute("UPDATE task_revisions SET instructions=json_set(instructions,'$.value.executable','/different')",[]).unwrap(),1);
    db.execute_batch(&trigger).unwrap();
    let mut damaged = Store::open(target.join(DATABASE)).unwrap();
    assert_eq!(damaged.check_integrity(), Err(Error::Storage));
    assert!(backup(&config, &fixture.path("damaged")).is_err());
    assert!(!fixture.path("damaged").exists());
}

#[test]
fn service_applies_retention_and_closes_after_a_storage_failure() {
    use super::super::{Safety, Service};
    use crate::controller::tests::Fixture as ControllerFixture;
    let fixture = Fixture::new();
    let config = fixture.path("rustward.toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{settings}\n[retention]\ndays=0\n")).unwrap();
    let mut control = ControllerFixture::new();
    let telemetry = crate::telemetry::Telemetry::start(|_| Ok(())).unwrap();
    control.safety = Safety::observed(telemetry.clone());
    let mut store = Store::open_with_safety(&control.path, control.safety.clone()).unwrap();
    let (_, expired) = fixture.queue(&mut store);
    store.cancel_queued(&expired).unwrap();
    let mut service = Service::new(
        config::load(&config).unwrap(),
        "synthetic-runtime".to_owned(),
        store,
        control.controller(Limits::default()),
        control.safety.clone(),
    )
    .unwrap();
    service.step().unwrap();
    assert!(service.store.run_state(&expired).unwrap().is_none());
    assert!(
        telemetry
            .scrape()
            .contains("rustward_expired_runs_total 1\n")
    );

    let (_, failed) = fixture.queue(&mut service.store);
    service.store.cancel_queued(&failed).unwrap();
    let db = Connection::open(&control.path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_expiry BEFORE DELETE ON runs
        BEGIN SELECT RAISE(ABORT, 'synthetic storage fault'); END;",
    )
    .unwrap();
    service.next_retention = std::time::Instant::now();
    service.step().unwrap();
    assert!(control.safety.failed());
    assert!(service.step().is_err());
    db.execute_batch("DROP TRIGGER fail_expiry").unwrap();
    let mut reopened = Store::open_with_safety(&control.path, Safety::default()).unwrap();
    assert!(reopened.run_state(&failed).unwrap().is_some());
}

#[test]
fn backup_does_not_upgrade_the_source_database() {
    let fixture = Fixture::new();
    let database = fixture.config.service().storage.state_database();
    let source = Connection::open(&database).unwrap();
    source.execute_batch("PRAGMA user_version=14;").unwrap();
    let before = fs::read(&database).unwrap();
    let archive = fixture.path("backup");
    assert!(backup(&fixture.path("rustward.toml"), &archive).is_err());
    assert!(!archive.exists());
    assert!(runtime_references(&database, None).is_err());
    assert!(crate::admission::maintenance::repository_references(&database).is_err());
    assert_eq!(before, fs::read(&database).unwrap());
}

#[test]
fn retirement_lists_unfinished_runs_and_unresolved_reviews() {
    let mut fixture = Fixture::new();
    let policy = "a".repeat(64);
    let manifest = "b".repeat(64);
    let commit = "c".repeat(40);
    let config = fixture.path("rustward.toml");
    fs::write(
        &config,
        format!(
            "version=2\n[storage]\nstate_directory='state'\n[repository_sources]\nsource='{policy}'"
        ),
    )
    .unwrap();
    let task = fixture.path("tasks/report.toml");
    let source = fs::read_to_string(&task).unwrap().replace(
        "working_directory = \"/synthetic/runtime\"",
        "repository = { source = 'source', branch = 'main' }",
    );
    fs::write(task, source).unwrap();
    fixture.config = config::load(config).unwrap();
    let path = fixture.config.service().storage.state_database();
    let mut store = Store::open(&path).unwrap();
    let (_, queued) = fixture.queue(&mut store);
    let (_, active) = fixture.queue(&mut store);
    let (_, review) = fixture.queue(&mut store);
    let (_, finished) = fixture.queue(&mut store);
    store.cancel_queued(&finished).unwrap();
    drop(store);
    let db = Connection::open(&path).unwrap();
    db.execute(
        "UPDATE runs SET runtime_id='queued' WHERE run_id=?1",
        [&queued],
    )
    .unwrap();
    db.execute(
        "UPDATE runs SET runtime_id='active',phase='running',dispatched=1 WHERE run_id=?1",
        [&active],
    )
    .unwrap();
    db.execute("UPDATE runs SET runtime_id='review',phase='completed',result='interruption',dispatched=1 WHERE run_id=?1", [&review]).unwrap();
    db.execute("INSERT INTO launches (run_id,start_state,cleanup_confirmed,review_required,log_bytes) VALUES (?1,'accepted',1,1,0)", [&review]).unwrap();
    db.execute(
        "UPDATE launches SET repository_manifest=?2,repository_commit=?3 WHERE run_id=?1",
        params![review, manifest, commit],
    )
    .unwrap();
    db.execute(
        "INSERT INTO launches (run_id,start_state,log_bytes) VALUES (?1,'accepted',0)",
        [&active],
    )
    .unwrap();
    let lock = lock_database(&path).unwrap();
    let inherited = lock.duplicate_file();
    assert!(
        execute(&[
            "repository-references".into(),
            path.clone().into_os_string()
        ])
        .is_err()
    );
    assert!(execute(&["runtime-references".into(), path.clone().into_os_string()]).is_err());
    drop(lock);
    execute(&[
        "repository-references".into(),
        path.clone().into_os_string(),
    ])
    .unwrap();
    drop(inherited);
    let holds = crate::admission::maintenance::repository_references(&path).unwrap();
    assert_eq!(holds.policies, [policy]);
    assert_eq!(holds.manifests, [manifest.as_str()]);
    execute(&["runtime-references".into(), path.clone().into_os_string()]).unwrap();
    assert_eq!(
        runtime_references(&path, None).unwrap(),
        ["active", "queued", "review"]
    );
    db.execute(
        "UPDATE launches SET repository_manifest='invalid' WHERE run_id=?1",
        [&review],
    )
    .unwrap();
    assert!(
        execute(&[
            "repository-references".into(),
            path.clone().into_os_string()
        ])
        .is_err()
    );
    db.execute("DELETE FROM launches WHERE run_id=?1", [&active])
        .unwrap();
    db.execute(
        "UPDATE launches SET repository_manifest=?1 WHERE run_id=?2",
        params![manifest, review],
    )
    .unwrap();
    for action in ["runtime-references", "repository-references"] {
        assert!(execute(&[action.into(), path.clone().into_os_string()]).is_err());
    }
}

#[test]
fn retention_releases_the_last_definition_and_keeps_the_run_number_after_restore() {
    let fixture = Fixture::new();
    let database = fixture.config.service().storage.state_database();
    let mut store = Store::open(&database).unwrap();
    let (key, first) = fixture.queue(&mut store);
    let (_, second) = fixture.queue(&mut store);
    let db = Connection::open(&database).unwrap();
    let definitions = || {
        db.query_row("SELECT count(*) FROM task_revisions", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    store.cancel_queued(&first).unwrap();
    assert_eq!(store.expire(i64::MAX, |_| Ok(())), Ok(1));
    assert_eq!(definitions(), 1);
    store.cancel_queued(&second).unwrap();
    assert_eq!(store.expire(i64::MAX, |_| Ok(())), Ok(1));
    assert_eq!(definitions(), 0);
    drop(store);
    drop(db);
    let archive = fixture.path("backup");
    let target = fixture.path("restored");
    backup(&fixture.path("rustward.toml"), &archive).unwrap();
    restore(&archive, &target).unwrap();
    run(&["release".as_ref(), target.as_os_str()]).unwrap();
    let path = target.join(DATABASE);
    let mut store = Store::open(&path).unwrap();
    store.set_closed(false).unwrap();
    assert_eq!(
        fixture.submit(&mut store, &key),
        Ok(Admission::HistoryRemoved { run_id: first })
    );
    let (_, id) = fixture.queue(&mut store);
    let number: i64 = Connection::open(path)
        .unwrap()
        .query_row("SELECT sequence FROM runs WHERE run_id=?1", [id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(number, 3);
}

#[test]
fn backup_and_restore_require_separate_paths_and_allow_an_external_filesystem() {
    let fixture = Fixture::new();
    let config = fixture.path("rustward.toml");
    let alias = fixture.path("alias");
    std::os::unix::fs::symlink(fixture.path("state/recovery"), &alias).unwrap();
    assert!(backup(&config, &alias.join("backup")).is_err());
    assert!(!fixture.path("state/recovery/backup").exists());
    let external = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/dev/shm")
        .unwrap();
    let archive = external.path().join("backup");
    backup(&config, &archive).unwrap();
    let restored = fixture.path("restored");
    restore(&archive, &restored).unwrap();
    let mut store = Store::open(restored.join(DATABASE)).unwrap();
    assert_eq!(store.restore_phase().unwrap(), "review");
}
