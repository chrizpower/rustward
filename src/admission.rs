use std::{
    collections::BTreeMap,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use toml::Value;

use crate::config::Config;

pub(crate) mod documents;
#[cfg(target_os = "linux")]
pub(crate) mod maintenance;
mod manual;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod schedule;
pub(crate) mod schema;

pub(crate) fn utc_ms() -> Result<i64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .ok_or(Error::Storage)
}

type KeyMac = Hmac<Sha256>;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidKey,
    InvalidInputs,
    InvalidConfiguration,
    UnknownSchedule,
    OutputUnavailable,
    InvalidRuntime,
    TooLarge,
    PayloadConflict,
    QueueFull,
    Closed,
    Busy,
    Storage,
    Randomness,
    UnsupportedSchema,
    InvalidTransition,
    InvalidLimits,
    OwnerBusy,
    RecoveryRequires(crate::config::SupervisorKind),
    #[cfg(target_os = "linux")]
    RestoreRefused(&'static str),
    InvalidReview,
    ReviewChanged,
    NotCompleted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Admitted { run_id: String },
    AlreadyAdmitted { run_id: String },
    HistoryRemoved { run_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RunPhase {
    Queued,
    Launching,
    Running,
    CleaningUp,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RunResult {
    Cancellation,
    Success,
    Failure,
    Interruption,
    Timeout,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RunState {
    pub phase: RunPhase,
    pub result: Option<RunResult>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cancellation {
    Cancelled,
    AlreadyCancelled,
    NotFound,
    NotQueued,
}

pub(crate) fn read_run_state(
    connection: &Connection,
    run_id: &str,
) -> Result<Option<RunState>, Error> {
    let state: Option<(String, Option<String>, bool, bool, bool)> = connection.query_row(
        "SELECT phase, result, dispatched, EXISTS(SELECT 1 FROM launches WHERE launches.run_id=runs.run_id),
         EXISTS(SELECT 1 FROM launches WHERE launches.run_id=runs.run_id AND cleanup_confirmed=1)
         FROM runs WHERE run_id=?1", [run_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
    ).optional().map_err(storage)?;
    let Some((phase, result, dispatched, has_launch, cleaned)) = state else {
        return Ok(None);
    };
    let result = match result.as_deref() {
        None => None,
        Some("cancellation") => Some(RunResult::Cancellation),
        Some("success") => Some(RunResult::Success),
        Some("failure") => Some(RunResult::Failure),
        Some("interruption") => Some(RunResult::Interruption),
        Some("timeout") => Some(RunResult::Timeout),
        _ => return Err(Error::Storage),
    };
    let phase = match phase.as_str() {
        "queued" if !dispatched && !has_launch && result.is_none() => RunPhase::Queued,
        "completed" if !dispatched && !has_launch && result == Some(RunResult::Cancellation) => {
            RunPhase::Completed
        }
        "launching" if dispatched && has_launch && result.is_none() => RunPhase::Launching,
        "running" if dispatched && has_launch && result.is_none() => RunPhase::Running,
        "cleaning_up" if dispatched && has_launch && result.is_some() => RunPhase::CleaningUp,
        "completed" if dispatched && has_launch && cleaned && result.is_some() => {
            RunPhase::Completed
        }
        _ => return Err(Error::Storage),
    };
    Ok(Some(RunState { phase, result }))
}

/// Durable manual admission and retained lifecycle state.
pub struct Store {
    connection: Connection,
    failed: bool,
    safety: crate::safety::Safety,
}

fn random_bytes() -> Result<[u8; 32], Error> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::Randomness)?;
    Ok(bytes)
}

pub(crate) fn storage(error: rusqlite::Error) -> Error {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            Error::Busy
        }
        _ => Error::Storage,
    }
}

fn put_text(bytes: &mut Vec<u8>, text: &str) -> Result<(), Error> {
    if bytes.len() + 8 + text.len() > 65536 {
        return Err(Error::TooLarge);
    }
    bytes.extend_from_slice(&(text.len() as u64).to_be_bytes());
    bytes.extend_from_slice(text.as_bytes());
    Ok(())
}

fn fingerprint(
    task_id: &str,
    submitted_inputs: &BTreeMap<String, Value>,
) -> Result<Vec<u8>, Error> {
    if submitted_inputs.len() > 256 {
        return Err(Error::TooLarge);
    }
    let mut bytes = b"rustward-request-v1".to_vec();
    put_text(&mut bytes, task_id)?;
    bytes.extend_from_slice(&(submitted_inputs.len() as u64).to_be_bytes());
    for (id, value) in submitted_inputs {
        put_text(&mut bytes, id)?;
        match value {
            Value::String(text) => {
                bytes.push(b's');
                put_text(&mut bytes, text)?;
            }
            Value::Integer(number) => {
                bytes.push(b'i');
                bytes.extend_from_slice(&number.to_be_bytes());
            }
            Value::Boolean(value) => bytes.extend_from_slice(&[b'b', u8::from(*value)]),
            _ => return Err(Error::InvalidInputs),
        }
    }
    if bytes.len() > 65536 {
        return Err(Error::TooLarge);
    }
    Ok(Sha256::digest(bytes).to_vec())
}

fn decode_key(key: &str) -> Result<Vec<u8>, Error> {
    if key.len() != 194
        || key
            .bytes()
            .any(|b| !b.is_ascii_digit() && !(b'a'..=b'f').contains(&b))
    {
        return Err(Error::InvalidKey);
    }
    let bytes = hex::decode(key).map_err(|_| Error::InvalidKey)?;
    if bytes[0] != 1 {
        return Err(Error::InvalidKey);
    }
    Ok(bytes)
}

impl Store {
    #[cfg(target_os = "linux")]
    pub(crate) fn close(&mut self) {
        self.failed = true;
    }

    /// Open a dedicated database in an existing protected directory.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::open_with_safety(path, crate::safety::Safety::default())
    }

    pub fn open_with_safety(
        path: impl AsRef<Path>,
        safety: crate::safety::Safety,
    ) -> Result<Self, Error> {
        let result = Self::open_inner(path.as_ref(), safety.clone());
        if matches!(result, Err(Error::Storage)) {
            safety.state_failed();
        }
        result
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn open_for_owner(
        path: &Path,
        safety: crate::safety::Safety,
    ) -> Result<Self, Error> {
        let mut store = Self::open_maintenance(path).inspect_err(|e| {
            if *e == Error::Storage {
                safety.state_failed();
            }
        })?;
        store.safety = safety;
        Ok(store)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn verify_recovery(
        db: &Connection,
        visit: impl FnMut(&str, &crate::config::TaskDefinition) -> Result<(), Error>,
    ) -> Result<(), Error> {
        schema::verify_records_with(db, false, visit)
    }

    #[doc(hidden)]
    pub fn initialize(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        #[cfg(target_os = "linux")]
        crate::installation::initialize_fixture(path)?;
        #[cfg(not(target_os = "linux"))]
        {
            use std::{fs::File, io::Write, os::unix::fs::OpenOptionsExt};
            let id = random_bytes()?;
            File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path.with_extension("installation"))
                .and_then(|mut file| file.write_all(&id))
                .map_err(|_| Error::Storage)?;
            Self::create_bound(path, &id)?;
        }
        Self::open(path)
    }

    fn open_inner(path: &Path, safety: crate::safety::Safety) -> Result<Self, Error> {
        #[cfg(target_os = "linux")]
        let id = crate::installation::identity(path)?;
        #[cfg(not(target_os = "linux"))]
        let id: [u8; 32] = std::fs::read(path.with_extension("installation"))
            .map_err(|_| Error::Storage)?
            .try_into()
            .map_err(|_| Error::Storage)?;
        let mut store = Self::open_bound(path, &id)?;
        store.safety = safety;
        Ok(store)
    }

    pub(crate) fn perform<T>(
        &mut self,
        action: impl FnOnce(&mut Connection) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.failed {
            return Err(Error::Closed);
        }
        let result = action(&mut self.connection);
        if matches!(result, Err(Error::Storage)) {
            self.failed = true;
            self.safety.state_failed();
        }
        result
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn queue_depth(&self) -> Option<u32> {
        if self.failed || self.safety.failed() {
            return None;
        }
        self.connection
            .query_row(
                "SELECT count(*) FROM runs WHERE phase='queued'",
                [],
                |row| row.get(0),
            )
            .ok()
    }

    /// Issue an unbound key without inserting a run or admission record.
    pub fn issue_key(&mut self) -> Result<String, Error> {
        self.perform(|connection| {
            let (generation, secret): (Vec<u8>, Vec<u8>) = connection
                .query_row(
                    "SELECT generation, secret FROM issuer WHERE id=1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(storage)?;
            if generation.len() != 32 || secret.len() != 32 {
                return Err(Error::Storage);
            }
            let mut bytes = vec![1];
            bytes.extend_from_slice(&generation);
            bytes.extend_from_slice(&random_bytes()?);
            let mut mac = KeyMac::new_from_slice(&secret).unwrap();
            mac.update(&bytes);
            bytes.extend_from_slice(&mac.finalize().into_bytes());
            Ok(hex::encode(bytes))
        })
    }

    pub(crate) fn write<T>(
        &mut self,
        operation: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.perform(|db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let result = operation(&tx)?;
            tx.commit().map_err(storage)?;
            Ok(result)
        })
    }

    pub fn set_queue_limit(&mut self, limit: u32) -> Result<(), Error> {
        self.write(|tx| {
            if tx
                .execute("UPDATE issuer SET queue_limit=?1 WHERE id=1", [limit])
                .map_err(storage)?
                != 1
            {
                return Err(Error::Storage);
            }
            Ok(())
        })
    }

    pub fn set_closed(&mut self, closed: bool) -> Result<(), Error> {
        self.write(|tx| {
            if !closed
                && !tx
                    .query_row(
                        "SELECT phase='released' FROM restore_control WHERE id=1",
                        [],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(storage)?
            {
                return Err(Error::Closed);
            }
            if tx
                .execute("UPDATE issuer SET closed=?1 WHERE id=1", [closed])
                .map_err(storage)?
                != 1
            {
                return Err(Error::Storage);
            }
            Ok(())
        })
    }

    /// Read retained lifecycle state without changing the run.
    pub fn run_state(&mut self, run_id: &str) -> Result<Option<RunState>, Error> {
        self.perform(|connection| read_run_state(connection, run_id))
    }

    /// Complete a queued run with a cancellation result and preserve its admission.
    pub fn cancel_queued(&mut self, run_id: &str) -> Result<Cancellation, Error> {
        let decision = self.perform(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            match read_run_state(&transaction, run_id)? {
                None => return Ok(Cancellation::NotFound),
                Some(RunState {
                    phase: RunPhase::Completed,
                    result: Some(RunResult::Cancellation),
                }) => {
                    return Ok(Cancellation::AlreadyCancelled);
                }
                Some(RunState {
                    phase: RunPhase::Queued,
                    ..
                }) => {}
                Some(_) => return Ok(Cancellation::NotQueued),
            }
            let changed = transaction
                .execute(
                    "UPDATE runs SET phase='completed', result='cancellation',completed_at=?2
                 WHERE run_id=?1 AND phase='queued' AND result IS NULL",
                    params![run_id, utc_ms()?],
                )
                .map_err(storage)?;
            if changed != 1 {
                return Err(Error::Storage);
            }
            transaction.commit().map_err(storage)?;
            Ok(Cancellation::Cancelled)
        });
        #[cfg(target_os = "linux")]
        if matches!(decision, Ok(Cancellation::Cancelled))
            && let Some(telemetry) = self.safety.telemetry()
        {
            telemetry.queue_change(false);
            telemetry.completed(run_id, "", "cancellation", None);
        }
        decision
    }

    /// Admit a new request or return its original identity before current validation.
    pub fn admit(
        &mut self,
        key: &str,
        config: &Config,
        task_id: &str,
        submitted_inputs: &BTreeMap<String, Value>,
        runtime_id: &str,
    ) -> Result<Admission, Error> {
        self.admit_with_gate(key, config, task_id, submitted_inputs, runtime_id, false)
    }
}

fn insert_run(
    transaction: &rusqlite::Transaction<'_>,
    config: &Config,
    task_id: &str,
    submitted_inputs: &BTreeMap<String, Value>,
    runtime_id: &str,
    limit: u32,
) -> Result<String, Error> {
    if runtime_id.is_empty() || runtime_id.len() > 1024 {
        return Err(Error::InvalidRuntime);
    }
    let arguments = config
        .bounded_arguments(task_id, submitted_inputs, documents::LIMIT)
        .map_err(|_| Error::InvalidInputs)?
        .ok_or(Error::TooLarge)?;
    let (label, instructions, task_revision, config_revision) = config.admission_snapshot(task_id);
    let arguments = documents::encode(arguments)?;
    let inputs = documents::encode(submitted_inputs)?;
    let definition = format!(r#"{{"version":1,"value":{instructions}}}"#);
    if instructions.len() + label.len() + arguments.len() > documents::LIMIT {
        return Err(Error::TooLarge);
    }
    let arguments = schema::encode_arguments(transaction, arguments, task_revision, runtime_id)?;
    let count: u32 = transaction
        .query_row(
            "SELECT count(*) FROM runs WHERE phase='queued'",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if count >= limit {
        return Err(Error::QueueFull);
    }
    let inserted = transaction
        .execute(
            "INSERT INTO task_revisions VALUES(?1,?2,?3) ON CONFLICT(task_revision) DO NOTHING",
            params![task_revision, task_id, definition],
        )
        .map_err(storage)?;
    if inserted == 0 {
        let saved: String = transaction
            .query_row(
                "SELECT instructions FROM task_revisions WHERE task_revision=?1 AND task_id=?2",
                params![task_revision, task_id],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if saved != definition {
            documents::unique(transaction, &saved)?;
            if documents::decode::<serde_json::Value>(&saved)?
                != documents::decode::<serde_json::Value>(&definition)?
            {
                return Err(Error::Storage);
            }
        }
    }
    let run_id = hex::encode(random_bytes()?);
    let changed=transaction.execute(
        "INSERT INTO runs (run_id,task_id,task_label,task_revision,config_revision,submitted_inputs,arguments,runtime_id,phase,admitted_at,repository_policy)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'queued',?9,?10)",
        params![run_id,task_id,label,task_revision,config_revision,inputs,arguments,runtime_id,utc_ms()?,config.repository_policy(task_id)]
    ).map_err(storage)?;
    if changed != 1 {
        return Err(Error::Storage);
    }
    Ok(run_id)
}
