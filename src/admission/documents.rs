use super::{Error, fingerprint, storage};
use crate::config::TaskDefinition;
use rusqlite::Connection;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) const LIMIT: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document<T> {
    version: u8,
    value: T,
}

pub(crate) fn encode<T: Serialize>(value: T) -> Result<String, Error> {
    serde_json::to_string(&Document { version: 1, value }).map_err(|_| Error::Storage)
}

pub(crate) fn decode<T: DeserializeOwned>(text: &str) -> Result<T, Error> {
    // Serde also accepts a sequence for a struct. SQLite reads the named value field.
    if !text.trim_start().starts_with('{') {
        return Err(Error::Storage);
    }
    let document: Document<T> = serde_json::from_str(text).map_err(|_| Error::Storage)?;
    if document.version != 1 {
        return Err(Error::Storage);
    }
    Ok(document.value)
}

pub(super) fn unique(db: &Connection, text: &str) -> Result<(), Error> {
    let duplicate: bool = db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM json_tree(?1) WHERE typeof(key)='text'
         GROUP BY parent,key HAVING count(*)>1)",
        )
        .map_err(storage)?
        .query_row([text], |row| row.get(0))
        .map_err(storage)?;
    if duplicate {
        return Err(Error::Storage);
    }
    Ok(())
}

fn text<'a>(row: &'a rusqlite::Row<'_>, index: usize, limit: usize) -> Result<&'a str, Error> {
    let text = row
        .get_ref(index)
        .map_err(storage)?
        .as_str()
        .map_err(|_| Error::Storage)?;
    if text.len() > limit {
        return Err(Error::Storage);
    }
    Ok(text)
}

struct Revision {
    hash: [u8; 32],
    task: TaskDefinition,
    bytes: usize,
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    pub(crate) static REVISION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Revision {
    fn read(db: &Connection, hash: [u8; 32], label: &str) -> Result<Self, Error> {
        #[cfg(all(test, target_os = "linux"))]
        REVISION_READS.set(REVISION_READS.get() + 1);
        let mut stmt = db
            .prepare_cached(
                "SELECT task_id,instructions FROM task_revisions WHERE task_revision=?1",
            )
            .map_err(storage)?;
        let mut rows = stmt.query([hash]).map_err(storage)?;
        let row = rows.next().map_err(storage)?.ok_or(Error::Storage)?;
        let task_id = text(row, 0, LIMIT)?;
        let instructions = text(row, 1, 6 * LIMIT)?;
        unique(db, instructions)?;
        let definition: Value = decode(instructions)?;
        let bytes = definition.to_string().len();
        if bytes + label.len() > LIMIT {
            return Err(Error::Storage);
        }
        let task = crate::config::archived_definition(task_id, label, definition, &hash)
            .ok_or(Error::Storage)?;
        Ok(Self { hash, task, bytes })
    }
}

pub(super) struct Verifier<'db> {
    db: &'db Connection,
    current: Option<Revision>,
}

impl<'db> Verifier<'db> {
    pub(super) fn new(db: &'db Connection) -> Self {
        Self { db, current: None }
    }

    fn definition(
        &mut self,
        hash: [u8; 32],
        label: &str,
        argument_bytes: usize,
    ) -> Result<&TaskDefinition, Error> {
        if self.current.as_ref().is_none_or(|r| r.hash != hash) {
            self.current = None;
            self.current = Some(Revision::read(self.db, hash, label)?);
        }
        let revision = self.current.as_mut().ok_or(Error::Storage)?;
        if revision.bytes + label.len() + argument_bytes > LIMIT
            || !revision.task.set_historical_label(label)
        {
            return Err(Error::Storage);
        }
        Ok(&revision.task)
    }

    pub(super) fn run(&mut self, id: &str) -> Result<(&TaskDefinition, Vec<String>), Error> {
        let db = self.db;
        let mut query = db
            .prepare_cached(
                "SELECT task_id,task_label,task_revision,submitted_inputs,arguments,
                 fingerprint,repository_policy,runtime_id,config_revision,occurrences.decision
                 FROM runs LEFT JOIN admissions USING(run_id)
                 LEFT JOIN occurrences USING(run_id) WHERE run_id=?1",
            )
            .map_err(storage)?;
        let mut rows = query.query([id]).map_err(storage)?;
        let row = rows.next().map_err(storage)?.ok_or(Error::Storage)?;
        let task_id = text(row, 0, LIMIT)?;
        let label = text(row, 1, LIMIT)?;
        let revision: [u8; 32] = row.get(2).map_err(storage)?;
        let submitted = text(row, 3, 6 * 65536)?;
        let saved = text(row, 4, 6 * LIMIT)?;
        unique(db, submitted)?;
        let inputs: BTreeMap<String, toml::Value> = decode(submitted)?;
        let runtime_id = text(row, 7, 1024)?;
        let arguments = super::schema::arguments(db, saved, &revision, runtime_id)?;
        let original: Option<[u8; 32]> = row.get(5).map_err(storage)?;
        let policy: Option<String> = row.get(6).map_err(storage)?;
        let _: [u8; 32] = row.get(8).map_err(storage)?;
        let scheduled: Option<String> = row.get(9).map_err(storage)?;
        let hash = fingerprint(task_id, &inputs).map_err(|_| Error::Storage)?;
        let task = self.definition(revision, label, encode(&arguments)?.len())?;
        if task.id != task_id
            || !matches!(
                (original.is_some(), scheduled.as_deref()),
                (true, None) | (false, Some("admitted"))
            )
            || runtime_id.is_empty()
            || id.len() != 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || original.is_some_and(|bytes| bytes.as_slice() != hash)
            || task.repository.is_some() != policy.is_some()
            || policy.is_some_and(|s| !crate::config::repository::digest(&s))
            || !task.matches_arguments(&inputs, &arguments)
        {
            return Err(Error::Storage);
        }
        Ok((task, arguments))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn acknowledgement(&mut self, id: &str) -> Result<(), Error> {
        let db = self.db;
        let mut stmt = db
            .prepare_cached(
                "SELECT task_revision,task_label FROM acknowledgements WHERE acknowledgement_id=?1",
            )
            .map_err(storage)?;
        let mut rows = stmt.query([id]).map_err(storage)?;
        let row = rows.next().map_err(storage)?.ok_or(Error::Storage)?;
        let revision = row.get(0).map_err(storage)?;
        let label = text(row, 1, LIMIT)?;
        let task = self.definition(revision, label, 0)?;
        let ack = crate::review::read_acknowledgement(db, id)?.ok_or(Error::Storage)?;
        if task.id != ack.review.task_id
            || ack.review.task_revision != revision
            || ack.review.config_revision.len() != 32
            || !super::schema::valid_evidence(&ack.review.launch, ack.review.evidence_version)
            || !ack.review.launch.review_required
            || !ack.review.launch.cleanup_confirmed
            || ack.review.state.phase != super::RunPhase::Completed
            || ack.note.trim().is_empty()
            || crate::supervision::RunId::new(id).is_err()
            || crate::supervision::RunId::new(&ack.review.run_id).is_err()
        {
            return Err(Error::Storage);
        }
        super::maintenance::verify_acknowledged_run(db, &ack.review)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn verify_run(
    db: &Connection,
    id: &str,
) -> Result<(TaskDefinition, Vec<String>), Error> {
    let mut verifier = Verifier::new(db);
    let (_, arguments) = verifier.run(id)?;
    Ok((verifier.current.ok_or(Error::Storage)?.task, arguments))
}
