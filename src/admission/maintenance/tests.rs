use super::*;
use crate::{
    admission::{Admission, RunPhase, RunResult},
    config,
    credentials::pipe,
    dispatch::{Block, Claim, Limits, Session},
    installation::tests::private_directory,
    service::state_command,
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    process::ExitStatus,
};

fn admit(root: &Path, store: &mut Store, credential: &str) -> RunId {
    let service = root.join("rustward.toml");
    fs::write(&service, "version=2\n[storage]\nstate_directory='live'\n").unwrap();
    fs::create_dir_all(root.join("tasks")).unwrap();
    fs::create_dir_all(root.join("schedules")).unwrap();
    fs::write(
        root.join("tasks/report.toml"),
        format!(
            "label='Report'\nexecutable='/synthetic/runtime/bin/report'\nworking_directory='/synthetic/runtime'\narguments=[]\ninputs=[]\n{credential}"
        ),
    ).unwrap();
    let config = config::load(service).unwrap();
    let key = store.issue_key().unwrap();
    let Admission::Admitted { run_id } = store
        .admit(&key, &config, "report", &Default::default(), "runtime-1")
        .unwrap()
    else {
        panic!()
    };
    RunId::new(&run_id).unwrap()
}

#[test]
fn restore_cannot_reissue_a_pipe_from_a_backup_made_before_dispatch() {
    let dir = private_directory();
    let live = dir.path().join("live/state.db");
    fs::create_dir(dir.path().join("live")).unwrap();
    fs::set_permissions(dir.path().join("live"), fs::Permissions::from_mode(0o700)).unwrap();
    let archive = dir.path().join("backup");
    let target = dir.path().join("restored");
    let mut store = Store::initialize(&live).unwrap();
    let id = admit(
        dir.path(),
        &mut store,
        "[credential]\nname='vault'\ndelivery='stdin'",
    );
    state_command(
        [
            "backup".into(),
            dir.path().join("rustward.toml").into(),
            archive.clone().into(),
        ]
        .into_iter(),
    )
    .unwrap();

    let mut session = Session::open(&live, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    let Claim::Ready(permit) = session.claim_next().unwrap() else {
        panic!()
    };
    assert_eq!(permit.launch().run_id, id);
    let (pending, mut writer) = pipe::channel().unwrap();
    writer.write_all(&[1]).unwrap();
    drop(writer);
    let input = pending.finish(ExitStatus::from_raw(0)).unwrap();
    assert_eq!(input.into_reader().read(&mut [0]).unwrap(), 1);

    state_command(["restore".into(), archive.into(), target.clone().into()].into_iter()).unwrap();
    let backup = target.join("state.db");
    let mut restored = Store::open(&backup).unwrap();
    let keep = |store: &mut Store| store.decide_restore(&id, Decision::Keep, "Reviewed");
    assert!(matches!(keep(&mut restored), Err(Error::RestoreRefused(_))));
    assert!(restored.restore_reviews().unwrap()[0].decision.is_none());
    assert_eq!(
        restored.release_restore(|_| Ok(0)),
        Err(Error::InvalidTransition)
    );
    assert!(matches!(
        Session::open(&backup, Limits::default()),
        Err(Error::Closed)
    ));
    restored
        .decide_restore(&id, Decision::Cancel, "Delivery uncertain")
        .unwrap();
    restored.release_restore(|_| Ok(0)).unwrap();
    assert!(matches!(keep(&mut restored), Err(Error::RestoreRefused(_))));
    assert_eq!(
        restored.run_state(id.as_str()).unwrap().unwrap().result,
        Some(RunResult::Cancellation)
    );
    let mut session = Session::open(&backup, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    assert!(matches!(
        session.claim_next().unwrap(),
        Claim::Blocked(Block::Empty)
    ));
}

#[test]
fn restore_keeps_an_ordinary_run_and_a_named_file_run() {
    let dir = private_directory();
    let mut store = Store::initialize(dir.path().join("state.db")).unwrap();
    let ordinary = admit(dir.path(), &mut store, "");
    let file = admit(
        dir.path(),
        &mut store,
        "[credential]\nname='vault'\ndelivery='file'",
    );
    store.seal_backup().unwrap();
    store.begin_restore(|_| 0).unwrap();
    use crate::admission::documents::REVISION_READS;
    REVISION_READS.set(0);
    for id in [ordinary, file] {
        store
            .decide_restore(&id, Decision::Keep, "Reviewed")
            .unwrap();
        assert_eq!(REVISION_READS.take(), 1);
        assert_eq!(
            store.run_state(id.as_str()).unwrap().unwrap().phase,
            RunPhase::Queued
        );
    }
    store.release_restore(|_| Ok(0)).unwrap();
    assert_eq!(REVISION_READS.take(), 2);
}

#[test]
fn release_rechecks_decisions_against_the_run_and_launch_evidence() {
    for change in [
        "DELETE FROM restore_reviews WHERE decision='cancel'",
        "DELETE FROM restore_reviews WHERE decision='interrupt'",
        "UPDATE restore_reviews SET generation=zeroblob(32) WHERE decision='cancel'",
        "UPDATE restore_reviews SET generation=zeroblob(32) WHERE decision='interrupt'",
        "UPDATE restore_reviews SET original_phase='running' WHERE decision='interrupt'",
        "UPDATE runs SET dispatched_at=NULL WHERE dispatched=1",
        "UPDATE launches SET evidence_version=1",
        "UPDATE launches SET exit_kind='code',exit_value=0",
        "UPDATE launches SET repository_commit=lower(hex(zeroblob(20))),repository_manifest=lower(hex(zeroblob(32)))",
        "UPDATE issuer SET closed=0",
        "UPDATE dispatch_control SET paused=0",
        "UPDATE restore_reviews SET generation=zeroblob(32) WHERE decision='keep'",
        "INSERT INTO restore_reviews(generation,run_id,original_phase)
         SELECT zeroblob(32),run_id,'queued' FROM restore_reviews WHERE decision='keep'",
        "UPDATE restore_reviews SET run_id=lower(hex(randomblob(32))) WHERE decision='cancel'",
        "UPDATE restore_reviews SET decision='keep' WHERE decision='cancel'",
        "UPDATE restore_reviews SET decision='cancel' WHERE decision='keep'",
        "UPDATE restore_reviews SET original_result='success' WHERE decision='keep'",
        "UPDATE restore_reviews SET output_bytes=0 WHERE decision='cancel'",
        "UPDATE restore_reviews SET reviewed_at=reviewed_at+1 WHERE decision='cancel'",
        "UPDATE restore_reviews SET reviewed_at=-1 WHERE decision='keep'",
        "UPDATE restore_reviews SET note=char(9) WHERE decision='cancel'",
        "UPDATE restore_reviews SET original_phase='cleaning_up' WHERE decision='interrupt'",
        "UPDATE restore_reviews SET output_bytes=0 WHERE decision='interrupt'",
        "UPDATE launches SET review_required=0",
        "UPDATE launches SET cleanup_confirmed=0",
        "UPDATE launches SET log_bytes=0",
        "UPDATE runs SET result='success' WHERE dispatched=1",
        "UPDATE runs SET dispatched_at=1 WHERE phase='queued'",
        "UPDATE runs SET completed_at=NULL WHERE dispatched=1",
        "UPDATE runs SET arguments='{}' WHERE result='cancellation'",
        "UPDATE runs SET phase='queued',result=NULL,completed_at=NULL WHERE result='cancellation'",
    ] {
        let dir = private_directory();
        let db = dir.path().join("state.db");
        let mut store = Store::initialize(&db).unwrap();
        let active = admit(dir.path(), &mut store, "");
        let kept = admit(dir.path(), &mut store, "");
        let cancelled = admit(dir.path(), &mut store, "");
        let mut session = Session::open(&db, Limits::default()).unwrap();
        session.set_paused(false).unwrap();
        assert!(matches!(session.claim_next(), Ok(Claim::Ready(_))));
        drop(session);
        store.seal_backup().unwrap();
        store.begin_restore(|_| 17).unwrap();
        for (id, decision) in [
            (active, Decision::Interrupt),
            (kept, Decision::Keep),
            (cancelled, Decision::Cancel),
        ] {
            store.decide_restore(&id, decision, "Checked").unwrap();
        }
        assert_eq!(store.connection.execute(change, []).unwrap(), 1, "{change}");
        check_database(&store.connection).unwrap();
        assert!(store.release_restore(|_| Ok(17)).is_err(), "{change}");
        let phase: String = store
            .connection
            .query_row("SELECT phase FROM restore_control", [], |row| row.get(0))
            .unwrap();
        assert_eq!(phase, "review", "{change}");
    }
}

fn bind_fixture(root: &Path, identity: &[u8; 32]) {
    let path = root.join("installation");
    let mut record = fs::read(&path).unwrap();
    record
        .last_chunk_mut::<32>()
        .unwrap()
        .copy_from_slice(identity);
    fs::write(path, record).unwrap();
}

#[test]
fn released_reviews_survive_retention_and_do_not_authorize_the_next_restore() {
    let dir = private_directory();
    let mut store = Store::initialize(dir.path().join("state.db")).unwrap();
    let kept = admit(dir.path(), &mut store, "");
    let cancelled = admit(dir.path(), &mut store, "");
    store.seal_backup().unwrap();
    bind_fixture(dir.path(), &store.begin_restore(|_| 0).unwrap());
    store
        .decide_restore(&kept, Decision::Keep, "Keep this run")
        .unwrap();
    store
        .decide_restore(&cancelled, Decision::Cancel, "Cancel this run")
        .unwrap();
    store.release_restore(|_| Ok(0)).unwrap();
    assert!(store.release_restore(|_| Ok(0)).is_err());
    assert_eq!(store.expire(i64::MAX, |_| Ok(())), Ok(1));
    let reviews = serde_json::to_value(store.restore_reviews().unwrap()).unwrap();
    let expired = reviews
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["run_id"] == cancelled.as_str())
        .unwrap();
    assert_eq!(expired["decision"], "cancel");
    assert_eq!(expired["note"], "Cancel this run");
    assert!(expired["task_id"].is_null());
    assert!(expired["task_label"].is_null());
    assert_eq!(expired["applicable_decisions"], serde_json::json!([]));
    store.seal_backup().unwrap();
    store.begin_restore(|_| 0).unwrap();
    let reviews = store.restore_reviews().unwrap();
    assert_eq!(reviews.len(), 1);
    assert!(reviews[0].decision.is_none());
    assert_eq!(
        store.release_restore(|_| Ok(0)),
        Err(Error::InvalidTransition)
    );
    store
        .decide_restore(&kept, Decision::Cancel, "Reviewed again")
        .unwrap();
    store.release_restore(|_| Ok(0)).unwrap();
}

#[test]
fn individual_decisions_verify_only_the_selected_run() {
    let dir = private_directory();
    let mut store = Store::initialize(dir.path().join("state.db")).unwrap();
    let valid = admit(dir.path(), &mut store, "");
    let damaged = admit(dir.path(), &mut store, "");
    store.seal_backup().unwrap();
    store.begin_restore(|_| 0).unwrap();
    store
        .connection
        .execute(
            "UPDATE runs SET arguments='{}' WHERE run_id=?1",
            [damaged.as_str()],
        )
        .unwrap();
    store
        .decide_restore(&valid, Decision::Keep, "Reviewed")
        .unwrap();
    assert_eq!(
        store.decide_restore(&damaged, Decision::Cancel, "Invalid"),
        Err(Error::Storage)
    );
    let pending: bool = store
        .connection
        .query_row(
            "SELECT decision IS NULL FROM restore_reviews WHERE run_id=?1",
            [damaged.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending);
}

#[test]
fn released_reviews_require_decisions_and_interruption_evidence() {
    let dir = private_directory();
    let path = dir.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    let active = admit(dir.path(), &mut store, "");
    let stdin = admit(
        dir.path(),
        &mut store,
        "[credential]\nname='vault'\ndelivery='stdin'",
    );
    let mut session = Session::open(&path, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    assert!(matches!(session.claim_next(), Ok(Claim::Ready(_))));
    drop(session);
    store.seal_backup().unwrap();
    let identity = store.begin_restore(|_| 17).unwrap();
    bind_fixture(dir.path(), &identity);
    let reject = |db: &Connection, sql: &str| {
        let tx = db.unchecked_transaction().unwrap();
        assert_eq!(tx.execute(sql, []).unwrap(), 1);
        assert!(schema::check(&tx, &identity).is_err(), "{sql}");
        assert!(schema::verify_records(&tx, true).is_err(), "{sql}");
        tx.rollback().unwrap();
    };
    store
        .decide_restore(&active, Decision::Interrupt, "Checked cleanup")
        .unwrap();
    reject(
        &store.connection,
        "UPDATE restore_control SET phase='released'",
    );
    store
        .decide_restore(&stdin, Decision::Cancel, "Delivery uncertain")
        .unwrap();
    store.release_restore(|_| Ok(17)).unwrap();
    reject(
        &store.connection,
        "UPDATE restore_reviews SET decision='keep' WHERE decision='cancel'",
    );
    reject(&store.connection, "UPDATE launches SET review_required=0");
    let review = store.review(active.as_str()).unwrap().unwrap();
    store
        .acknowledge(
            &crate::review::new_acknowledgement_id().unwrap(),
            &review,
            "Checked work",
        )
        .unwrap();
    let db = &store.connection;
    schema::check(db, &identity).unwrap();
    reject(
        db,
        "UPDATE launches SET evidence_version=evidence_version+1",
    );
    reject(db, "DELETE FROM acknowledgements");
    db.execute("UPDATE launches SET log_bytes=0", []).unwrap();
    schema::check(db, &identity).unwrap();
    store.check_integrity().unwrap();
    assert_eq!(store.expire(i64::MAX, |_| Ok(())).unwrap(), 2);
    store.check_integrity().unwrap();
    schema::check(&store.connection, &identity).unwrap();
    store
        .connection
        .execute("DELETE FROM acknowledgements", [])
        .unwrap();
    assert!(schema::verify_records(&store.connection, true).is_err());
}

#[test]
fn full_verification_checks_prior_decisions_after_another_restore() {
    let dir = private_directory();
    let mut store = Store::initialize(dir.path().join("state.db")).unwrap();
    let id = admit(dir.path(), &mut store, "");
    store.seal_backup().unwrap();
    store.begin_restore(|_| 0).unwrap();
    store
        .decide_restore(&id, Decision::Keep, "Checked")
        .unwrap();
    store.release_restore(|_| Ok(0)).unwrap();
    store.seal_backup().unwrap();
    let identity = store.begin_restore(|_| 0).unwrap();
    verify_all(&store.connection).unwrap();
    store
        .decide_restore(&id, Decision::Cancel, "Cancel")
        .unwrap();
    store.release_restore(|_| Ok(0)).unwrap();
    store.check_integrity().unwrap();
    let db = &store.connection;
    db.execute(
        "UPDATE restore_reviews SET decision=NULL,note=NULL,reviewed_at=NULL WHERE decision='keep'",
        [],
    )
    .unwrap();
    schema::check(db, &identity).unwrap();
    assert!(schema::verify_records(db, true).is_err());
}

#[test]
fn full_verification_counts_expired_manual_and_scheduled_admissions() {
    let dir = private_directory();
    let mut store = Store::initialize(dir.path().join("state.db")).unwrap();
    let id = admit(dir.path(), &mut store, "");
    store.cancel_queued(id.as_str()).unwrap();
    store.expire(i64::MAX, |_| Ok(())).unwrap();
    let db = &store.connection;
    db.execute_batch("INSERT INTO schedule_state VALUES('daily',1,0,0,zeroblob(32));
        INSERT INTO occurrences VALUES('daily',0,zeroblob(32),'admitted',lower(hex(randomblob(32))));
        INSERT INTO occurrences VALUES('daily',60000,zeroblob(32),'paused',NULL);").unwrap();
    assert!(schema::verify_records(db, true).is_err());
    db.execute("UPDATE sqlite_sequence SET seq=2", []).unwrap();
    schema::verify_records(db, true).unwrap();
}

#[test]
fn full_verification_requires_acknowledgement_of_a_cleared_review() {
    let dir = private_directory();
    let mut store = Store::initialize(dir.path().join("state.db")).unwrap();
    let id = admit(dir.path(), &mut store, "");
    let db = &store.connection;
    db.execute(
        "UPDATE runs SET phase='completed',dispatched=1,result='interruption',completed_at=5",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO launches(run_id,start_state,log_bytes,cleanup_confirmed,review_required)
        VALUES(?1,'uncertain',0,1,1)",
        [id.as_str()],
    )
    .unwrap();
    schema::verify_records(db, true).unwrap();
    let tx = db.unchecked_transaction().unwrap();
    tx.execute("UPDATE launches SET review_required=0", [])
        .unwrap();
    assert!(schema::verify_records(&tx, true).is_err());
    tx.rollback().unwrap();
    let review = store.review(id.as_str()).unwrap().unwrap();
    store
        .acknowledge(
            &crate::review::new_acknowledgement_id().unwrap(),
            &review,
            "Reviewed",
        )
        .unwrap();
    store.check_integrity().unwrap();
    let db = &store.connection;
    db.execute(
        "UPDATE launches SET evidence_version=evidence_version+1",
        [],
    )
    .unwrap();
    assert!(schema::verify_records(db, true).is_err());
}

mod cleanup;
