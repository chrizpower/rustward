use rusqlite::{
    Connection, TransactionBehavior,
    backup::{Backup, StepResult},
    params,
};
use serde::Serialize;
use std::path::Path;

use super::{Error, Store, random_bytes, schema, storage};
use crate::supervision::RunId;

#[cfg(test)]
mod tests;

pub(crate) const BATCH: i64 = 32;

pub(crate) mod cleanup;

mod released;
mod restore;
pub(super) use released::verify_acknowledged_run;
pub(crate) use released::verify_released;
pub(crate) use restore::{Decision, verify_all, verify_hold};

pub(crate) fn check_database(db: &Connection) -> Result<(), Error> {
    let result: String = db
        .query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))
        .map_err(storage)?;
    if result == "ok" {
        Ok(())
    } else {
        Err(Error::Storage)
    }
}

pub(crate) fn preserves_identity(
    original: &Connection,
    current: &Connection,
) -> Result<bool, Error> {
    let identity = |db: &Connection| -> Result<([u8; 32], [u8; 32], i64), Error> {
        db.query_row(
            "SELECT generation,secret,seq FROM issuer CROSS JOIN sqlite_sequence WHERE name='runs'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(storage)
    };
    let (generation, secret, number) = identity(original)?;
    let (new_generation, new_secret, new_number) = identity(current)?;
    Ok(generation == new_generation && secret == new_secret && number <= new_number)
}

// SQLite rollback can leave changed bytes in unused pages. Compare every
// stored value and row ID, including the high-water mark in sqlite_sequence.
pub(crate) fn same_records(original: &Connection, current: &Connection) -> rusqlite::Result<bool> {
    let mut tables = original.prepare("SELECT name FROM sqlite_schema WHERE type='table'")?;
    let names = tables.query_map([], |row| row.get::<_, String>(0))?;
    for name in names {
        let name = name?.replace('"', "\"\"");
        let sql = format!(r#"SELECT rowid,* FROM "{name}" ORDER BY rowid"#);
        let mut before = original.prepare(&sql)?;
        let mut after = current.prepare(&sql)?;
        let mut first = before.query([])?;
        let mut second = after.query([])?;
        while let Some(row) = first.next()? {
            let Some(other) = second.next()? else {
                return Ok(false);
            };
            for index in 0..row.as_ref().column_count() {
                if row.get_ref(index)? != other.get_ref(index)? {
                    return Ok(false);
                }
            }
        }
        if second.next()?.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn inspect(path: &Path) -> Result<Connection, Error> {
    schema::inspect(path, &crate::installation::identity(path)?)
}

pub(crate) fn snapshot(source: &Path, destination: &Path) -> Result<[u8; 32], Error> {
    let identity = crate::installation::identity(source)?;
    let (source, _) = schema::supported(source, &identity)?;
    let released: bool = source
        .query_row(
            "SELECT phase='released' FROM restore_control WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if !released {
        return Err(Error::RestoreRefused(
            "Finish restore review before backing up this state",
        ));
    }
    let mut target = schema::writer(destination)?;
    let backup = Backup::new(&source, &mut target).map_err(storage)?;
    match backup.step(-1).map_err(storage)? {
        StepResult::Done => {
            drop(backup);
            seal_backup(&mut target)?;
            Ok(identity)
        }
        StepResult::Locked | StepResult::Busy => Err(Error::Busy),
        _ => Err(Error::Storage),
    }
}

fn reference_database(path: &Path, backup: Option<&[u8; 32]>) -> Result<Connection, Error> {
    let Some(identity) = backup else {
        return inspect(path);
    };
    backup_database(path, identity)
}

pub(crate) fn verify_backup(path: &Path, identity: &[u8; 32]) -> Result<Connection, Error> {
    let db = backup_database(path, identity)?;
    check_database(&db)?;
    schema::verify_records(&db, true)?;
    Ok(db)
}

fn backup_database(path: &Path, identity: &[u8; 32]) -> Result<Connection, Error> {
    let (db, _) = schema::supported(path, identity)?;
    let sealed: bool = db
        .query_row(
            "SELECT phase='backup' AND closed=1 AND paused=1
                AND NOT EXISTS(SELECT 1 FROM restore_reviews WHERE decision IS NULL)
             FROM restore_control CROSS JOIN issuer CROSS JOIN dispatch_control",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if !sealed {
        return Err(Error::Storage);
    }
    Ok(db)
}

pub(crate) fn runtime_references(
    path: &Path,
    backup: Option<&[u8; 32]>,
) -> Result<Vec<String>, Error> {
    let db = reference_database(path, backup)?;
    let db = db.unchecked_transaction().map_err(storage)?;
    schema::verify_records(&db, false)?;
    let mut query = db
        .prepare(
            "SELECT DISTINCT runtime_id FROM runs LEFT JOIN launches USING(run_id)
             WHERE phase!='completed' OR review_required=1 ORDER BY runtime_id",
        )
        .map_err(storage)?;
    query
        .query_map([], |row| row.get(0))
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)
}

#[derive(Debug, Serialize)]
pub(crate) struct RepositoryReferences {
    pub policies: Vec<String>,
    pub manifests: Vec<String>,
}

pub(crate) fn checked_repository_references(
    path: &Path,
    backup: Option<&[u8; 32]>,
) -> Result<RepositoryReferences, Error> {
    let db = reference_database(path, backup)?;
    let db = db.unchecked_transaction().map_err(storage)?;
    schema::verify_records(&db, false)?;
    read_repository_references(&db)
}

pub(crate) fn repository_references(path: &Path) -> Result<RepositoryReferences, Error> {
    let db = inspect(path)?;
    let db = db.unchecked_transaction().map_err(storage)?;
    read_repository_references(&db)
}

fn read_repository_references(db: &Connection) -> Result<RepositoryReferences, Error> {
    let select = |sql| {
        db.prepare(sql)
            .map_err(storage)?
            .query_map([], |row| row.get(0))
            .map_err(storage)?
            .collect::<Result<Vec<String>, _>>()
            .map_err(storage)
    };
    let policies=select("SELECT DISTINCT repository_policy FROM runs LEFT JOIN launches USING(run_id)
        WHERE repository_policy IS NOT NULL AND (phase!='completed' OR review_required=1) ORDER BY repository_policy")?;
    let manifests=select("SELECT DISTINCT repository_manifest FROM runs JOIN launches USING(run_id)
        WHERE repository_manifest IS NOT NULL AND (phase!='completed' OR review_required=1) ORDER BY repository_manifest")?;
    if policies
        .iter()
        .chain(&manifests)
        .any(|value| !crate::config::repository::digest(value))
    {
        return Err(Error::Storage);
    }
    Ok(RepositoryReferences {
        policies,
        manifests,
    })
}

fn seal_backup(db: &mut Connection) -> Result<(), Error> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    if tx
        .execute(
            "UPDATE restore_control SET phase='backup' WHERE phase='released'",
            [],
        )
        .map_err(storage)?
        != 1
    {
        return Err(Error::InvalidTransition);
    }
    tx.execute_batch(
        "UPDATE issuer SET closed=1;
                 UPDATE dispatch_control SET paused=1;",
    )
    .map_err(storage)?;
    tx.commit().map_err(storage)
}

pub(crate) fn check_streams(
    limit: u64,
    completed: bool,
    evidence: Option<&str>,
    files: [Option<u64>; 2],
) -> Result<(), Error> {
    let bytes = files.map(Option::unwrap_or_default);
    let total = bytes[0].checked_add(bytes[1]).ok_or(Error::Storage)?;
    if total > limit || (completed && total != limit) {
        return Err(Error::OutputUnavailable);
    }
    if limit > 0
        && let Some(text) = evidence
    {
        let evidence: crate::capture::Evidence = super::documents::decode(text)?;
        if bytes
            != [
                evidence.stdout.retained_bytes,
                evidence.stderr.retained_bytes,
            ]
        {
            return Err(Error::OutputUnavailable);
        }
    }
    Ok(())
}

pub(crate) fn verify_output_except(
    db: &Connection,
    file_count: usize,
    authorized: &[&str],
    streams: impl Fn(&str) -> Result<[Option<u64>; 2], Error>,
) -> Result<(), Error> {
    let mut query = db
        .prepare(
            "SELECT runs.run_id, log_bytes, runs.phase='completed', output_evidence,
            CASE WHEN restore_control.phase='review' THEN output_bytes END
         FROM launches JOIN runs USING(run_id)
         CROSS JOIN restore_control LEFT JOIN restore_reviews
            ON restore_reviews.run_id=runs.run_id AND generation=(SELECT generation FROM issuer)",
        )
        .map_err(storage)?;
    let mut rows = query.query([]).map_err(storage)?;
    let mut matched = 0;
    while let Some(row) = rows.next().map_err(storage)? {
        let id: String = row.get(0).map_err(storage)?;
        let limit =
            u64::try_from(row.get::<_, i64>(1).map_err(storage)?).map_err(|_| Error::Storage)?;
        let completed = row.get(2).map_err(storage)?;
        let evidence: Option<String> = row.get(3).map_err(storage)?;
        let held: Option<i64> = row.get(4).map_err(storage)?;
        let files = streams(&id)?;
        matched += files.iter().flatten().count();
        if !authorized.contains(&id.as_str()) {
            check_streams(limit, completed, evidence.as_deref(), files)?;
        }
        if let Some(expected) = held
            && files.into_iter().flatten().sum::<u64>()
                != u64::try_from(expected).map_err(|_| Error::Storage)?
        {
            return Err(Error::OutputUnavailable);
        }
    }
    if matched != file_count {
        return Err(Error::OutputUnavailable);
    }
    Ok(())
}

impl Store {
    pub(crate) fn expire(
        &mut self,
        cutoff: i64,
        mut remove_files: impl FnMut(&RunId) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        self.perform(|db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let ids = {
                let mut query = tx
                    .prepare(
                        "SELECT runs.run_id FROM runs LEFT JOIN launches USING(run_id)
                     WHERE phase='completed' AND completed_at>=0 AND completed_at<=?1
                       AND ((dispatched=0 AND launches.run_id IS NULL) OR
                            (dispatched=1 AND cleanup_confirmed=1 AND review_required=0))
                     ORDER BY completed_at,sequence LIMIT ?2",
                    )
                    .map_err(storage)?;
                query
                    .query_map(params![cutoff, BATCH], |row| row.get::<_, String>(0))
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?
            };
            if ids.is_empty() {
                return Ok(0);
            }
            let batch = cleanup::Batch::authorize(&tx, &ids, true)?;
            for id in &ids {
                let run = RunId::new(id).map_err(|_| Error::Storage)?;
                remove_files(&run).map_err(|_| Error::Storage)?;
                batch.removed(&run)?;
                tx.execute("DELETE FROM launches WHERE run_id=?1", [id])
                    .map_err(|_| Error::Storage)?;
                if tx
                    .execute("DELETE FROM runs WHERE run_id=?1", [id])
                    .map_err(|_| Error::Storage)?
                    != 1
                {
                    return Err(Error::Storage);
                }
            }
            batch.commit(tx)?;
            Ok(ids.len())
        })
    }

    pub(crate) fn check_integrity(&mut self) -> Result<(), Error> {
        self.perform(|db| {
            check_database(db)?;
            verify_all(db)
        })
    }

    #[cfg(test)]
    pub(crate) fn restore_phase(&mut self) -> Result<String, Error> {
        self.perform(|db| {
            db.query_row("SELECT phase FROM restore_control WHERE id=1", [], |row| {
                row.get(0)
            })
            .map_err(storage)
        })
    }

    #[cfg(test)]
    pub(crate) fn seal_backup(&mut self) -> Result<(), Error> {
        self.perform(seal_backup)
    }

    pub(crate) fn begin_restore(
        &mut self,
        output_bytes: impl Fn(&str) -> u64,
    ) -> Result<[u8; 32], Error> {
        self.perform(|db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            if tx
                .execute(
                    "UPDATE restore_control SET phase='review' WHERE phase='backup'",
                    [],
                )
                .map_err(storage)?
                != 1
            {
                return Err(Error::InvalidTransition);
            }
            let identity = random_bytes()?;
            if tx
                .execute("UPDATE installation SET identity=?1 WHERE id=1", [identity])
                .map_err(storage)?
                != 1
            {
                return Err(Error::Storage);
            }
            tx.execute(
                "UPDATE issuer SET generation=?1,secret=?2,closed=1",
                params![random_bytes()?.as_slice(), random_bytes()?.as_slice()],
            )
            .map_err(storage)?;
            tx.execute_batch(
                "UPDATE dispatch_control SET paused=1;
                 INSERT INTO restore_reviews (generation,run_id,original_phase,original_result)
                 SELECT generation,run_id,phase,result FROM runs CROSS JOIN issuer
                 WHERE phase!='completed';",
            )
            .map_err(storage)?;
            let active = {
                let mut query = tx
                    .prepare("SELECT run_id FROM runs WHERE dispatched=1 AND phase!='completed'")
                    .map_err(storage)?;
                query
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?
            };
            for id in active {
                let bytes = i64::try_from(output_bytes(&id)).map_err(|_| Error::Storage)?;
                if tx
                    .execute(
                        "UPDATE restore_reviews SET output_bytes=?2
                         WHERE run_id=?1 AND generation=(SELECT generation FROM issuer)
                         AND ?2 <= (SELECT log_bytes FROM launches WHERE run_id=?1)",
                        params![id, bytes],
                    )
                    .map_err(storage)?
                    != 1
                {
                    return Err(Error::Storage);
                }
            }
            let generation=restore::review_generation(&tx)?;
            tx.execute(
                "UPDATE restore_reviews SET generation=?1 WHERE generation=(SELECT generation FROM issuer WHERE id=1)",
                [generation],
            ).map_err(storage)?;
            if tx.execute("UPDATE issuer SET generation=?1 WHERE id=1",[generation]).map_err(storage)? != 1 {
                return Err(Error::Storage);
            }
            tx.commit().map_err(storage)?;
            Ok(identity)
        })
    }
}
