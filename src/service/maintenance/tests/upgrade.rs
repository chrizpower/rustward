use super::*;
use crate::admission::schema::{self, with_synthetic_steps};

fn point(root: &Path) -> PathBuf {
    let files: Vec<_> = fs::read_dir(root.join("recovery"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    files.into_iter().next().unwrap()
}

#[test]
fn interrupted_copy_reuses_only_a_verified_original() {
    const CHILD: &str = "RUSTWARD_TEST_RECOVERY_POINT";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = PathBuf::from(path);
        let _lock = lock_database(&path).unwrap();
        let id = installation::identity(&path).unwrap();
        with_synthetic_steps(2, || recovery::ensure(&path, &id, 1)).unwrap();
        std::process::exit(72);
    }

    let fixture = Fixture::new();
    let root = fixture.path("state");
    let database = root.join(DATABASE);
    let id = installation::identity(&database).unwrap();
    let pending = root.join("recovery/pending");
    files::create_file(&pending)
        .unwrap()
        .write_all(b"partial copy")
        .unwrap();
    let original = fs::read(&database).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(CHILD, &database)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(72));
    let published = point(&root);
    assert!(!pending.exists());
    assert_eq!(fs::read(&published).unwrap(), original);
    assert_eq!(fs::read(&database).unwrap(), original);
    assert_eq!(
        fs::metadata(&published).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(recovery::inspect(&database, &id).is_err());
    with_synthetic_steps(2, || {
        assert_eq!(recovery::inspect(&database, &id), Ok(Some(1)));
        assert!(recovery::cleanup(&database).is_err());
        recovery::ensure(&database, &id, 1).unwrap();
        assert_eq!(point(&root), published);
    });
    let mut store = Store::open(&database).unwrap();
    let (key, run_id) = fixture.queue(&mut store);
    drop(store);
    let advanced = fs::read(&database).unwrap();
    with_synthetic_steps(2, || {
        let config = fixture.path("rustward.toml");
        let error = run(&["upgrade".as_ref(), config.as_os_str()]).unwrap_err();
        assert!(error.contains("changed"), "{error}");
        assert_eq!(fs::read(&database).unwrap(), advanced);
        assert_eq!(fs::read(&published).unwrap(), original);
    });
    let mut store = Store::open(&database).unwrap();
    assert_eq!(
        fixture.submit(&mut store, &key),
        Ok(Admission::AlreadyAdmitted { run_id })
    );
}

#[test]
fn reject_unsafe_or_corrupted_points_and_report_failed_cleanup() {
    let fixture = Fixture::new();
    let root = fixture.path("state");
    let database = root.join(DATABASE);
    let config = fixture.path("rustward.toml");
    let original = fs::read(&database).unwrap();
    let id = installation::identity(&database).unwrap();
    let pending = root.join("recovery/pending");
    with_synthetic_steps(2, || {
        std::os::unix::fs::symlink(&database, &pending).unwrap();
        assert!(run(&["upgrade".as_ref(), config.as_os_str()]).is_err());
        assert!(recovery::cleanup(&database).is_err());
        assert!(pending.is_symlink());
        fs::remove_file(&pending).unwrap();
        recovery::ensure(&database, &id, 1).unwrap();
        let copy = point(&root);
        fs::write(&copy, b"corrupt").unwrap();
        assert!(run(&["upgrade".as_ref(), config.as_os_str()]).is_err());
        assert_eq!(fs::read(&database).unwrap(), original);
        assert_eq!(fs::read(&copy).unwrap(), b"corrupt");
        fs::write(&copy, &original).unwrap();
        schema::upgrade(&database, &id, 1).unwrap();
        files::create_file(&pending).unwrap();
        assert!(recovery::cleanup(&database).is_err());
        assert!(copy.exists());
        fs::remove_file(&pending).unwrap();
        let mut store = Store::open(&database).unwrap();
        let (key, run_id) = fixture.queue(&mut store);
        store.cancel_queued(&run_id).unwrap();
        drop(store);
        let committed = fs::read(&database).unwrap();
        run(&["upgrade".as_ref(), config.as_os_str()]).unwrap();
        assert_eq!(fs::read(&database).unwrap(), committed);
        assert!(!copy.exists());
        let mut store = Store::open(&database).unwrap();
        assert_eq!(
            fixture.submit(&mut store, &key),
            Ok(Admission::AlreadyAdmitted {
                run_id: run_id.clone()
            })
        );
        assert_eq!(
            store.run_state(&run_id).unwrap().unwrap().result,
            Some(RunResult::Cancellation)
        );
    });
}

#[test]
fn compatible_backup_converts_only_the_private_copy() {
    for steps in [0, 1] {
        let fixture = with_synthetic_steps(steps, Fixture::new);
        let database = fixture.path("state/state.db");
        let config = fixture.path("rustward.toml");
        let archive = fixture.path("backup");
        let target = fixture.path("restored");
        let (key, run_id, unused) = with_synthetic_steps(steps, || {
            let mut store = Store::open(&database).unwrap();
            let (key, run_id) = fixture.queue(&mut store);
            (key, run_id, store.issue_key().unwrap())
        });
        let before = fs::read(&database).unwrap();
        with_synthetic_steps(2, || {
            assert!(Store::open(&database).is_err());
            run(&["backup".as_ref(), config.as_os_str(), archive.as_os_str()]).unwrap();
            assert_eq!(fs::read(&database).unwrap(), before);
            let backup = archive.join(DATABASE);
            let saved = fs::read(&backup).unwrap();
            let id = installation::identity(&database).unwrap();
            assert_eq!(schema::supported(&backup, &id).unwrap().1, steps + 1);
            for action in ["runtime-references", "repository-references"] {
                run(&[action.as_ref(), backup.as_os_str()]).unwrap();
            }
            run(&["restore".as_ref(), archive.as_os_str(), target.as_os_str()]).unwrap();
            assert_eq!(fs::read(&backup).unwrap(), saved);
            let path = target.join(DATABASE);
            assert_ne!(installation::identity(&path).unwrap(), id);
            let mut store = Store::open(&path).unwrap();
            assert_eq!(store.restore_phase().unwrap(), "review");
            assert_eq!(store.restore_reviews().unwrap().len(), 1);
            assert_eq!(
                fixture.submit(&mut store, &key),
                Ok(Admission::AlreadyAdmitted { run_id })
            );
            assert_eq!(fixture.submit(&mut store, &unused), Err(Error::InvalidKey));
            assert_eq!(store.set_closed(false), Err(Error::Closed));
            assert_eq!(
                Session::open(&path, Limits::default()).err(),
                Some(Error::Closed)
            );
        });
    }
}

#[test]
fn recover_a_hot_journal_after_reusing_free_pages() {
    const CHILD: &str = "RUSTWARD_TEST_FREELIST";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = PathBuf::from(path);
        let _lock = lock_database(&path).unwrap();
        let db = schema::writer(&path).unwrap();
        db.execute_batch(
            "BEGIN IMMEDIATE;
            CREATE TABLE conversion(value BLOB);
            INSERT INTO conversion VALUES(randomblob(131072));",
        )
        .unwrap();
        db.cache_flush().unwrap();
        std::process::exit(73);
    }
    let fixture = Fixture::new();
    let database = fixture.path("state/state.db");
    let config = fixture.path("rustward.toml");
    let id = installation::identity(&database).unwrap();
    let db = schema::writer(&database).unwrap();
    db.execute_batch(
        "CREATE TABLE expired(value BLOB);
        INSERT INTO expired VALUES(zeroblob(262144)); DROP TABLE expired;",
    )
    .unwrap();
    assert!(
        db.pragma_query_value(None, "freelist_count", |row| row.get::<_, i64>(0))
            .unwrap()
            > 30
    );
    drop(db);
    with_synthetic_steps(2, || {
        recovery::ensure(&database, &id, 1).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, &database)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(73));
        assert!(installation::check_journal(&database).unwrap());
        assert!(run(&["verify".as_ref(), config.as_os_str()]).is_err());
        assert!(installation::check_journal(&database).unwrap());
        run(&["upgrade".as_ref(), config.as_os_str()]).unwrap();
        assert_eq!(schema::supported(&database, &id).unwrap().1, 3);
    });
}

#[test]
fn held_upgrade_preserves_partial_decisions_and_checks_output_before_conversion() {
    let fixture = Fixture::new();
    let database = fixture.path("state/state.db");
    let config = fixture.path("rustward.toml");
    let archive = fixture.path("backup");
    let target = fixture.path("restored");
    let mut store = Store::open(&database).unwrap();
    let (_, active) = fixture.queue(&mut store);
    let (_, kept) = fixture.queue(&mut store);
    drop(store);
    let mut session = Session::open(&database, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    assert!(matches!(session.claim_next(), Ok(Claim::Ready(_))));
    drop(session);
    fixture.output_file(&active);
    backup(&config, &archive).unwrap();
    restore(&archive, &target).unwrap();
    run(&[
        "decide".as_ref(),
        target.as_os_str(),
        kept.as_ref(),
        "keep".as_ref(),
        "Checked work".as_ref(),
    ])
    .unwrap();
    fs::write(
        &config,
        "version=2\n[storage]\nstate_directory='restored'\n",
    )
    .unwrap();
    let path = target.join(DATABASE);
    let output = target
        .join(OUTPUT_DIRECTORY)
        .join(&active)
        .join("stdout.log");
    let reviews = || {
        let mut store = Store::open(&path).unwrap();
        serde_json::to_value(store.restore_reviews().unwrap()).unwrap()
    };
    let original = reviews();
    let before = fs::read(&path).unwrap();
    with_synthetic_steps(2, || {
        let upgrade = || run(&["upgrade".as_ref(), config.as_os_str()]);
        fs::write(&output, b"short").unwrap();
        assert!(upgrade().unwrap_err().contains("retained output"));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(target.join("recovery")).unwrap().count(), 0);
        fs::write(&output, b"synthetic output\n").unwrap();
        upgrade().unwrap();
        assert_eq!(reviews(), original);
        assert!(run(&["release".as_ref(), target.as_os_str()]).is_err());
        assert_eq!(
            Session::open(&path, Limits::default()).err(),
            Some(Error::Closed)
        );
        run(&[
            "decide".as_ref(),
            target.as_os_str(),
            active.as_ref(),
            "interrupt".as_ref(),
            "Checked local cleanup".as_ref(),
        ])
        .unwrap();
        run(&["release".as_ref(), target.as_os_str()]).unwrap();
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.pending_reviews(None, 10).unwrap()[0].run_id, active);
        assert_eq!(
            store.run_state(&kept).unwrap().unwrap().phase,
            RunPhase::Queued
        );
    });
}

#[test]
fn changed_issuer_blocks_cleanup_after_uncertain_commit() {
    let fixture = Fixture::new();
    let database = fixture.path("state/state.db");
    let config = fixture.path("rustward.toml");
    let id = installation::identity(&database).unwrap();
    with_synthetic_steps(2, || {
        recovery::ensure(&database, &id, 1).unwrap();
        schema::upgrade(&database, &id, 1).unwrap();
        let original = point(&fixture.path("state"));
        schema::writer(&database)
            .unwrap()
            .execute("UPDATE issuer SET secret=randomblob(32)", [])
            .unwrap();
        let changed = fs::read(&database).unwrap();
        assert!(run(&["upgrade".as_ref(), config.as_os_str()]).is_err());
        assert_eq!(fs::read(&database).unwrap(), changed);
        assert!(original.exists());
    });
}
