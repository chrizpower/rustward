use super::*;
use crate::{
    admission::schema::with_synthetic_steps,
    safety::Safety,
    service::{lifecycle, verification},
};

const PENDING: &str = "maintenance/output-cleanup";
const DAY: i64 = 86_400_000;

impl Fixture {
    pub(super) fn completed(&self, age_days: i64) -> (String, PathBuf) {
        let path = self.path("state/state.db");
        let (_, id) = self.queue(&mut Store::open(&path).unwrap());
        let db = Connection::open(path).unwrap();
        db.execute(
            "UPDATE runs SET dispatched=1,phase='completed',result='success',
             admitted_at=?2,dispatched_at=?2,completed_at=?2 WHERE run_id=?1",
            params![id, crate::admission::utc_ms().unwrap() - age_days * DAY],
        )
        .unwrap();
        db.execute(
            "INSERT INTO launches(run_id,start_state,cleanup_confirmed,log_bytes)
             VALUES(?1,'accepted',1,18)",
            [&id],
        )
        .unwrap();
        let stdout = self.output_file(&id);
        files::create_file(&stdout.with_file_name("stderr.log"))
            .unwrap()
            .write_all(b"x")
            .unwrap();
        (id, stdout)
    }
}

fn expiry_cutoff() -> i64 {
    crate::admission::utc_ms().unwrap() - 30 * DAY
}

fn charge(database: &Path, id: &str) -> i64 {
    Connection::open(database)
        .unwrap()
        .query_row(
            "SELECT log_bytes FROM launches WHERE run_id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
}

fn interrupt(fixture: &Fixture, id: &str, remove: Option<&Path>) -> PathBuf {
    let path = fixture.path("state/state.db");
    let gate = Safety::default().prepared(installation::lock(&path).unwrap());
    let mut store = Store::open_with_safety(&path, gate.clone()).unwrap();
    let pending = fixture.path("state").join(PENDING);
    let result = store.expire(expiry_cutoff(), |run| {
        assert_eq!(run.as_str(), id);
        assert!(pending.exists());
        if let Some(output) = remove {
            fs::remove_file(output).unwrap();
        }
        Err(Error::Storage)
    });
    assert_eq!(result, Err(Error::Storage));
    assert!(gate.failed());
    assert!(pending.exists());
    assert_eq!(charge(&path, id), 18);
    pending
}

#[test]
fn expiry_cannot_authorize_missing_output() {
    let fixture = Fixture::new();
    let (id, stdout) = fixture.completed(31);
    let path = fixture.path("state/state.db");
    let gate = Safety::default().prepared(installation::lock(&path).unwrap());
    let mut store = Store::open_with_safety(&path, gate.clone()).unwrap();
    fs::remove_file(stdout.with_file_name("stderr.log")).unwrap();
    let result = store.expire(expiry_cutoff(), |_| panic!("Unexpected removal"));
    assert_eq!(result, Err(Error::Storage));
    assert!(gate.failed());
    assert!(!fixture.path("state").join(PENDING).exists());
    assert_eq!(fs::read(stdout).unwrap(), b"synthetic output\n");
    assert_eq!(charge(&path, &id), 18);
}

#[test]
fn a_reader_blocking_commit_after_removal_triggers_storage_failure() {
    let fixture = Fixture::new();
    let (id, stdout) = fixture.completed(31);
    let path = fixture.path("state/state.db");
    {
        let gate = Safety::default().prepared(installation::lock(&path).unwrap());
        let mut store = Store::open_with_safety(&path, gate.clone()).unwrap();
        store
            .perform(|db| {
                db.busy_timeout(std::time::Duration::ZERO)
                    .map_err(crate::admission::storage)
            })
            .unwrap();
        let mut reader = Connection::open(&path).unwrap();
        let snapshot = reader.transaction().unwrap();
        let select = "SELECT log_bytes FROM launches WHERE run_id=?1";
        let bytes = || {
            snapshot
                .query_row(select, [&id], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(bytes(), 18);
        let output = fs::File::open(fixture.path("state/output")).unwrap();
        let result = store.expire(expiry_cutoff(), |run| {
            crate::capture::remove_output(&output, run).unwrap();
            Ok(())
        });
        assert!(!stdout.parent().unwrap().exists());
        assert_eq!(result, Err(Error::Storage));
        assert!(gate.failed());
        assert_eq!(store.issue_key(), Err(Error::Closed));
        assert_eq!(bytes(), 18);
    }
    assert_eq!(charge(&path, &id), 18);
    assert!(fixture.path("state").join(PENDING).exists());
    lifecycle::command("upgrade", &fixture.path("rustward.toml")).unwrap();
    assert_eq!(charge(&path, &id), 0);
}

#[test]
fn offline_upgrade_requires_ownership_and_finishes_cleanup_before_conversion() {
    let fixture = Fixture::new();
    let (id, stdout) = fixture.completed(31);
    let path = fixture.path("state/state.db");
    let config = fixture.path("rustward.toml");
    let backup_path = fixture.path("backup");
    let mut store = Store::open(&path).unwrap();
    let unused = store.issue_key().unwrap();
    let (_, queued) = fixture.queue(&mut store);
    drop(store);
    let pending = interrupt(&fixture, &id, None);
    let before = fs::read(&path).unwrap();
    let proof = fs::read(&pending).unwrap();
    let owner = installation::lock(&path).unwrap();
    for action in ["verify", "upgrade"] {
        let error = lifecycle::command(action, &config).unwrap_err();
        assert!(error.contains("OwnerBusy"), "{error}");
    }
    drop(owner);
    lifecycle::command("status", &config).unwrap();
    assert!(lifecycle::command("verify", &config).is_err());
    assert!(backup(&config, &backup_path).is_err());
    assert!(!backup_path.exists());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&pending).unwrap(), proof);
    assert_eq!(fs::read(&stdout).unwrap(), b"synthetic output\n");
    with_synthetic_steps(2, || {
        lifecycle::command("upgrade", &config).unwrap();
        assert!(!pending.exists());
        assert!(!stdout.parent().unwrap().exists());
        assert_eq!(charge(&path, &id), 0);
        assert_eq!(
            fs::read_dir(fixture.path("state/recovery"))
                .unwrap()
                .count(),
            0
        );
        lifecycle::command("verify", &config).unwrap();
        backup(&config, &backup_path).unwrap();
        let mut session = Session::open(&path, Limits::default()).unwrap();
        assert!(matches!(
            session.claim_next(),
            Ok(Claim::Blocked(Block::Paused))
        ));
        let mut store = Store::open(&path).unwrap();
        assert_eq!(
            store.run_state(&queued).unwrap().unwrap().phase,
            RunPhase::Queued
        );
        assert!(matches!(
            fixture.submit(&mut store, &unused),
            Ok(Admission::Admitted { .. })
        ));
    });
}

#[test]
fn an_upgrade_copy_and_pending_cleanup_block_each_other() {
    let fixture = Fixture::new();
    let (id, stdout) = fixture.completed(31);
    let path = fixture.path("state/state.db");
    let config = fixture.path("rustward.toml");
    let pending = interrupt(&fixture, &id, Some(&stdout));
    let point = fixture.path("state/recovery/pending");
    files::create_file(&point)
        .unwrap()
        .write_all(b"partial copy")
        .unwrap();
    let before = fs::read(&path).unwrap();
    with_synthetic_steps(2, || {
        assert!(lifecycle::command("upgrade", &config).is_err());
    });
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(point).unwrap(), b"partial copy");
    assert_eq!(fs::read(stdout.with_file_name("stderr.log")).unwrap(), b"x");
    assert!(pending.exists());
}

#[test]
fn a_prior_failure_requires_verification_of_neighboring_output_before_recovery() {
    let fixture = Fixture::new();
    let (id, stdout) = fixture.completed(31);
    let (neighbor, other) = fixture.completed(0);
    let pending = interrupt(&fixture, &id, Some(&stdout));
    let path = fixture.path("state/state.db");
    let stderr = stdout.with_file_name("stderr.log");
    fs::remove_file(&other).unwrap();
    let mut failure = verification::status(&path).unwrap();
    failure["requires_check"] = true.into();
    failure["error"] = "storage".into();
    failure["last_failure_stage"] = "output".into();
    failure["last_failure_ms"] = crate::admission::utc_ms().unwrap().into();
    let report = files::create_file(&fixture.path("state/maintenance/verification.json")).unwrap();
    serde_json::to_writer(report, &failure).unwrap();
    let restart = || {
        let _owner = installation::lock(&path).unwrap();
        lifecycle::preflight(fixture.config.service(), true)?.apply(&path)
    };
    let error = restart().unwrap_err();
    assert!(error.contains("OutputUnavailable"), "{error}");
    assert!(pending.exists());
    assert_eq!(fs::read(&stderr).unwrap(), b"x");
    assert_eq!(charge(&path, &id), 18);
    assert_eq!(charge(&path, &neighbor), 18);
    files::create_file(&other)
        .unwrap()
        .write_all(b"synthetic output\n")
        .unwrap();
    for _ in 0..2 {
        restart().unwrap();
        assert!(!pending.exists());
        assert!(!stderr.exists());
        assert_eq!(charge(&path, &id), 0);
        assert_eq!(charge(&path, &neighbor), 18);
        assert_eq!(verification::status(&path).unwrap(), failure);
    }
    lifecycle::command("verify", &fixture.path("rustward.toml")).unwrap();
}

#[test]
fn restore_never_accepts_cleanup_from_the_original_installation() {
    let fixture = Fixture::new();
    let (id, stdout) = fixture.completed(31);
    let config = fixture.path("rustward.toml");
    let archive = fixture.path("archive");
    backup(&config, &archive).unwrap();
    let pending = interrupt(&fixture, &id, Some(&stdout));
    for name in ["held", "released"] {
        let root = fixture.path(name);
        restore(&archive, &root).unwrap();
        let path = root.join(DATABASE);
        assert!(!root.join(PENDING).exists());
        let release = || run(&["release".as_ref(), root.as_os_str()]);
        if name == "released" {
            release().unwrap();
        }
        fs::write(
            &config,
            format!("version=2\n[storage]\nstate_directory='{name}'\n"),
        )
        .unwrap();
        fs::copy(&pending, root.join(PENDING)).unwrap();
        let before = fs::read(&path).unwrap();
        if name == "held" {
            assert!(release().is_err());
        }
        assert!(lifecycle::command("upgrade", &config).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        let output = root.join("output").join(&id);
        assert_eq!(
            fs::read(output.join("stdout.log")).unwrap(),
            b"synthetic output\n"
        );
        assert_eq!(fs::read(output.join("stderr.log")).unwrap(), b"x");
        assert_eq!(
            fs::read(root.join(PENDING)).unwrap(),
            fs::read(&pending).unwrap()
        );
    }
}
