use super::{
    verification::{admit, credential_config},
    *,
};
use crate::{
    admission::Admission,
    config,
    installation::{identity, tests::private_directory},
};
use std::{collections::BTreeMap, fs};

#[test]
fn supported_prefixes_require_the_matching_format_catalog_and_complete_history() {
    with_synthetic_steps(2, || {
        let temp = private_directory();
        let path = temp.path().join("state.db");
        let store = Store::initialize(&path).unwrap();
        let id = identity(&path).unwrap();
        let db = &store.connection;
        assert_eq!(supported(&path, &id).unwrap().1, 3);
        assert!(pending(3).is_empty());
        for sql in [
            "PRAGMA application_id=1",
            "PRAGMA user_version=0x52570001",
            "PRAGMA user_version=0x52570002",
            "PRAGMA user_version=0x52570004",
            "DROP TRIGGER definition_immutable",
            "DROP TRIGGER check_arguments",
            "DROP INDEX run_label",
            "ALTER TABLE runs ADD COLUMN extra INTEGER",
            "DELETE FROM schema_history",
            "DELETE FROM schema_history WHERE rowid=2",
            "DELETE FROM schema_history WHERE rowid=3",
            "UPDATE schema_history SET checksum=zeroblob(32) WHERE rowid=2",
            "UPDATE schema_history SET step='unknown' WHERE rowid=3",
            "UPDATE schema_history SET rowid=-rowid; UPDATE schema_history SET rowid=4+rowid",
            "INSERT INTO schema_history VALUES('unexpected',zeroblob(32))",
        ] {
            let tx = db.unchecked_transaction().unwrap();
            tx.execute_batch(sql).unwrap();
            assert_eq!(compatible(&tx, &id), Err(Error::UnsupportedSchema), "{sql}");
            tx.rollback().unwrap();
        }
        assert_eq!(compatible(db, &id), Ok(3));
    });
}

#[test]
fn direct_and_incremental_upgrades_agree_with_a_fresh_installation() {
    for first in [0, 1] {
        let temp = private_directory();
        let path = temp.path().join("state.db");
        drop(Store::initialize(&path).unwrap());
        let id = identity(&path).unwrap();
        if first == 1 {
            with_synthetic_steps(1, || {
                assert_eq!(pending(1), ["test-index-1"]);
                upgrade(&path, &id, 1).unwrap();
            });
        }
        let previous = fs::read(&path).unwrap();
        with_synthetic_steps(2, || {
            assert_eq!(pending(1), ["test-index-1", "test-arguments-2"]);
            assert_eq!(pending(2), ["test-arguments-2"]);
            let (source, prefix) = supported(&path, &id).unwrap();
            assert_eq!(prefix, first + 1);
            assert!(source.execute("DELETE FROM schema_history", []).is_err());
            drop(source);
            assert_eq!(Store::open(&path).err(), Some(Error::UnsupportedSchema));
            assert_eq!(inspect(&path, &id).err(), Some(Error::UnsupportedSchema));
            assert_eq!(upgrade(&path, &[0; 32], prefix), Err(Error::Storage));
            assert_eq!(
                upgrade(&path, &id, prefix + 1),
                Err(Error::UnsupportedSchema)
            );
            assert_eq!(fs::read(&path).unwrap(), previous);
            upgrade(&path, &id, prefix).unwrap();
            let target = Store::open(&path).unwrap();
            let another = private_directory();
            let fresh = Store::initialize(another.path().join("state.db")).unwrap();
            assert_eq!(catalog(&target.connection), catalog(&fresh.connection));
            for mut store in [target, fresh] {
                let config = config::load("examples/rustward.toml").unwrap();
                let id = admit(&mut store, &config, "synthetic-report", "new");
                verify_one(&store.connection, &id).unwrap();
                store.check_integrity().unwrap();
                assert!(
                    store
                        .connection
                        .execute("UPDATE task_revisions SET instructions='{}'", [])
                        .is_err()
                );
            }
            let upgraded = fs::read(&path).unwrap();
            upgrade(&path, &id, 3).unwrap();
            assert_eq!(fs::read(&path).unwrap(), upgraded);
        });
        with_synthetic_steps(first, || {
            let bytes = fs::read(&path).unwrap();
            assert_eq!(supported(&path, &id).err(), Some(Error::UnsupportedSchema));
            assert_eq!(Store::open(&path).err(), Some(Error::UnsupportedSchema));
            assert_eq!(fs::read(&path).unwrap(), bytes);
        });
    }
}

#[test]
fn conversion_preserves_requests_gaps_credentials_and_historical_defaults() {
    let state = private_directory();
    let root = private_directory();
    let path = state.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    let original = credential_config(root.path(), "Résumé", "scope='shared'");
    let inputs = BTreeMap::from([("name".into(), "日本語".into())]);
    let mut request = || {
        let key = store.issue_key().unwrap();
        let Admission::Admitted { run_id } = store
            .admit(&key, &original, "report", &inputs, "runtime")
            .unwrap()
        else {
            panic!()
        };
        (key, run_id)
    };
    let (key, first) = request();
    let (other, expired) = request();
    store.activate_schedules(&original, 0).unwrap();
    store
        .evaluate_schedules(&original, "runtime", 60_000, false)
        .unwrap();
    store
        .evaluate_schedules(&original, "runtime", 240_000, false)
        .unwrap();
    let history = store.schedule_history("daily", None, None).unwrap();
    assert!(!history["gaps"].as_array().unwrap().is_empty());
    let renamed = credential_config(root.path(), "New label", "scope='shared'");
    let later = admit(&mut store, &renamed, "report", "later");
    let last = admit(&mut store, &renamed, "report", "last");
    for id in [&expired, &last] {
        store.cancel_queued(id).unwrap();
    }
    assert_eq!(store.expire(i64::MAX, |_| Ok(())).unwrap(), 2);
    let unused = store.issue_key().unwrap();
    let task = root.path().join("tasks/report.toml");
    let edited = fs::read_to_string(&task)
        .unwrap()
        .replace("default = 2", "default = 3")
        .replace("scope='shared'", "scope='task'");
    fs::write(task, edited).unwrap();
    let current = config::load(root.path().join("rustward.toml")).unwrap();
    let id = identity(&path).unwrap();
    let issuer = |db: &Connection| {
        db.query_row("SELECT generation,secret FROM issuer", [], |r| {
            Ok((r.get::<_, [u8; 32]>(0)?, r.get::<_, [u8; 32]>(1)?))
        })
        .unwrap()
    };
    let before = issuer(&store.connection);
    drop(store);
    with_synthetic_steps(2, || {
        upgrade(&path, &id, 1).unwrap();
        let mut store = Store::open(&path).unwrap();
        assert!(issuer(&store.connection) == before);
        assert_eq!(
            store.schedule_history("daily", None, None).unwrap(),
            history
        );
        for (id, name, label) in [(&first, "日本語", "Résumé"), (&later, "later", "New label")]
        {
            let (task, args) = documents::verify_run(&store.connection, id).unwrap();
            assert_eq!(args, ["--name", name, "2", "false"]);
            assert_eq!(
                task.credential.as_ref().unwrap().scope,
                config::Scope::Shared
            );
            assert_eq!(serde_json::to_value(task).unwrap()["label"], label);
        }
        assert_eq!(
            store.admit(&key, &current, "report", &inputs, "runtime"),
            Ok(Admission::AlreadyAdmitted { run_id: first })
        );
        assert_eq!(
            store.admit(&other, &current, "report", &inputs, "runtime"),
            Ok(Admission::HistoryRemoved { run_id: expired })
        );
        let mut explicit = inputs.clone();
        explicit.insert("count".into(), 2.into());
        assert_eq!(
            store.admit(&other, &current, "report", &explicit, "runtime"),
            Err(Error::PayloadConflict)
        );
        let Admission::Admitted { run_id } = store
            .admit(&unused, &current, "report", &inputs, "runtime")
            .unwrap()
        else {
            panic!()
        };
        let number: i64 = store
            .connection
            .query_row(
                "SELECT sequence FROM runs WHERE run_id=?1",
                [&run_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(number, 6);
        let (task, args) = documents::verify_run(&store.connection, &run_id).unwrap();
        assert_eq!(args, ["--name", "日本語", "3", "false"]);
        assert_eq!(task.credential.unwrap().scope, config::Scope::Task);
        store.check_integrity().unwrap();
    });
}

#[test]
fn failure_after_rewriting_a_run_rolls_back_the_whole_sequence() {
    let temp = private_directory();
    let path = temp.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    let config = config::load("examples/rustward.toml").unwrap();
    admit(&mut store, &config, "synthetic-report", "first");
    admit(&mut store, &config, "synthetic-report", "second");
    drop(store);
    let id = identity(&path).unwrap();
    let before = fs::read(&path).unwrap();
    with_synthetic_steps(2, || {
        let mut db = writer(&path).unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        tx.execute("UPDATE runs SET arguments='{}' WHERE sequence=2", [])
            .unwrap();
        assert_eq!(registry::apply(&tx, 1), Err(Error::Storage));
        let count: i64 = tx
            .query_row(
                "SELECT count(*) FROM runs WHERE json_extract(arguments,'$.version')=2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(registry::history(&tx), Err(Error::UnsupportedSchema));
        drop(tx);
        drop(db);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(supported(&path, &id).unwrap().1, 1);
        upgrade(&path, &id, 1).unwrap();
        assert_eq!(supported(&path, &id).unwrap().1, 3);
    });
}

#[test]
fn integrity_and_execution_checks_refuse_mixed_or_inconsistent_records() {
    let temp = private_directory();
    let path = temp.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    let config = config::load("examples/rustward.toml").unwrap();
    admit(&mut store, &config, "synthetic-report", "first");
    admit(&mut store, &config, "synthetic-report", "second");
    drop(store);
    let id = identity(&path).unwrap();
    with_synthetic_steps(2, || {
        let db = writer(&path).unwrap();
        let saved: String = db
            .query_row("SELECT arguments FROM runs WHERE sequence=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        db.execute("UPDATE runs SET arguments='{}' WHERE sequence=1", [])
            .unwrap();
        let invalid = fs::read(&path).unwrap();
        assert_eq!(upgrade(&path, &id, 1), Err(Error::Storage));
        assert_eq!(fs::read(&path).unwrap(), invalid);
        db.execute("UPDATE runs SET arguments=?1 WHERE sequence=1", [&saved])
            .unwrap();
        upgrade(&path, &id, 1).unwrap();
        let db = writer(&path).unwrap();
        for sql in [
            "UPDATE runs SET arguments=?1 WHERE sequence=1",
            "UPDATE runs SET runtime_id='other' WHERE sequence=1",
            "UPDATE runs SET arguments=json_set(arguments,'$.identity','wrong') WHERE sequence=1",
            "UPDATE runs SET arguments=json_set(arguments,'$.version',3) WHERE sequence=1",
        ] {
            let tx = db.unchecked_transaction().unwrap();
            tx.execute(
                sql,
                rusqlite::params_from_iter(sql.contains("?1").then_some(&saved)),
            )
            .unwrap();
            assert_eq!(verify_records(&tx, false), Err(Error::Storage));
            assert_eq!(verify_records(&tx, true), Err(Error::Storage));
        }
        verify_records(&db, true).unwrap();
    });
}

#[test]
fn conversion_preserves_pending_reviews_and_acknowledgement_only_definitions() {
    let state = private_directory();
    let root = private_directory();
    let path = state.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    let mut review = |scope: &str| {
        let config = credential_config(root.path(), "Original", scope);
        let id = admit(&mut store, &config, "report", "manual");
        store
            .connection
            .execute(
                "UPDATE runs SET phase='completed',result='interruption',dispatched=1,
             dispatched_at=1,completed_at=2 WHERE run_id=?1",
                [&id],
            )
            .unwrap();
        store.connection.execute(
            "INSERT INTO launches(run_id,start_state,log_bytes,cleanup_confirmed,review_required,invocation,control_group)
             VALUES(?1,'uncertain',0,1,1,?2,'/synthetic/run')",params![&id,[1u8;16]]).unwrap();
        store.review(&id).unwrap().unwrap()
    };
    let pending = review("");
    let past = review("scope='shared'");
    let key = crate::review::new_acknowledgement_id().unwrap();
    let saved = store.acknowledge(&key, &past, "Checked").unwrap();
    assert_eq!(store.expire(i64::MAX, |_| Ok(())).unwrap(), 1);
    drop(store);
    let id = identity(&path).unwrap();
    with_synthetic_steps(2, || {
        upgrade(&path, &id, 1).unwrap();
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.pending_reviews(None, 10).unwrap(), [pending]);
        assert_eq!(store.acknowledge(&key, &past, "Checked").unwrap(), saved);
        store.check_integrity().unwrap();
        let tx = store.connection.unchecked_transaction().unwrap();
        tx.execute("UPDATE acknowledgements SET record=json_set(record,'$.review.launch.identity.control_group','/')",[]).unwrap();
        assert_eq!(verify_records(&tx, true), Err(Error::Storage));
    });
}

#[test]
fn conversion_keeps_the_logical_limit_separate_from_storage_encoding() {
    let state = private_directory();
    let root = private_directory();
    let path = state.path().join("state.db");
    let mut store = Store::initialize(&path).unwrap();
    let config = credential_config(root.path(), "Label", "");
    let inputs = BTreeMap::from([("name".into(), "input".into())]);
    let size = config.admission_snapshot("report").1.len()
        + documents::encode(config.arguments("report", &inputs).unwrap())
            .unwrap()
            .len();
    let label = format!("é{}", "x".repeat(documents::LIMIT - size - 2));
    let exact = credential_config(root.path(), &label, "");
    let large = credential_config(root.path(), &format!("{label}x"), "");
    let run = admit(&mut store, &exact, "report", "input");
    let key = store.issue_key().unwrap();
    assert_eq!(
        store.admit(&key, &large, "report", &inputs, "runtime"),
        Err(Error::TooLarge)
    );
    drop(store);
    with_synthetic_steps(2, || {
        upgrade(&path, &identity(&path).unwrap(), 1).unwrap();
        let mut store = Store::open(&path).unwrap();
        assert_eq!(
            store.admit(&key, &large, "report", &inputs, "runtime"),
            Err(Error::TooLarge)
        );
        assert!(matches!(
            store.admit(&key, &exact, "report", &inputs, "runtime"),
            Ok(Admission::Admitted { .. })
        ));
        let tx = store.connection.unchecked_transaction().unwrap();
        tx.execute(
            "UPDATE runs SET task_label=task_label||'x' WHERE run_id=?1",
            [run],
        )
        .unwrap();
        assert_eq!(verify_records(&tx, true), Err(Error::Storage));
    });
}
