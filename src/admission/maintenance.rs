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

const BATCH: i64 = 32;

mod restore;
pub(crate) use restore::Decision;

fn check_database(db: &Connection) -> Result<(), Error> {
    let result: String = db
        .query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))
        .map_err(storage)?;
    if result == "ok" {
        Ok(())
    } else {
        Err(Error::Storage)
    }
}

fn inspect(path: &Path) -> Result<Connection, Error> {
    schema::inspect(path, &crate::installation::identity(path)?)
}

pub(crate) fn snapshot(source: &Path, destination: &Path) -> Result<[u8; 32], Error> {
    let identity = crate::installation::identity(source)?;
    let source = schema::inspect(source, &identity)?;
    let mut target = schema::writer(destination)?;
    let backup = Backup::new(&source, &mut target).map_err(storage)?;
    match backup.step(-1).map_err(storage)? {
        StepResult::Done => Ok(identity),
        StepResult::Locked | StepResult::Busy => Err(Error::Busy),
        _ => Err(Error::Storage),
    }
}

fn reference_database(path: &Path, backup: Option<&[u8; 32]>) -> Result<Connection, Error> {
    let Some(identity) = backup else {
        return inspect(path);
    };
    let db = schema::inspect(path, identity)?;
    let sealed: bool = db
        .query_row(
            "SELECT phase='backup' FROM restore_control WHERE id=1",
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
            for id in &ids {
                remove_files(&RunId::new(id).map_err(|_| Error::Storage)?)?;
                tx.execute("DELETE FROM launches WHERE run_id=?1", [id])
                    .map_err(storage)?;
                tx.execute("DELETE FROM runs WHERE run_id=?1", [id])
                    .map_err(storage)?;
            }
            tx.commit().map_err(storage)?;
            Ok(ids.len())
        })
    }

    pub(crate) fn verify_output(
        &mut self,
        file_count: usize,
        streams: impl Fn(&str) -> [Option<u64>; 2],
    ) -> Result<(), Error> {
        self.perform(|db| {
            let mut query = db
                .prepare(
                    "SELECT run_id, log_bytes, phase='completed', output_evidence
                 FROM launches JOIN runs USING(run_id)",
                )
                .map_err(storage)?;
            let mut rows = query.query([]).map_err(storage)?;
            let mut matched = 0;
            while let Some(row) = rows.next().map_err(storage)? {
                let id: String = row.get(0).map_err(storage)?;
                let limit = u64::try_from(row.get::<_, i64>(1).map_err(storage)?)
                    .map_err(|_| Error::Storage)?;
                let completed: bool = row.get(2).map_err(storage)?;
                let files = streams(&id);
                matched += files.iter().flatten().count();
                let bytes = files.map(Option::unwrap_or_default);
                let total = bytes[0].checked_add(bytes[1]).ok_or(Error::Storage)?;
                if total > limit || (completed && total != limit) {
                    return Err(Error::OutputUnavailable);
                }
                if limit > 0
                    && let Some(text) = row.get::<_, Option<String>>(3).map_err(storage)?
                {
                    let evidence: crate::capture::Evidence = super::documents::decode(&text)?;
                    if bytes
                        != [
                            evidence.stdout.retained_bytes,
                            evidence.stderr.retained_bytes,
                        ]
                    {
                        return Err(Error::OutputUnavailable);
                    }
                }
            }
            if matched != file_count {
                return Err(Error::OutputUnavailable);
            }
            Ok(())
        })
    }

    pub(crate) fn check_integrity(&mut self) -> Result<(), Error> {
        self.perform(|db| {
            check_database(db)?;
            schema::verify_records(db, true)
        })
    }

    pub(crate) fn restore_phase(&mut self) -> Result<String, Error> {
        self.perform(|db| {
            db.query_row("SELECT phase FROM restore_control WHERE id=1", [], |row| {
                row.get(0)
            })
            .map_err(storage)
        })
    }

    pub(crate) fn seal_backup(&mut self) -> Result<(), Error> {
        self.perform(|db| {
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
        })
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
