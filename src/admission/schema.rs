use super::{Error, Store, documents, random_bytes, read_run_state, storage};
use crate::config::TaskDefinition;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{fs::File, os::unix::fs::OpenOptionsExt, path::Path, time::Duration};

mod registry;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use registry::with_synthetic_steps;
pub(super) use registry::{arguments, encode_arguments};
#[cfg(target_os = "linux")]
pub(crate) use registry::{pending, upgrade};

const APPLICATION: i64 = 0x52575351;

pub(crate) fn connect(path: &Path, mode: OpenFlags) -> Result<Connection, Error> {
    if path.as_os_str().is_empty() || path == Path::new(":memory:") {
        return Err(Error::Storage);
    }
    let db = Connection::open_with_flags(
        path,
        mode | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    db.busy_timeout(Duration::from_secs(5)).map_err(storage)?;
    db.pragma_update(None, "foreign_keys", true)
        .map_err(storage)?;
    if !db
        .pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
        .map_err(storage)?
    {
        return Err(Error::Storage);
    }
    Ok(db)
}

pub(crate) fn writer(path: &Path) -> Result<Connection, Error> {
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.pragma_update(None, "synchronous", "EXTRA")
        .map_err(storage)?;
    if db
        .pragma_query_value(None, "synchronous", |r| r.get::<_, i64>(0))
        .map_err(storage)?
        != 3
        || db
            .pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
            .map_err(storage)?
            != "delete"
    {
        return Err(Error::Storage);
    }
    Ok(db)
}

fn catalog(db: &Connection) -> Result<[u8; 32], Error> {
    let mut hash = Sha256::new();
    let mut query = db
        .prepare("SELECT type,name,tbl_name,coalesce(sql,'') FROM sqlite_schema ORDER BY type,name")
        .map_err(storage)?;
    let mut rows = query.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        for i in 0..4 {
            let bytes = row
                .get_ref(i)
                .map_err(storage)?
                .as_bytes()
                .map_err(|_| Error::Storage)?;
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
    }
    Ok(hash.finalize().into())
}

fn compatible(db: &Connection, id: &[u8; 32]) -> Result<usize, Error> {
    if db
        .pragma_query_value(None, "application_id", |row| row.get::<_, i64>(0))
        .map_err(storage)?
        != APPLICATION
        || db
            .pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
            .map_err(storage)?
            != "delete"
    {
        return Err(Error::UnsupportedSchema);
    }
    let prefix = registry::history(db)?;
    let valid:bool=db.query_row("SELECT
        EXISTS(SELECT 1 FROM installation WHERE id=1 AND identity=?1)
        AND EXISTS(SELECT 1 FROM issuer WHERE id=1 AND length(generation)=32 AND length(secret)=32)
        AND EXISTS(SELECT 1 FROM dispatch_control WHERE id=1)
        AND EXISTS(SELECT 1 FROM restore_control WHERE id=1) AND EXISTS(SELECT 1 FROM schedule_control WHERE id=1)
        AND (SELECT count(*) FROM sqlite_sequence)=1
        AND EXISTS(SELECT 1 FROM sqlite_sequence WHERE name='runs' AND typeof(seq)='integer'
            AND seq>=coalesce((SELECT max(sequence) FROM runs),0)
            AND (seq>0 OR (NOT EXISTS(SELECT 1 FROM admissions) AND NOT EXISTS(SELECT 1 FROM occurrences WHERE run_id IS NOT NULL))))
        AND NOT EXISTS(SELECT 1 FROM schedule_state WHERE checkpoint_ms<0 OR checkpoint_ms%60000!=0)",
        [id],|r|r.get(0)).map_err(storage)?;
    if !valid {
        return Err(Error::Storage);
    }
    #[cfg(target_os = "linux")]
    super::maintenance::verify_released(db, false)?;
    Ok(prefix)
}

pub(crate) fn check(db: &Connection, id: &[u8; 32]) -> Result<(), Error> {
    if compatible(db, id)? != registry::current() {
        return Err(Error::UnsupportedSchema);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn supported(path: &Path, id: &[u8; 32]) -> Result<(Connection, usize), Error> {
    let mut db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = db.transaction().map_err(storage)?;
    let prefix = compatible(&tx, id)?;
    tx.commit().map_err(storage)?;
    Ok((db, prefix))
}

#[cfg(target_os = "linux")]
pub(crate) fn inspect(path: &Path, id: &[u8; 32]) -> Result<Connection, Error> {
    let db = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check(&db, id)?;
    Ok(db)
}

pub(crate) fn verify_records(db: &Connection, full: bool) -> Result<(), Error> {
    verify_records_with(db, full, |_, _| Ok(()))
}

#[cfg(target_os = "linux")]
pub(super) fn verify_one(db: &Connection, id: &str) -> Result<TaskDefinition, Error> {
    let (task, _) = documents::verify_run(db, id)?;
    verify_evidence(db, id)?;
    Ok(task)
}

#[cfg(target_os = "linux")]
pub(super) fn valid_evidence(record: &crate::dispatch::Record, version: i64) -> bool {
    (!record.review_required || version > 0)
        && record.identity.as_ref().is_none_or(|v| v.valid())
        && record.output_evidence.as_ref().is_none_or(|v| {
            v.valid()
                && v.retained_bytes()
                    .is_some_and(|bytes| record.log_bytes == 0 || bytes == record.log_bytes)
        })
        && record
            .repository_commit
            .as_ref()
            .is_none_or(|v| matches!(v.len(), 40 | 64) && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn verify_evidence(db: &Connection, id: &str) -> Result<(), Error> {
    read_run_state(db, id)?.ok_or(Error::Storage)?;
    #[cfg(target_os = "linux")]
    if let Some(record) = crate::dispatch::read_record(db, id)? {
        let (possible, version, manifest): (bool, i64, Option<String>) = db
            .query_row(
                "SELECT start_possible,evidence_version,repository_manifest
                 FROM launches WHERE run_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(storage)?;
        if !valid_evidence(&record, version)
            || (possible
                && record.supervisor == crate::config::SupervisorKind::Native
                && record.identity.is_none())
            || record.repository_commit.is_some() != manifest.is_some()
            || manifest.is_some_and(|v| !crate::config::repository::digest(&v))
        {
            return Err(Error::Storage);
        }
    }
    Ok(())
}

pub(crate) fn verify_records_with(
    db: &Connection,
    full: bool,
    visit: impl FnMut(&str, &TaskDefinition) -> Result<(), Error>,
) -> Result<(), Error> {
    verify_selection(db, full, false, visit)
}

#[cfg(target_os = "linux")]
pub(super) fn verify_reviewed(
    db: &Connection,
    visit: impl FnMut(&str, &TaskDefinition) -> Result<(), Error>,
) -> Result<(), Error> {
    verify_selection(db, false, true, visit)
}

fn verify_selection(
    db: &Connection,
    full: bool,
    reviewed: bool,
    mut visit: impl FnMut(&str, &TaskDefinition) -> Result<(), Error>,
) -> Result<(), Error> {
    let sql = if full {
        "SELECT task_revision,run_id,0 FROM runs
         UNION ALL SELECT task_revision,acknowledgement_id,1 FROM acknowledgements
         ORDER BY task_revision"
    } else {
        "SELECT task_revision,run_id,0 FROM (
             SELECT run_id FROM runs WHERE phase!='completed'
             UNION SELECT run_id FROM launches WHERE review_required=1
             UNION SELECT run_id FROM restore_reviews JOIN runs USING(run_id)
                WHERE ?1 AND generation=(SELECT generation FROM issuer WHERE id=1)
         ) LEFT JOIN runs USING(run_id) ORDER BY task_revision"
    };
    let mut query = db.prepare(sql).map_err(storage)?;
    let mut rows = if full {
        query.query([])
    } else {
        query.query([reviewed])
    }
    .map_err(storage)?;
    let mut verifier = documents::Verifier::new(db);
    while let Some(row) = rows.next().map_err(storage)? {
        let id: String = row.get(1).map_err(storage)?;
        if row.get::<_, bool>(2).map_err(storage)? {
            #[cfg(target_os = "linux")]
            verifier.acknowledgement(&id)?;
        } else {
            let (task, _) = verifier.run(&id)?;
            verify_evidence(db, &id)?;
            visit(&id, task)?;
        }
    }
    let invalid: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runs CROSS JOIN occurrences USING(run_id)
        WHERE phase='queued' GROUP BY schedule_id HAVING count(*)>1)",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if invalid {
        return Err(Error::Storage);
    }
    if full {
        verify_history(db)?;
    }
    Ok(())
}

fn verify_history(db: &Connection) -> Result<(), Error> {
    let invalid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)
        OR (SELECT seq FROM sqlite_sequence WHERE name='runs') <
           (SELECT count(*) FROM admissions)+(SELECT count(*) FROM occurrences WHERE decision='admitted')
        OR EXISTS(SELECT run_id,evidence_version,task_revision FROM launches JOIN runs USING(run_id)
                  WHERE review_required=0 AND evidence_version>0
                  EXCEPT SELECT json_extract(record,'$.review.run_id'),
                     json_extract(record,'$.review.evidence_version'),task_revision FROM acknowledgements)
        OR EXISTS(SELECT 1 FROM task_revisions t WHERE NOT EXISTS
          (SELECT 1 FROM runs WHERE task_revision=t.task_revision) AND NOT EXISTS
          (SELECT 1 FROM acknowledgements WHERE task_revision=t.task_revision))
        OR EXISTS(SELECT 1 FROM admissions WHERE request_key NOT GLOB '01*' OR request_key GLOB '*[^a-f0-9]*' OR run_id GLOB '*[^a-f0-9]*')
        OR EXISTS(SELECT 1 FROM occurrences WHERE due_ms<0 OR due_ms%60000!=0 OR length(run_id)!=64 OR run_id GLOB '*[^a-f0-9]*')
        OR EXISTS(SELECT 1 FROM restore_reviews WHERE length(run_id)!=64 OR run_id GLOB '*[^a-f0-9]*' OR trim(note)='')
        OR EXISTS(SELECT 1 FROM schedule_gaps WHERE after_ms>through_ms OR through_ms<0)",[],|r|r.get(0)).map_err(storage)?;
    if invalid {
        return Err(Error::Storage);
    }
    #[cfg(target_os = "linux")]
    super::maintenance::verify_released(db, true)?;
    Ok(())
}

impl Store {
    pub(crate) fn create_bound(path: &Path, id: &[u8; 32]) -> Result<Self, Error> {
        File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| Error::Storage)?;
        let mut db = writer(path)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        registry::apply(&tx, 0)?;
        tx.pragma_update(None, "application_id", APPLICATION)
            .map_err(storage)?;
        tx.execute("INSERT INTO installation VALUES(1,?1)", [id])
            .map_err(storage)?;
        tx.execute(
            "INSERT INTO issuer VALUES(1,?1,?2,100,0)",
            params![random_bytes()?, random_bytes()?],
        )
        .map_err(storage)?;
        check(&tx, id)?;
        tx.commit().map_err(storage)?;
        Ok(Self {
            connection: db,
            failed: false,
            safety: Default::default(),
        })
    }

    pub(crate) fn open_bound(path: &Path, id: &[u8; 32]) -> Result<Self, Error> {
        Self::open_checked(path, id, true)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn open_maintenance(path: &Path) -> Result<Self, Error> {
        Self::open_maintenance_bound(path, &crate::installation::identity(path)?)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn open_maintenance_bound(path: &Path, id: &[u8; 32]) -> Result<Self, Error> {
        Self::open_checked(path, id, false)
    }

    fn open_checked(path: &Path, id: &[u8; 32], records: bool) -> Result<Self, Error> {
        let mut db = writer(path)?;
        let tx = db.transaction().map_err(storage)?;
        check(&tx, id)?;
        if records {
            verify_records(&tx, false)?;
        }
        tx.commit().map_err(storage)?;
        Ok(Self {
            connection: db,
            failed: false,
            safety: Default::default(),
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::installation::{identity, tests::private_directory};

    #[test]
    fn writer_settings_and_inspection_are_independent() {
        let temp = private_directory();
        let path = temp.path().join("state.db");
        let store = Store::initialize(&path).unwrap();
        let id = identity(&path).unwrap();
        for db in [store.connection, writer(&path).unwrap()] {
            assert_eq!(
                db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                3
            );
            assert_eq!(
                db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "delete"
            );
            assert!(db.execute("INSERT INTO launches(run_id,start_state,log_bytes) VALUES('missing','intent',0)",[]).is_err());
        }
        let before = std::fs::read(&path).unwrap();
        let db = inspect(&path, &id).unwrap();
        assert!(db.execute("DELETE FROM issuer", []).is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn losing_the_counter_after_retention_blocks_reopen() {
        let temp = private_directory();
        let path = temp.path().join("state.db");
        let mut store = Store::initialize(&path).unwrap();
        let config = crate::config::load("examples/rustward.toml").unwrap();
        let key = store.issue_key().unwrap();
        let super::super::Admission::Admitted { run_id } = store
            .admit(
                &key,
                &config,
                "synthetic-report",
                &std::collections::BTreeMap::from([("name".into(), "test".into())]),
                "runtime",
            )
            .unwrap()
        else {
            panic!()
        };
        store.cancel_queued(&run_id).unwrap();
        store.expire(i64::MAX, |_| Ok(())).unwrap();
        store
            .connection
            .execute("DELETE FROM sqlite_sequence", [])
            .unwrap();
        drop(store);
        assert!(matches!(Store::open(path), Err(Error::Storage)));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod verification;

#[cfg(all(test, target_os = "linux"))]
mod migrations;
