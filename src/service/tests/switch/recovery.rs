use super::*;
use crate::dispatch::{Claim, Session};

fn session(case: &Case, owner: SupervisorKind) -> Session {
    Session::open_for(
        case.root.join("work/state.db"),
        Limits::default(),
        Safety::default(),
        owner,
    )
    .unwrap()
}

fn interrupt_preparation(case: &Case, owner: SupervisorKind, task: &str) -> String {
    let mut service = case.service(owner, &Fake::default()).unwrap();
    let (_, id) = manual(&mut service, task);
    drop(service);
    let mut active = session(case, owner);
    active.set_paused(false).unwrap();
    let Claim::Ready(permit) = active.claim_next().unwrap() else {
        panic!()
    };
    assert_eq!(permit.launch().run_id.as_str(), id);
    id
}

#[test]
fn pre_start_interruption_finishes_without_a_launch_or_second_delivery() {
    for (owner, task) in [
        (Native, "ordinary"),
        (Native, "file"),
        (Native, "pipe"),
        (Systemd, "pipe"),
        (Systemd, "file"),
        (Systemd, "ordinary"),
    ] {
        let case = Case::new(owner);
        let id = interrupt_preparation(&case, owner, task);
        let db = case.database();
        let possible: bool = db
            .query_row("SELECT start_possible FROM launches", [], |row| row.get(0))
            .unwrap();
        assert!(!possible);
        let fake = Fake::default();
        let mut service = case.service(owner, &fake).unwrap();
        ok(service.request(Request::Resume));
        assert_eq!(
            wait(&mut service, &id, "Completed")["result"],
            "Interruption"
        );
        let record = service.controller.record(&id).unwrap().unwrap();
        assert!(record.review_required && record.cleanup_confirmed);
        assert!(record.identity.is_none());
        assert_eq!(service.block, Some(Block::ReviewRequired));
        assert!(fake.starts().is_empty());
    }
}

#[test]
fn recovery_requires_supervision_as_soon_as_start_is_possible() {
    for (owner, task) in [
        (Systemd, "ordinary"),
        (Systemd, "file"),
        (Systemd, "pipe"),
        (Native, "pipe"),
    ] {
        let case = Case::new(owner);
        let id = interrupt_preparation(&case, owner, task);
        let db = case.database();
        {
            let sql = if owner == Native {
                "UPDATE launches SET start_possible=1, invocation=zeroblob(16),control_group='/synthetic/run' WHERE start_possible=0"
            } else {
                "UPDATE launches SET start_possible=1 WHERE start_possible=0"
            };
            assert_eq!(db.execute(sql, []).unwrap(), 1);
        }
        assert!(
            db.execute("UPDATE launches SET start_possible=0", [])
                .is_err()
        );
        assert!(
            db.execute("UPDATE launches SET start_possible=2", [])
                .is_err()
        );
        assert!(
            db.execute(
                "UPDATE launches SET supervisor=?1",
                [if owner == Native { "systemd" } else { "native" }]
            )
            .is_err()
        );
        let mut recovered = session(&case, owner);
        let records = recovered.control_records().unwrap();
        assert_eq!(records.len(), 1);
        let (run, record, _, called) = &records[0];
        assert_eq!(run.as_str(), id);
        assert!(*called && record.review_required && !record.cleanup_confirmed);
    }
}

#[test]
fn dispatch_resumes_only_after_a_supervisor_change_without_pending_reviews() {
    for (before, after) in DIRECTIONS {
        for shutdown in [true, false] {
            let case = Case::new(before);
            let first = Fake::default();
            let mut service = case.service(before, &first).unwrap();
            assert!(service.paused);
            let (_, queued) = manual(&mut service, "ordinary");
            ok(service.request(Request::Resume));
            if shutdown {
                ok(service.request(Request::Shutdown));
                assert!(service.step().unwrap());
            }
            drop(service);
            assert!(first.starts().is_empty());
            if after == Systemd {
                case.install_launcher();
            }
            let second = Fake::default();
            let mut service = case.service(after, &second).unwrap();
            assert_eq!(ok(service.request(Request::ServiceStatus))["paused"], false);
            wait(&mut service, &queued, "Running");
            second.finish(&queued);
            wait(&mut service, &queued, "Completed");
            ok(service.request(Request::Shutdown));
            assert!(service.step().unwrap());
            drop(service);
            let mut restarted = case.service(after, &second).unwrap();
            assert_eq!(
                ok(restarted.request(Request::ServiceStatus))["paused"],
                true
            );
            assert_eq!(second.starts().len(), 1);
        }
    }
}

fn legacy(db: &Connection) {
    db.execute_batch(
        "DROP TRIGGER launch_start_possible;
         DROP TRIGGER launch_supervisor_immutable;
         ALTER TABLE launches DROP COLUMN start_possible;
         ALTER TABLE launches DROP COLUMN supervisor;
         ALTER TABLE dispatch_control DROP COLUMN supervisor;
         PRAGMA user_version=13;",
    )
    .unwrap();
}

#[test]
fn legacy_active_dispatch_requires_systemd_before_the_first_migration() {
    let case = Case::new(Systemd);
    let id = interrupt_preparation(&case, Systemd, "ordinary");
    let db = case.database();
    legacy(&db);
    let version = || {
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap()
    };
    let original = fs::read(case.root.join("work/state.db")).unwrap();
    let error = case.service(Native, &Fake::default()).err().unwrap();
    assert!(error.contains("Restart with supervisor systemd"));
    assert_eq!(version(), 13);
    assert_eq!(fs::read(case.root.join("work/state.db")).unwrap(), original);
    let mut recovered = session(&case, Systemd);
    assert_eq!(version(), 14);
    let records = recovered.control_records().unwrap();
    let [(run, record, _, called)] = records.as_slice() else {
        panic!()
    };
    assert_eq!(run.as_str(), id);
    assert!(*called && !record.cleanup_confirmed && record.review_required);
    assert_eq!(record.supervisor, Systemd);
}

#[test]
fn first_native_start_with_legacy_queue_requires_resume() {
    let case = Case::new(Systemd);
    let mut original = case.service(Systemd, &Fake::default()).unwrap();
    let (_, queued) = manual(&mut original, "ordinary");
    ok(original.request(Request::Resume));
    drop(original);
    legacy(&case.database());
    let fake = Fake::default();
    let mut service = case.service(Native, &fake).unwrap();
    assert!(service.paused);
    service.step().unwrap();
    assert!(fake.starts().is_empty());
    assert_eq!(
        ok(service.request(Request::Status { run_id: queued }))["phase"],
        "Queued"
    );
}

#[test]
fn failed_admission_reopen_rolls_back_the_supervisor_change() {
    let case = Case::new(Systemd);
    let mut original = case.service(Systemd, &Fake::default()).unwrap();
    ok(original.request(Request::Resume));
    ok(original.request(Request::Shutdown));
    assert!(original.step().unwrap());
    drop(original);
    let db = case.database();
    db.execute_batch(
        "CREATE TRIGGER reject_open BEFORE UPDATE OF closed ON issuer
        WHEN NEW.closed=0 BEGIN SELECT RAISE(ABORT,'synthetic storage failure'); END;",
    )
    .unwrap();
    assert!(case.service(Native, &Fake::default()).is_err());
    let previous = db
        .query_row(
            "SELECT supervisor,paused,closed FROM dispatch_control CROSS JOIN issuer",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(previous, ("systemd".into(), false, true));
    db.execute_batch("DROP TRIGGER reject_open").unwrap();
    assert!(!case.service(Native, &Fake::default()).unwrap().paused);
}

#[test]
fn competing_owner_cannot_migrate_a_locked_database_or_hide_a_mismatch() {
    use rustix::fs::{FlockOperation, flock};
    for unfinished in [false, true] {
        let case = Case::new(Systemd);
        if unfinished {
            interrupt_preparation(&case, Systemd, "ordinary");
        } else {
            drop(case.service(Systemd, &Fake::default()).unwrap());
        }
        legacy(&case.database());
        let path = case.root.join("work/state.db");
        let owner = fs::File::open(&path).unwrap();
        flock(&owner, FlockOperation::NonBlockingLockExclusive).unwrap();
        let original = fs::read(&path).unwrap();
        let open = |kind| Session::open_for(&path, Limits::default(), Safety::default(), kind);
        assert_eq!(open(Systemd).err(), Some(admission::Error::OwnerBusy));
        let expected = if unfinished {
            admission::Error::RecoveryRequires(Systemd)
        } else {
            admission::Error::OwnerBusy
        };
        assert_eq!(open(Native).err(), Some(expected));
        assert_eq!(fs::read(&path).unwrap(), original);
        owner.unlock().unwrap();
        drop(open(Systemd).unwrap());
        let db = case.database();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            14
        );
    }
}

#[test]
fn first_start_creates_a_private_database_and_keeps_the_same_lock() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let session = Session::open(&path, Limits::default()).unwrap();
    let meta = path.metadata().unwrap();
    assert_eq!(meta.mode() & 0o777, 0o600);
    assert_eq!(
        Session::open(&path, Limits::default()).err(),
        Some(admission::Error::OwnerBusy)
    );
    drop(session);
    drop(Session::open(&path, Limits::default()).unwrap());
    assert_eq!(meta.ino(), path.metadata().unwrap().ino());
    assert_eq!(
        Session::open(":memory:", Limits::default()).err(),
        Some(admission::Error::Storage)
    );
}

#[test]
fn failed_web_bind_preserves_resumed_dispatch_for_retry() {
    for (before, after) in DIRECTIONS {
        let case = Case::new(before);
        let mut original = case.service(before, &Fake::default()).unwrap();
        let (_, queued) = manual(&mut original, "ordinary");
        ok(original.request(Request::Resume));
        ok(original.request(Request::Shutdown));
        assert!(original.step().unwrap());
        drop(original);
        if after == Systemd {
            case.install_launcher();
        }
        let private = tempfile::tempdir().unwrap();
        let socket = private.path().join("web.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let proxy = web::Options::Unix {
            socket: socket.clone(),
            origin: "https://example.invalid".into(),
            proxy_uid: geteuid().as_raw() + 1,
        };
        let second = Fake::default();
        let error = case
            .service_with_web(after, &second, Some(proxy.clone()))
            .err()
            .unwrap();
        assert_eq!(
            error,
            io::Error::from_raw_os_error(libc::EADDRINUSE).to_string()
        );
        assert!(socket.exists());
        assert!(second.starts().is_empty());
        let previous = case
            .database()
            .query_row(
                "SELECT supervisor,paused,closed FROM dispatch_control CROSS JOIN issuer",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(previous, (before.name().into(), false, true));
        drop(listener);
        fs::remove_file(socket).unwrap();
        let mut retried = case.service_with_web(after, &second, Some(proxy)).unwrap();
        assert!(!retried.paused);
        wait(&mut retried, &queued, "Running");
        second.finish(&queued);
        wait(&mut retried, &queued, "Completed");
        assert_eq!(second.starts().len(), 1);
    }
}

#[test]
fn a_database_symlink_cannot_redirect_dispatch_ownership() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target");
    let path = directory.path().join("state.db");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let safety = Safety::default();
    assert_eq!(
        Session::open_with_safety(&path, Limits::default(), safety.clone()).err(),
        Some(admission::Error::Storage)
    );
    assert!(safety.failed());
    assert!(!target.exists());
}

#[test]
fn unavailable_catalogs_and_output_root_prevent_recovery_before_dispatch() {
    for (directory, reason) in [
        ("runtimes", "runtime catalog:"),
        ("hosts", "host catalog:"),
        ("logs", "output root:"),
    ] {
        let case = Case::new(Systemd);
        let id = interrupt_preparation(&case, Systemd, "ordinary");
        let root = case.root.join(directory);
        let saved = case.root.join("saved");
        fs::rename(&root, &saved).unwrap();
        let fake = Fake::default();
        let error = case.service(Systemd, &fake).err().unwrap();
        assert!(error.starts_with(reason), "{error}");
        assert!(fake.starts().is_empty());
        fs::rename(saved, root).unwrap();
        let mut service = case.service(Systemd, &fake).unwrap();
        assert_eq!(
            wait(&mut service, &id, "Completed")["result"],
            "Interruption"
        );
        assert!(fake.starts().is_empty());
    }
}

#[test]
fn output_storage_failure_before_start_keeps_ownership_until_permit_drop() {
    use crate::capture::{Failure, FailureKind, Stream};
    use crate::dispatch::StopDecision;
    let mut fixture = Fixture::new();
    let (_, id) = fixture.admit();
    let telemetry = Telemetry::start(|_| Ok(())).unwrap();
    let safety = Safety::observed(telemetry.clone());
    let mut session =
        Session::open_with_safety(&fixture.path, Limits::default(), safety.clone()).unwrap();
    session.set_paused(false).unwrap();
    let Claim::Ready(permit) = session.claim_next().unwrap() else {
        panic!()
    };
    let failure = Failure {
        stream: Stream::Stdout,
        kind: FailureKind::Sync,
    };
    assert_eq!(
        session.output_failure(&id, failure),
        Ok(StopDecision::Recorded)
    );
    assert!(safety.failed());
    assert!(
        telemetry
            .scrape()
            .contains("rustward_storage_failures_total{component=\"task_log\"} 1")
    );
    assert!(matches!(
        session.claim_next(),
        Err(admission::Error::Closed)
    ));
    drop(session);
    assert_eq!(
        Session::open(&fixture.path, Limits::default()).err(),
        Some(admission::Error::OwnerBusy)
    );
    drop(permit);
    let mut recovered = Session::open(&fixture.path, Limits::default()).unwrap();
    let record = recovered.record(&id).unwrap().unwrap();
    assert!(record.review_required && record.output_failed && record.cleanup_confirmed);
    assert_eq!(record.stop_reason.as_deref(), Some("storage"));
}

#[test]
fn failed_exit_write_requires_review_after_recovery() {
    let case = Case::new(Systemd);
    let fake = Fake::default();
    let mut service = case.service(Systemd, &fake).unwrap();
    let (_, running) = manual(&mut service, "ordinary");
    let (_, queued) = manual(&mut service, "ordinary");
    ok(service.request(Request::Resume));
    wait(&mut service, &running, "Running");
    let db = case.database();
    db.execute_batch(
        "CREATE TRIGGER reject_exit BEFORE UPDATE OF result ON runs
         WHEN NEW.result='success' BEGIN SELECT RAISE(ABORT,'synthetic storage failure'); END;",
    )
    .unwrap();
    fake.finish(&running);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !service.failed {
        let _ = service.step();
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(service.safety.failed());
    assert_eq!(fake.starts().len(), 1);
    drop(service);
    db.execute_batch("DROP TRIGGER reject_exit").unwrap();
    let mut recovered = case.service(Systemd, &fake).unwrap();
    ok(recovered.request(Request::Resume));
    assert_eq!(
        wait(&mut recovered, &running, "Completed")["result"],
        "Interruption"
    );
    recovered.step().unwrap();
    assert_eq!(recovered.block, Some(Block::ReviewRequired));
    assert_eq!(
        ok(recovered.request(Request::Status { run_id: queued }))["phase"],
        "Queued"
    );
    assert_eq!(fake.starts().len(), 1);
}
