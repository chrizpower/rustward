mod common;
use common::validate;
use std::{
    collections::BTreeMap,
    sync::{Arc, Barrier},
    thread,
};

use rusqlite::{Connection, params};
use rustward::admission::{Admission, Cancellation, Error, RunPhase, RunResult, RunState, Store};
use tempfile::TempDir;

fn setup() -> (TempDir, Store) {
    let directory = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::initialize(directory.path().join("state.db")).unwrap();
    (directory, store)
}

fn admit(store: &mut Store, key: &str) -> Result<Admission, Error> {
    store.admit(
        key,
        &validate(include_str!("../examples/tasks/synthetic-report.toml")).unwrap(),
        "synthetic-report",
        &BTreeMap::from([("name".into(), "sample".into())]),
        "runtime-1",
    )
}

fn new_run(store: &mut Store) -> (String, String) {
    let key = store.issue_key().unwrap();
    let Admission::Admitted { run_id } = admit(store, &key).unwrap() else {
        panic!("expected a new run")
    };
    (key, run_id)
}

fn queued() -> RunState {
    RunState {
        phase: RunPhase::Queued,
        result: None,
    }
}
fn cancelled() -> RunState {
    RunState {
        phase: RunPhase::Completed,
        result: Some(RunResult::Cancellation),
    }
}

#[test]
fn cancellation_preserves_identity_and_releases_capacity_after_reopen() {
    let (directory, mut store) = setup();
    store.set_queue_limit(1).unwrap();
    let (key, run_id) = new_run(&mut store);
    let next = store.issue_key().unwrap();
    assert_eq!(store.run_state(&run_id), Ok(Some(queued())));
    assert_eq!(admit(&mut store, &next), Err(Error::QueueFull));
    store.set_closed(true).unwrap();
    assert_eq!(store.cancel_queued(&run_id), Ok(Cancellation::Cancelled));
    assert_eq!(store.run_state(&run_id), Ok(Some(cancelled())));
    drop(store);
    let mut store = Store::open(directory.path().join("state.db")).unwrap();
    assert_eq!(store.run_state(&run_id), Ok(Some(cancelled())));
    assert_eq!(
        store.cancel_queued(&run_id),
        Ok(Cancellation::AlreadyCancelled)
    );
    assert_eq!(
        admit(&mut store, &key),
        Ok(Admission::AlreadyAdmitted {
            run_id: run_id.clone()
        })
    );
    store.set_closed(false).unwrap();
    assert!(matches!(
        admit(&mut store, &next),
        Ok(Admission::Admitted { .. })
    ));
    let connection = Connection::open(directory.path().join("state.db")).unwrap();
    let counts: (u32, u32) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM runs), (SELECT count(*) FROM admissions)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (2, 2));
    connection
        .execute("DELETE FROM runs WHERE run_id=?1", [&run_id])
        .unwrap();
    assert_eq!(store.run_state(&run_id), Ok(None));
    assert_eq!(store.cancel_queued(&run_id), Ok(Cancellation::NotFound));
    assert_eq!(
        admit(&mut store, &key),
        Ok(Admission::HistoryRemoved { run_id })
    );
    for missing in ["", "unknown", "'; DELETE FROM runs; --"] {
        assert_eq!(store.cancel_queued(missing), Ok(Cancellation::NotFound));
        assert_eq!(store.run_state(missing), Ok(None));
    }
}

#[test]
fn concurrent_cancellations_change_one_record_once() {
    let (directory, mut store) = setup();
    let (_, run_id) = new_run(&mut store);
    let barrier = Arc::new(Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let mut store = Store::open(directory.path().join("state.db")).unwrap();
            let run_id = run_id.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                store.cancel_queued(&run_id).unwrap()
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == Cancellation::Cancelled)
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == Cancellation::AlreadyCancelled)
            .count(),
        3
    );
    assert_eq!(store.run_state(&run_id), Ok(Some(cancelled())));
}

#[test]
fn admission_and_cancellation_serialize_capacity_checks() {
    let (directory, mut store) = setup();
    store.set_queue_limit(1).unwrap();
    let (_, run_id) = new_run(&mut store);
    let key = store.issue_key().unwrap();
    let mut other = Store::open(directory.path().join("state.db")).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let other_barrier = barrier.clone();
    let cancel = thread::spawn(move || {
        other_barrier.wait();
        other.cancel_queued(&run_id)
    });
    barrier.wait();
    let admitted = admit(&mut store, &key);
    assert_eq!(cancel.join().unwrap(), Ok(Cancellation::Cancelled));
    match admitted {
        Err(Error::QueueFull) => {
            assert!(matches!(
                admit(&mut store, &key),
                Ok(Admission::Admitted { .. })
            ));
        }
        Ok(Admission::Admitted { .. }) => {}
        other => panic!("unexpected admission result: {other:?}"),
    }
    let next = store.issue_key().unwrap();
    assert_eq!(admit(&mut store, &next), Err(Error::QueueFull));
}

#[test]
fn failed_cancellation_keeps_the_run_queued_and_closes_the_handle() {
    for trigger in [
        "CREATE TRIGGER fail_cancel AFTER UPDATE ON runs BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
        "CREATE TRIGGER fail_cancel BEFORE UPDATE ON runs BEGIN SELECT RAISE(IGNORE); END;",
    ] {
        let (directory, mut store) = setup();
        let (key, run_id) = new_run(&mut store);
        let path = directory.path().join("state.db");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(trigger).unwrap();
        assert_eq!(store.cancel_queued(&run_id), Err(Error::Storage));
        assert_eq!(store.run_state(&run_id), Err(Error::Closed));
        assert_eq!(store.cancel_queued(&run_id), Err(Error::Closed));
        connection
            .execute_batch("DROP TRIGGER fail_cancel")
            .unwrap();
        drop(store);
        let mut store = Store::open(path).unwrap();
        assert_eq!(store.run_state(&run_id), Ok(Some(queued())));
        assert_eq!(
            admit(&mut store, &key),
            Ok(Admission::AlreadyAdmitted {
                run_id: run_id.clone()
            })
        );
        assert_eq!(store.cancel_queued(&run_id), Ok(Cancellation::Cancelled));
    }
}

#[test]
fn constraints_and_state_reads_reject_inconsistent_lifecycle_fields() {
    for (phase, result) in [
        ("completed", None),
        ("queued", Some("cancellation")),
        ("completed", Some("success")),
        ("running", None),
    ] {
        let (directory, mut store) = setup();
        let (_, run_id) = new_run(&mut store);
        let connection = Connection::open(directory.path().join("state.db")).unwrap();
        assert!(
            connection
                .execute(
                    "UPDATE runs SET phase=?1, result=?2",
                    params![phase, result]
                )
                .is_err()
        );
        assert_eq!(store.run_state(&run_id), Ok(Some(queued())));
        let mut reader = Store::open(directory.path().join("state.db")).unwrap();
        connection
            .pragma_update(None, "ignore_check_constraints", true)
            .unwrap();
        connection
            .execute(
                "UPDATE runs SET phase=?1, result=?2",
                params![phase, result],
            )
            .unwrap();
        assert_eq!(store.cancel_queued(&run_id), Err(Error::Storage));
        if phase != "completed" {
            assert!(matches!(
                Store::open(directory.path().join("state.db")),
                Err(Error::Storage)
            ));
        }
        assert_eq!(reader.run_state(&run_id), Err(Error::Storage));
        assert_eq!(reader.issue_key(), Err(Error::Closed));
    }
}
