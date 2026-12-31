use super::*;
use crate::{admission::Admission, config, installation::tests::private_directory};
use documents::REVISION_READS;
use std::{collections::BTreeMap, fs};

pub(super) fn admit(store: &mut Store, config: &config::Config, task: &str, name: &str) -> String {
    let key = store.issue_key().unwrap();
    let inputs = BTreeMap::from([("name".into(), name.into())]);
    let Admission::Admitted { run_id } =
        store.admit(&key, config, task, &inputs, "runtime").unwrap()
    else {
        panic!()
    };
    run_id
}

pub(super) fn credential_config(root: &Path, label: &str, scope: &str) -> config::Config {
    fs::create_dir_all(root.join("tasks")).unwrap();
    fs::create_dir_all(root.join("schedules")).unwrap();
    let service = root.join("rustward.toml");
    fs::write(
        &service,
        "version=2\n[storage]\nstate_directory='live'\n[credentials.vault]\ntasks=['report']",
    )
    .unwrap();
    fs::write(
        root.join("schedules/daily.toml"),
        "task='report'\ncron='1 0 * * *'\ninputs={name='scheduled'}",
    )
    .unwrap();
    let task = include_str!("../../../examples/tasks/synthetic-report.toml")
        .replace("Synthetic report", label);
    fs::write(
        root.join("tasks/report.toml"),
        format!("{task}\n[credential]\nname='vault'\ndelivery='file'\n{scope}"),
    )
    .unwrap();
    config::load(service).unwrap()
}

#[test]
fn manual_and_scheduled_runs_keep_their_admitted_credential_scope() {
    let root = private_directory();
    let state = private_directory();
    let path = state.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    let initial = credential_config(root.path(), "Original", "");
    let first = admit(&mut store, &initial, "report", "one");
    let shared = credential_config(root.path(), "Original", "scope='shared'");
    let second = admit(&mut store, &shared, "report", "two");
    store.activate_schedules(&shared, 0).unwrap();
    store
        .evaluate_schedules(&shared, "runtime", 60_000, false)
        .unwrap();
    let history = store.schedule_history("daily", None, None).unwrap();
    let scheduled = history["occurrences"][0]["run_id"].as_str().unwrap();
    let explicit = credential_config(root.path(), "Renamed", "scope='task'");
    let last = admit(&mut store, &explicit, "report", "three");
    drop(store);
    drop(root);

    REVISION_READS.set(0);
    let store = Store::open(&path).unwrap();
    assert_eq!(REVISION_READS.take(), 2);
    let db = &store.connection;
    for full in [false, true] {
        let mut expected = BTreeMap::from([
            (first.as_str(), (&initial, config::Scope::Task)),
            (second.as_str(), (&shared, config::Scope::Shared)),
            (scheduled, (&shared, config::Scope::Shared)),
            (last.as_str(), (&explicit, config::Scope::Task)),
        ]);
        verify_records_with(db, full, |id, task| {
            let (config, scope) = expected.remove(id).unwrap();
            let (label, _, revision, complete) = config.admission_snapshot("report");
            let credential = task.credential.as_ref().unwrap();
            assert_eq!(credential.scope, scope);
            assert_eq!(credential.name, "vault");
            assert_eq!(credential.delivery, config::Delivery::File);
            let (saved, set, bytes): ([u8; 32], [u8; 32], Vec<u8>) = db
                .query_row(
                    "SELECT task_revision,config_revision,task_snapshot
                     FROM run_details WHERE run_id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!((&saved, &set), (revision, complete));
            let snapshot: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(snapshot["label"], label);
            assert_eq!(snapshot, serde_json::to_value(task).unwrap());
            Ok(())
        })
        .unwrap();
        assert!(expected.is_empty());
        assert_eq!(REVISION_READS.take(), 2);
    }
}

fn replace_credential<'a>(db: &'a Connection, credential: &str) -> rusqlite::Transaction<'a> {
    let tx = db.unchecked_transaction().unwrap();
    tx.execute_batch("DROP TRIGGER definition_immutable")
        .unwrap();
    let count = tx
        .execute(
            "UPDATE task_revisions
             SET instructions=json_set(instructions,'$.value.credential',json(?1))",
            [credential],
        )
        .unwrap();
    assert_eq!(count, 1);
    tx
}

#[test]
fn invalid_or_inconsistent_stored_scope_blocks_verification() {
    let root = private_directory();
    let state = private_directory();
    let mut store = Store::initialize(state.path().join("state.db")).unwrap();
    let config = credential_config(root.path(), "Shared", "scope='shared'");
    let id = admit(&mut store, &config, "report", "one");
    let db = &store.connection;
    let reordered =
        replace_credential(db, r#"{"scope":"shared","name":"vault","delivery":"file"}"#);
    verify_records(&reordered, true).unwrap();
    reordered
        .execute(
            "UPDATE task_revisions SET instructions=json_array(1,json_extract(instructions,'$.value'))",
            [],
        )
        .unwrap();
    assert_eq!(verify_records(&reordered, true), Err(Error::Storage));
    reordered.rollback().unwrap();
    for damaged in [
        r#"{"name":"vault","delivery":"file","scope":"global"}"#,
        r#"{"name":"vault","delivery":"file","scope":null}"#,
        r#"{"name":"vault","delivery":"file","scope":"task","scope":"shared"}"#,
        r#"{"name":"vault","delivery":"file","\u0073cope":"task","scope":"shared"}"#,
        r#"{"name":"vault","delivery":"file","scope":"task"}"#,
        r#"{"name":"vault","delivery":"file"}"#,
    ] {
        let tx = replace_credential(db, damaged);
        assert!(
            matches!(verify_one(&tx, &id), Err(Error::Storage)),
            "{damaged}"
        );
        assert_eq!(verify_records(&tx, false), Err(Error::Storage));
        assert_eq!(verify_records(&tx, true), Err(Error::Storage));
        tx.rollback().unwrap();
        verify_records(db, true).unwrap();
    }
}

#[test]
fn verification_reads_each_revision_once_and_preserves_each_label() {
    let temp = private_directory();
    let root = temp.path();
    let state = private_directory();
    let path = state.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    fs::create_dir(root.join("tasks")).unwrap();
    fs::create_dir(root.join("schedules")).unwrap();
    let service = root.join("rustward.toml");
    fs::write(&service, "version=2\n[storage]\nstate_directory='live'").unwrap();
    let task = include_str!("../../../examples/tasks/synthetic-report.toml");
    let mut expected = BTreeMap::new();
    for label in ["Original", "Updated"] {
        for id in ["first", "second"] {
            fs::write(
                root.join(format!("tasks/{id}.toml")),
                task.replace("Synthetic report", label),
            )
            .unwrap();
        }
        let config = config::load(&service).unwrap();
        for id in ["first", "second"] {
            expected.insert(admit(&mut store, &config, id, label), label);
        }
    }
    REVISION_READS.set(0);
    Store::open(&path).unwrap();
    assert_eq!(REVISION_READS.take(), 2);
    for full in [false, true] {
        let mut labels = expected.clone();
        verify_records_with(&store.connection, full, |id, task| {
            assert_eq!(
                serde_json::to_value(task).unwrap()["label"],
                labels.remove(id).unwrap()
            );
            Ok(())
        })
        .unwrap();
        assert!(labels.is_empty());
        assert_eq!(REVISION_READS.take(), 2);
    }
}

#[test]
fn each_run_still_requires_valid_data_and_launch_evidence() {
    let temp = private_directory();
    let mut store = Store::initialize(temp.path().join("state.db")).unwrap();
    let config = config::load("examples/rustward.toml").unwrap();
    let first = admit(&mut store, &config, "synthetic-report", "one");
    let second = admit(&mut store, &config, "synthetic-report", "two");
    let db = &store.connection;
    for damage in [
        "UPDATE runs SET task_label=' ' WHERE run_id=?1",
        "UPDATE runs SET task_label='text'||char(0) WHERE run_id=?1",
        "UPDATE runs SET task_label=hex(zeroblob(524288)) WHERE run_id=?1",
        "UPDATE runs SET arguments=json_set(arguments,'$.value[0]','wrong') WHERE run_id=?1",
        "UPDATE runs SET submitted_inputs=json_set(submitted_inputs,'$.value.name','wrong') WHERE run_id=?1",
        "UPDATE runs SET repository_policy=lower(hex(zeroblob(32))) WHERE run_id=?1",
        "UPDATE admissions SET fingerprint=zeroblob(32) WHERE run_id=?1",
        "DELETE FROM admissions WHERE run_id=?1",
        "INSERT INTO launches(run_id,start_state,log_bytes) VALUES(?1,'intent',0)",
    ] {
        let tx = db.unchecked_transaction().unwrap();
        assert_eq!(tx.execute(damage, [&second]).unwrap(), 1);
        let mut verifier = documents::Verifier::new(&tx);
        verifier.run(&first).unwrap();
        assert_eq!(
            verifier
                .run(&second)
                .and_then(|_| verify_evidence(&tx, &second)),
            Err(Error::Storage),
            "{damage}"
        );
        verify_one(&tx, &first).unwrap();
        assert!(
            matches!(verify_one(&tx, &second), Err(Error::Storage)),
            "{damage}"
        );
        assert_eq!(verify_records(&tx, false), Err(Error::Storage), "{damage}");
        assert_eq!(verify_records(&tx, true), Err(Error::Storage), "{damage}");
        tx.rollback().unwrap();
        verify_records(db, true).unwrap();
    }
}

#[test]
fn full_checks_include_shared_and_acknowledgement_only_revisions() {
    let temp = private_directory();
    let mut store = Store::initialize(temp.path().join("state.db")).unwrap();
    let root = private_directory();
    let config = credential_config(root.path(), "Original", "scope='shared'");
    for name in ["first", "second"] {
        let id = admit(&mut store, &config, "report", name);
        store
            .connection
            .execute(
                "UPDATE runs SET phase='completed',result='interruption',dispatched=1,
             dispatched_at=1,completed_at=2 WHERE run_id=?1",
                [&id],
            )
            .unwrap();
        store.connection.execute(
            "INSERT INTO launches(run_id,start_state,log_bytes,cleanup_confirmed,review_required)
             VALUES(?1,'uncertain',0,1,1)",[&id]).unwrap();
        let review = store.review(&id).unwrap().unwrap();
        store
            .acknowledge(
                &crate::review::new_acknowledgement_id().unwrap(),
                &review,
                "Checked",
            )
            .unwrap();
    }
    REVISION_READS.set(0);
    store.check_integrity().unwrap();
    assert_eq!(REVISION_READS.take(), 1);
    assert_eq!(store.expire(i64::MAX, |_| Ok(())).unwrap(), 2);
    REVISION_READS.set(0);
    verify_records(&store.connection, false).unwrap();
    assert_eq!(REVISION_READS.take(), 0);
    store.check_integrity().unwrap();
    assert_eq!(REVISION_READS.take(), 1);
    let scope: String = store
        .connection
        .query_row(
            "SELECT json_extract(instructions,'$.value.credential.scope') FROM task_revisions",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(scope, "shared");
    let tx = replace_credential(&store.connection, r#"{"name":"vault","delivery":"file"}"#);
    assert_eq!(verify_records(&tx, true), Err(Error::Storage));
    tx.rollback().unwrap();
    for damage in [
        "UPDATE acknowledgements SET task_label=' ' WHERE rowid=2",
        "UPDATE acknowledgements SET record=json_set(record,'$.review.task_id','other') WHERE rowid=2",
        "UPDATE acknowledgements SET record=json_set(record,'$.note',' ') WHERE rowid=2",
    ] {
        let tx = store.connection.unchecked_transaction().unwrap();
        assert_eq!(tx.execute(damage, []).unwrap(), 1);
        assert_eq!(verify_records(&tx, true), Err(Error::Storage), "{damage}");
        tx.rollback().unwrap();
        verify_records(&store.connection, true).unwrap();
    }
}
