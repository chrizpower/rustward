use super::*;

fn decide(dir: &Path, id: &str, decision: &str, note: &str) -> Result<(), String> {
    run(&[
        "decide".as_ref(),
        dir.as_os_str(),
        id.as_ref(),
        decision.as_ref(),
        note.as_ref(),
    ])
}

#[test]
fn backup_restore_requires_individual_decisions_and_a_new_issuer() {
    let fixture = Fixture::new();
    let database = fixture.config.service().storage.state_database();
    let config = fixture.path("rustward.toml");
    let archive = fixture.path("backup");
    let restored = fixture.path("restored");
    let mut store = Store::open(&database).unwrap();
    let (active_key, active) = fixture.queue(&mut store);
    let (kept_key, kept) = fixture.queue(&mut store);
    let (cancelled_key, cancelled) = fixture.queue(&mut store);
    let (_, completed) = fixture.queue(&mut store);
    store.cancel_queued(&completed).unwrap();
    let unknown_old_key = store.issue_key().unwrap();
    let original_output = fixture.output_file(&active);
    let mut dispatch = Session::open(&database, Limits::default()).unwrap();
    dispatch.set_paused(false).unwrap();
    assert!(matches!(dispatch.claim_next(), Ok(Claim::Ready(_))));
    let backup_args = ["backup".as_ref(), config.as_os_str(), archive.as_os_str()];
    assert!(run(&backup_args).unwrap_err().contains("lock"));
    assert!(!archive.exists());
    drop(dispatch);
    drop(store);
    run(&backup_args).unwrap();
    assert!(run(&backup_args).is_err());
    assert!(Session::open(archive.join(DATABASE), Limits::default()).is_err());
    assert!(run(&["release".as_ref(), archive.as_os_str()]).is_err());
    let corrupted = fixture.path("corrupted");
    let backup_output = archive
        .join(OUTPUT_DIRECTORY)
        .join(&active)
        .join("stdout.log");
    fs::remove_file(&backup_output).unwrap();
    assert!(restore(&archive, &corrupted).is_err());
    assert!(!corrupted.exists());
    fs::write(&backup_output, b"changed").unwrap();
    files::set_private_file(&backup_output).unwrap();
    assert!(
        restore(&archive, &corrupted)
            .unwrap_err()
            .contains("manifest")
    );
    assert!(!corrupted.exists());
    fs::copy(&original_output, &backup_output).unwrap();

    run(&[
        "restore".as_ref(),
        archive.as_os_str(),
        restored.as_os_str(),
    ])
    .unwrap();
    assert!(restore(&archive, &restored).is_err());
    assert!(!restored.join(MANIFEST).exists());
    let restore_db = restored.join(DATABASE);
    let credentials = |path: &Path| -> ([u8; 32], [u8; 32], [u8; 32]) {
        Connection::open(path)
            .unwrap()
            .query_row(
                "SELECT identity,generation,secret FROM installation CROSS JOIN issuer",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    };
    let original = credentials(&database);
    assert_eq!(original, credentials(&archive.join(DATABASE)));
    let rotated = credentials(&restore_db);
    assert_ne!(original.0, rotated.0);
    assert_ne!(original.1, rotated.1);
    assert_ne!(original.2, rotated.2);
    assert_eq!(installation::identity(&restore_db).unwrap(), rotated.0);
    assert_eq!(
        fs::read(
            restored
                .join(OUTPUT_DIRECTORY)
                .join(&active)
                .join("stdout.log")
        )
        .unwrap(),
        b"synthetic output\n"
    );
    let mut store = Store::open(&restore_db).unwrap();
    assert_eq!(store.restore_phase().unwrap(), "review");
    assert_eq!(store.restore_reviews().unwrap().len(), 3);
    run(&["reviews".as_ref(), restored.as_os_str()]).unwrap();
    assert_eq!(
        store.run_state(&active).unwrap().unwrap().phase,
        RunPhase::Launching
    );
    assert_eq!(
        fixture.submit(&mut store, &active_key),
        Ok(Admission::AlreadyAdmitted {
            run_id: active.clone()
        })
    );
    assert_eq!(
        fixture.submit(&mut store, &unknown_old_key),
        Err(Error::InvalidKey)
    );
    assert_eq!(store.set_closed(false), Err(Error::Closed));
    let fresh = store.issue_key().unwrap();
    assert_eq!(fixture.submit(&mut store, &fresh), Err(Error::Closed));

    assert_eq!(
        Session::open(&restore_db, Limits::default()).err(),
        Some(Error::Closed)
    );
    assert!(run(&["release".as_ref(), restored.as_os_str()]).is_err());
    assert!(decide(&restored, &active, "keep", "unsafe").is_err());
    assert!(decide(&restored, &active, "interrupt", " ").is_err());
    assert!(decide(&restored, &active, "unknown", "unknown").is_err());
    assert!(decide(&restored, "invalid", "keep", "no run").is_err());
    assert!(run(&[]).is_err());
    decide(&restored, &kept, "keep", "Confirmed this task did not run").unwrap();
    decide(
        &restored,
        &cancelled,
        "cancel",
        "Discarded after checking external state",
    )
    .unwrap();
    decide(
        &restored,
        &active,
        "interrupt",
        "Confirmed the original host has no remaining process",
    )
    .unwrap();
    assert!(decide(&restored, &active, "interrupt", "Repeated decision").is_err());
    assert_eq!(
        fixture.submit(&mut store, &cancelled_key),
        Ok(Admission::AlreadyAdmitted {
            run_id: cancelled.clone()
        })
    );
    assert_eq!(
        store.run_state(&cancelled).unwrap().unwrap().result,
        Some(RunResult::Cancellation)
    );
    assert_eq!(
        store.run_state(&active).unwrap().unwrap().result,
        Some(RunResult::Interruption)
    );
    assert_eq!(
        store.run_state(&completed).unwrap().unwrap().result,
        Some(RunResult::Cancellation)
    );
    assert_eq!(store.pending_reviews(None, 10).unwrap()[0].run_id, active);
    assert_eq!(
        Session::open(&restore_db, Limits::default()).err(),
        Some(Error::Closed)
    );
    run(&["release".as_ref(), restored.as_os_str()]).unwrap();

    let mut dispatch = Session::open(&restore_db, Limits::default()).unwrap();
    assert!(matches!(
        dispatch.claim_next(),
        Ok(Claim::Blocked(Block::Paused))
    ));
    dispatch.set_paused(false).unwrap();
    assert!(matches!(
        dispatch.claim_next(),
        Ok(Claim::Blocked(Block::ReviewRequired))
    ));
    let review = store.pending_reviews(None, 10).unwrap().remove(0);
    store
        .acknowledge(&"a".repeat(64), &review, "Checked external effects")
        .unwrap();
    assert!(matches!(dispatch.claim_next(), Ok(Claim::Ready(_))));
    assert_eq!(
        dispatch.run_state(&kept).unwrap().unwrap().phase,
        RunPhase::Launching
    );
    store.set_closed(false).unwrap();
    assert!(matches!(
        fixture.submit(&mut store, &fresh),
        Ok(Admission::Admitted { .. })
    ));
    assert_eq!(
        fixture.submit(&mut store, &kept_key),
        Ok(Admission::AlreadyAdmitted { run_id: kept })
    );
    assert_eq!(
        fixture.submit(&mut store, &unknown_old_key),
        Err(Error::InvalidKey)
    );
}

#[test]
fn interruption_before_and_after_publication_keeps_execution_closed() {
    use crate::admission::schema::with_synthetic_steps;
    const CHILD: &str = "RUSTWARD_RESTORE_TEST_DIRECTORY";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let archive = root.join("backup");
        let restored = root.join("restored");
        let stage = with_synthetic_steps(2, || stage_restore(&archive, &restored)).unwrap();
        if root.join("publish").exists() {
            files::publish(stage, &restored).unwrap();
        }
        std::process::exit(72);
    }

    let fixture = Fixture::new();
    let database = fixture.config.service().storage.state_database();
    let mut store = Store::open(&database).unwrap();
    let (_, id) = fixture.queue(&mut store);
    drop(store);
    let archive = fixture.path("backup");
    let restored = fixture.path("restored");
    backup(&fixture.path("rustward.toml"), &archive).unwrap();
    let before = fs::read(archive.join(DATABASE)).unwrap();
    let interrupt = || {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, fixture.root.path())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(72));
    };
    interrupt();
    assert!(!restored.exists());
    let stage = fs::read_dir(fixture.root.path())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".rustward-state-")
        })
        .unwrap();
    with_synthetic_steps(2, || {
        assert!(Store::open(stage.path().join(DATABASE)).is_err());
        fs::write(fixture.path("publish"), b"").unwrap();
        interrupt();
        assert_eq!(before, fs::read(archive.join(DATABASE)).unwrap());
        let path = restored.join(DATABASE);
        assert_eq!(
            Session::open(&path, Limits::default()).err(),
            Some(Error::Closed)
        );
        let release = ["release".as_ref(), restored.as_os_str()];
        assert!(run(&release).is_err());
        decide(&restored, &id, "keep", "Checked that the task did not run").unwrap();
        run(&release).unwrap();
        Session::open(&path, Limits::default()).unwrap();
    });
    assert!(Store::open(restored.join(DATABASE)).is_err());
}

#[test]
fn restore_preserves_active_review_evidence_until_the_decision() {
    let fixture = Fixture::new();
    let database = fixture.config.service().storage.state_database();
    let mut store = Store::open(&database).unwrap();
    let (_, id) = fixture.queue(&mut store);
    let mut session = Session::open(&database, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    assert!(matches!(session.claim_next(), Ok(Claim::Ready(_))));
    drop(session);
    drop(store);
    drop(Session::open(&database, Limits::default()).unwrap());
    fixture.output_file(&id);
    let archive = fixture.path("backup");
    let target = fixture.path("restored");
    backup(&fixture.path("rustward.toml"), &archive).unwrap();
    restore(&archive, &target).unwrap();
    let evidence = |path: &Path| -> (i64, i64) {
        Connection::open(path)
            .unwrap()
            .query_row(
                "SELECT evidence_version,log_bytes FROM launches WHERE run_id=?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    };
    let path = target.join(DATABASE);
    let original = evidence(&database);
    assert!(original.0 > 0);
    assert_eq!(original, evidence(&archive.join(DATABASE)));
    assert_eq!(original, evidence(&path));
    decide(&target, &id, "interrupt", "Verified local cleanup").unwrap();
    let changed = evidence(&path);
    assert!(changed.0 > original.0);
    assert_eq!(changed.1, 17);
    let output = target.join("output").join(&id).join("stdout.log");
    let release = ["release".as_ref(), target.as_os_str()];
    fs::write(&output, b"short").unwrap();
    assert!(run(&release).unwrap_err().contains("retained output"));
    fs::remove_file(&output).unwrap();
    assert!(run(&release).unwrap_err().contains("retained output"));
    fs::write(&output, b"synthetic output\n").unwrap();
    files::set_private_file(&output).unwrap();
    run(&release).unwrap();
    let altered = fixture.path("altered");
    restore(&archive, &altered).unwrap();
    let db = Connection::open(altered.join(DATABASE)).unwrap();
    assert_eq!(
        db.execute("UPDATE restore_reviews SET output_bytes=1", [])
            .unwrap(),
        1
    );
    decide(&altered, &id, "interrupt", "Verified local cleanup").unwrap();
    assert!(
        run(&["release".as_ref(), altered.as_os_str()])
            .unwrap_err()
            .contains("inconsistent")
    );
    assert_eq!(
        Store::open(altered.join(DATABASE))
            .unwrap()
            .restore_phase()
            .unwrap(),
        "review"
    );
}

#[test]
fn release_refuses_an_unfinished_run_without_a_review() {
    let fixture = Fixture::new();
    let mut store = Store::open(fixture.config.service().storage.state_database()).unwrap();
    fixture.queue(&mut store);
    drop(store);
    let archive = fixture.path("backup");
    let target = fixture.path("restored");
    backup(&fixture.path("rustward.toml"), &archive).unwrap();
    restore(&archive, &target).unwrap();
    let path = target.join(DATABASE);
    let db = Connection::open(&path).unwrap();
    assert_eq!(db.execute("DELETE FROM restore_reviews", []).unwrap(), 1);
    assert!(run(&["release".as_ref(), target.as_os_str()]).is_err());
    assert!(Session::open(&path, Limits::default()).is_err());
}
