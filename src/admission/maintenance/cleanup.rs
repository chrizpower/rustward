use super::{BATCH, Error, check_streams, schema, storage};
use crate::{
    admission::{KeyMac, documents},
    capture, installation,
    supervision::RunId,
};
use hmac::{KeyInit, Mac};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

mod files;
use files::{Directories, Output};

#[cfg(test)]
fn interrupt(stage: &str) {
    if std::env::var_os("RUSTWARD_TEST_INTERRUPT_CLEANUP").as_deref()
        == Some(std::ffi::OsStr::new(stage))
    {
        std::process::exit(53);
    }
}

#[derive(Serialize, Deserialize)]
struct Intent {
    expire: bool,
    runs: Vec<Removal>,
}

#[derive(Serialize, Deserialize)]
struct Removal {
    id: String,
    record: [u8; 32],
    output: Output,
}

struct Candidate {
    record: [u8; 32],
    bytes: Option<u64>,
    evidence: Option<String>,
}

fn fingerprint(row: &rusqlite::Row<'_>) -> Result<[u8; 32], Error> {
    use rusqlite::types::ValueRef;
    let mut hash = Sha256::new();
    for index in 0..row.as_ref().column_count() {
        if row.as_ref().column_name(index).map_err(storage)? == "log_bytes" {
            continue;
        }
        let value = row.get_ref(index).map_err(storage)?;
        match value {
            ValueRef::Null => hash.update([0]),
            ValueRef::Integer(number) => {
                hash.update([1]);
                hash.update(number.to_be_bytes());
            }
            ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                hash.update([if matches!(value, ValueRef::Text(_)) {
                    2
                } else {
                    3
                }]);
                hash.update((bytes.len() as u64).to_be_bytes());
                hash.update(bytes);
            }
            ValueRef::Real(_) => return Err(Error::Storage),
        }
    }
    Ok(hash.finalize().into())
}

fn candidate(db: &Connection, id: &str) -> Result<Option<Candidate>, Error> {
    let mut query = db
        .prepare(
            "SELECT runs.*,launches.*,
                phase='completed' AND completed_at>=0 AND
                ((dispatched=0 AND launches.run_id IS NULL) OR
                 (dispatched=1 AND cleanup_confirmed=1 AND review_required=0)) AS eligible
         FROM runs LEFT JOIN launches USING(run_id) WHERE run_id=?1",
        )
        .map_err(storage)?;
    let mut rows = query.query([id]).map_err(storage)?;
    let Some(row) = rows.next().map_err(storage)? else {
        return Ok(None);
    };
    if !row.get::<_, bool>("eligible").map_err(storage)? {
        return Err(Error::Storage);
    }
    schema::verify_one(db, id).map_err(|_| Error::Storage)?;
    let version = row
        .get::<_, Option<i64>>("evidence_version")
        .map_err(storage)?;
    if version.is_some_and(|version| version > 0) {
        let task: [u8; 32] = row.get("task_revision").map_err(storage)?;
        let key: String = db
            .query_row(
                "SELECT acknowledgement_id FROM acknowledgements
                 WHERE task_revision=?1 AND json_extract(record,'$.review.run_id')=?2",
                rusqlite::params![task, id],
                |r| r.get(0),
            )
            .map_err(storage)?;
        documents::Verifier::new(db)
            .acknowledgement(&key)
            .map_err(|_| Error::Storage)?;
    }
    Ok(Some(Candidate {
        record: fingerprint(row)?,
        bytes: row
            .get::<_, Option<i64>>("log_bytes")
            .map_err(storage)?
            .map(u64::try_from)
            .transpose()
            .map_err(|_| Error::Storage)?,
        evidence: row.get("output_evidence").map_err(storage)?,
    }))
}

fn key(db: &Connection, path: &Path) -> Result<KeyMac, Error> {
    let id = installation::identity(path)?;
    let (secret, generation): ([u8;32], [u8;32]) = db.query_row(
        "SELECT secret,generation FROM issuer CROSS JOIN installation CROSS JOIN restore_control
         WHERE identity=?1 AND phase='released'",
        [id], |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(storage)?;
    let mut mac = KeyMac::new_from_slice(&secret).map_err(|_| Error::Storage)?;
    mac.update(b"rustward-output-cleanup-v1");
    mac.update(&id);
    mac.update(&generation);
    Ok(mac)
}

pub(crate) fn pending(path: &Path) -> Result<bool, Error> {
    Directories::open(path)?
        .pending()
        .map_err(|_| Error::Storage)
}

#[derive(PartialEq)]
enum State {
    Pending,
    Released,
    Expired,
}

impl Intent {
    fn validate(&self, db: &Connection, dirs: &Directories) -> Result<State, Error> {
        if self.runs.is_empty() || self.runs.len() > BATCH as usize {
            return Err(Error::Storage);
        }
        let mut state = None;
        let mut intact = false;
        for saved in &self.runs {
            let id = RunId::new(&saved.id).map_err(|_| Error::Storage)?;
            let files = Output::inspect(&dirs.output, &id, saved.output.sizes())
                .map_err(|_| Error::Storage)?;
            let current = match candidate(db, &saved.id)? {
                None if self.expire && files.is_none() => State::Expired,
                Some(run) if saved.record == run.record => match run.bytes {
                    Some(0) if files.is_none() => State::Released,
                    Some(bytes) if bytes > 0 => {
                        check_streams(bytes, true, run.evidence.as_deref(), saved.output.sizes())?;
                        if let Some(files) = &files {
                            if !saved.output.accepts(files) || (intact && files != &saved.output) {
                                return Err(Error::Storage);
                            }
                            intact = true;
                        } else if intact {
                            return Err(Error::Storage);
                        }
                        State::Pending
                    }
                    _ => return Err(Error::Storage),
                },
                _ => return Err(Error::Storage),
            };
            if state.as_ref().is_some_and(|previous| *previous != current) {
                return Err(Error::Storage);
            }
            state = Some(current);
        }
        state.ok_or(Error::Storage)
    }
}

pub(crate) struct Batch {
    dirs: Directories,
    proof: bool,
}

impl Batch {
    pub(crate) fn authorize(
        tx: &Transaction<'_>,
        ids: &[String],
        expire: bool,
    ) -> Result<Self, Error> {
        if ids.is_empty() || ids.len() > BATCH as usize {
            return Err(Error::Storage);
        }
        let path = Path::new(tx.path().ok_or(Error::Storage)?);
        let dirs = Directories::open(path)?;
        let mac = key(tx, path)?;
        let previous = dirs.read(mac.clone())?;
        if let Some(intent) = &previous
            && (intent.expire != expire
                || intent.validate(tx, &dirs).map_err(|_| Error::Storage)? != State::Pending)
        {
            return Err(Error::Storage);
        }
        let mut runs = Vec::new();
        let mut retry = previous
            .as_ref()
            .into_iter()
            .flat_map(|intent| &intent.runs);
        for id in ids {
            let run = candidate(tx, id)?.ok_or(Error::Storage)?;
            let bytes = run.bytes.unwrap_or_default();
            if previous.is_some() && bytes > 0 {
                if retry.next().is_none_or(|saved| saved.id != *id) {
                    return Err(Error::Storage);
                }
                continue;
            }
            let run_id = RunId::new(id).map_err(|_| Error::Storage)?;
            let sizes = installation::retained_streams(&dirs.output, &run_id)
                .map_err(|_| Error::Storage)?;
            check_streams(bytes, true, run.evidence.as_deref(), sizes)
                .map_err(|_| Error::Storage)?;
            let files =
                Output::inspect(&dirs.output, &run_id, sizes).map_err(|_| Error::Storage)?;
            if files.as_ref().map_or([None; 2], Output::sizes) != sizes {
                return Err(Error::Storage);
            }
            if bytes > 0 {
                runs.push(Removal {
                    id: id.clone(),
                    record: run.record,
                    output: files.ok_or(Error::Storage)?,
                });
            } else if !expire || (run.bytes.is_none() && files.is_some()) {
                return Err(Error::Storage);
            }
        }
        if retry.next().is_some() {
            return Err(Error::Storage);
        }
        let proof = previous.is_some() || !runs.is_empty();
        if !runs.is_empty() {
            dirs.publish(mac, &Intent { expire, runs })
                .map_err(|_| Error::Storage)?;
        }
        Ok(Self { dirs, proof })
    }

    pub(crate) fn removed(&self, id: &RunId) -> Result<(), Error> {
        if Output::inspect(&self.dirs.output, id, [None; 2])
            .map_err(|_| Error::Storage)?
            .is_some()
        {
            return Err(Error::Storage);
        }
        Ok(())
    }

    pub(crate) fn commit(self, tx: Transaction<'_>) -> Result<(), Error> {
        tx.commit().map_err(|_| Error::Storage)?;
        if self.proof {
            #[cfg(test)]
            interrupt("committed");
            self.dirs.retire()?;
        }
        Ok(())
    }
}

pub(crate) fn release(tx: &Transaction<'_>, id: &str) -> Result<(), Error> {
    if tx
        .execute(
            "UPDATE launches SET log_bytes=0
         WHERE run_id=?1 AND log_bytes>0 AND cleanup_confirmed=1 AND review_required=0",
            [id],
        )
        .map_err(|_| Error::Storage)?
        != 1
    {
        return Err(Error::Storage);
    }
    Ok(())
}

pub(crate) fn recover(
    path: &Path,
    check: impl FnOnce(&Connection, &[&str]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut db = schema::writer(path)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let dirs = Directories::open(path)?;
    let Some(intent) = dirs.read(key(&tx, path)?)? else {
        return check(&tx, &[]);
    };
    let mut ids = Vec::new();
    if intent.validate(&tx, &dirs)? == State::Pending {
        ids.extend(intent.runs.iter().map(|run| run.id.as_str()));
    }
    check(&tx, &ids)?;
    for id in ids {
        capture::remove_output(&dirs.output, &RunId::new(id).map_err(|_| Error::Storage)?)
            .map_err(|_| Error::Storage)?;
        release(&tx, id)?;
    }
    #[cfg(test)]
    interrupt("recovered_files");
    Batch { dirs, proof: true }.commit(tx)
}
