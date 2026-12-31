//! Durable dispatch and launch recovery. See docs/ARCHITECTURE.md.
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::telemetry::Event;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{
    admission::{Error, RunState, Store, storage, utc_ms},
    supervision::{Launch, Output, RunId, StartOutcome, Supervisor},
};

mod evidence;
pub(crate) mod owner;
mod preflight;
mod retention;
mod runtime;
pub use preflight::LaunchFailure;
pub use runtime::{PrepareError, PreparedPermit};
mod stopping;
pub use evidence::Record;
pub(crate) use evidence::read as read_record;
pub use stopping::{StopDecision, StopReason, Times};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub active_runs: u32,
    pub log_bytes_per_run: u64,
    pub retained_log_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            active_runs: 1,
            log_bytes_per_run: 10 * 1024 * 1024,
            retained_log_bytes: 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Block {
    Paused,
    ReviewRequired,
    ExecutionCapacity,
    LogCapacity,
    Empty,
}

pub enum Claim {
    Ready(Permit),
    Blocked(Block),
}

/// One-use launch permission. Dropping it never returns the run to the queue.
pub struct Permit {
    pub(crate) supervisor: crate::config::SupervisorKind,
    pub(crate) credential_denied: bool,
    pub(crate) pipe: Option<Box<crate::supervision::CredentialFile>>,
    pub(crate) input: Option<crate::credentials::pipe::Input>,
    pub(crate) deadline: Option<Instant>,
    owner: Arc<owner::DispatchLock>,
    launch: Box<Launch>,
    runtime_id: Box<str>,
    pub(crate) repository: Option<Box<RepositoryRun>>,
    pub(crate) python_environment: Option<Box<PythonEnvironmentRun>>,
}
pub(crate) type PythonSelection = Result<crate::runtime::python::Selection, crate::runtime::Error>;

pub(crate) struct PythonEnvironmentRun {
    pub name: String,
    pub selection: PythonSelection,
}
pub(crate) struct RepositoryRun {
    pub definition: crate::config::Repository,
    pub policy: String,
    pub checkout: Option<crate::repository::Checkout>,
    pub deadline: Option<Instant>,
    pub failure: Option<crate::repository::Failure>,
    pub protection: Arc<crate::repository::Protection>,
}
impl Permit {
    pub fn launch(&self) -> &Launch {
        &self.launch
    }
    pub(crate) fn set_directory(&mut self, path: String) {
        self.launch.working_directory = path;
    }
    pub(crate) fn set_executable(&mut self, path: String) {
        self.launch.executable = path;
    }
    pub fn runtime_id(&self) -> &str {
        &self.runtime_id
    }
}

pub struct Session {
    supervisor: crate::config::SupervisorKind,
    store: Store,
    pub(crate) reclaim_output: bool,
    owner: Arc<owner::DispatchLock>,
    limits: Limits,
    safety: crate::safety::Safety,
    active: BTreeMap<String, stopping::ActiveRun>,
    pub(crate) checkouts: Arc<crate::repository::Protection>,
}

impl Session {
    pub(crate) fn control_records(
        &mut self,
    ) -> Result<Vec<(crate::supervision::RunId, Record, Duration, bool)>, Error> {
        let ids: Vec<_> = self.active.keys().cloned().collect();
        let mut records = Vec::new();
        for id in ids {
            let active = &self.active[&id];
            let grace_period = active.grace_period;
            let called = active.start_called;
            let record = self.record(&id)?.ok_or(Error::Storage)?;
            records.push((
                crate::supervision::RunId::new(&id).map_err(|_| Error::Storage)?,
                record,
                grace_period,
                called,
            ));
        }
        Ok(records)
    }
    pub(crate) fn limits(&self) -> Limits {
        self.limits
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<(), Error> {
        self.store.write(|connection| {
            let changed = connection
                .execute("UPDATE dispatch_control SET paused=?1 WHERE id=1", [paused])
                .map_err(storage)?;
            if changed != 1 {
                return Err(Error::Storage);
            }
            Ok(())
        })
    }

    pub fn run_state(&mut self, run_id: &str) -> Result<Option<RunState>, Error> {
        self.store.run_state(run_id)
    }

    /// Reserve an execution slot and the full output limit for the oldest queued run.
    pub fn claim_next(&mut self) -> Result<Claim, Error> {
        self.claim(&Default::default(), None, |_| {
            Err(crate::runtime::Error::Missing)
        })
    }

    pub(crate) fn claim_with_reclamation(
        &mut self,
        credentials: &crate::config::Credentials,
        mut remove_output: impl FnMut(&RunId) -> Result<(), Error>,
        select_python: impl FnOnce(&str) -> PythonSelection,
    ) -> Result<Claim, Error> {
        self.claim(
            credentials,
            self.reclaim_output
                .then_some(&mut remove_output as &mut retention::RemoveOutput<'_>),
            select_python,
        )
    }

    fn claim(
        &mut self,
        credentials: &crate::config::Credentials,
        mut remove_output: Option<&mut retention::RemoveOutput<'_>>,
        select_python: impl FnOnce(&str) -> PythonSelection,
    ) -> Result<Claim, Error> {
        if self.safety.failed() {
            return Err(Error::Closed);
        }
        let limits = self.limits;
        let owner = Arc::clone(&self.owner);
        let mut timing = None;
        let claimed = self.store.perform(|connection| loop {
            if self.safety.failed() { return Err(Error::Closed); }
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let paused: bool = transaction.query_row("SELECT paused FROM dispatch_control WHERE id=1", [], |r| r.get(0)).map_err(storage)?;
            if paused { return Ok(Claim::Blocked(Block::Paused)); }
            let review: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM launches WHERE review_required=1)", [], |r| r.get(0)).map_err(storage)?;
            if review { return Ok(Claim::Blocked(Block::ReviewRequired)); }
            let active: u32 = transaction.query_row("SELECT count(*) FROM runs WHERE dispatched=1 AND phase!='completed'", [], |r| r.get(0)).map_err(storage)?;
            if active >= limits.active_runs { return Ok(Claim::Blocked(Block::ExecutionCapacity)); }
            let used: i64 = transaction.query_row("SELECT COALESCE(sum(log_bytes),0) FROM launches", [], |r| r.get(0)).map_err(storage)?;
            let used = u64::try_from(used).map_err(|_| Error::Storage)?;
            let Some(available) = limits.retained_log_bytes.checked_sub(limits.log_bytes_per_run) else {
                return Ok(Claim::Blocked(Block::LogCapacity));
            };
            let bytes_to_free = used.saturating_sub(available) as i64;
            if bytes_to_free > 0 && remove_output.is_none() {
                return Ok(Claim::Blocked(Block::LogCapacity));
            }
            let row: Option<(String, String, Option<String>)> = transaction.query_row(
                "SELECT run_id,runtime_id,repository_policy FROM runs WHERE phase='queued' ORDER BY sequence LIMIT 1",
                [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().map_err(storage)?;
            let Some((run_id, runtime_id,policy)) = row else {
                return Ok(Claim::Blocked(Block::Empty));
            };
            let (task,arguments)=crate::admission::documents::verify_run(&transaction,&run_id)?;
            let cleanup = if bytes_to_free > 0 {
                let Some((batch, more)) = retention::reclaim(
                    &transaction, bytes_to_free, remove_output.as_deref_mut().ok_or(Error::Storage)?
                )? else {
                    return Ok(Claim::Blocked(Block::LogCapacity));
                };
                if more {
                    batch.commit(transaction)?;
                    continue;
                }
                Some(batch)
            } else {
                let path = Path::new(transaction.path().ok_or(Error::Storage)?);
                if crate::admission::maintenance::cleanup::pending(path)? {
                    return Err(Error::Storage);
                }
                None
            };
            if self.safety.failed() {
                return Err(Error::Closed);
            }
            let now = Instant::now();
            let active = stopping::ActiveRun::new(now, Some(task.timeout_seconds), task.cleanup_grace_seconds)?;
            let deadline = active.deadline;
            timing = Some((run_id.clone(), active));
            let (credential_file, pipe, credential_denied) = match task.credential {
                None => (None, None, false),
                Some(credential) if credential.scope == crate::config::Scope::Shared
                    && !credentials.permits(&credential.name, &task.id) => (None, None, true),
                Some(credential) => {
                    use crate::{config::Scope, supervision::CredentialFile};
                    let source = match credential.scope {
                        Scope::Task => CredentialFile::new(&task.id, &credential.name),
                        Scope::Shared => CredentialFile::shared(&credential.name),
                    }
                        .map_err(|_| Error::Storage)?;
                    match credential.delivery {
                        crate::config::Delivery::File => (Some(source), None, false),
                        crate::config::Delivery::Stdin => (None, Some(source), false),
                    }
                }
            };
            let python_environment = task.python_environment.map(|name| {
                let selection = select_python(&name);
                Box::new(PythonEnvironmentRun { name, selection })
            });
            let python_version = python_environment.as_ref().and_then(|environment|
                environment.selection.as_ref().ok().map(|selection| &selection.version));
            let launch = Launch { credential_file, run_id: RunId::new(&run_id).map_err(|_| Error::Storage)?, executable: task.executable,
                working_directory: task.working_directory.unwrap_or_default(), arguments, cleanup_grace: Duration::from_secs(task.cleanup_grace_seconds.into()) };
            let write_error = |e| if cleanup.is_some() { Error::Storage } else { storage(e) };
            let changed = transaction.execute("UPDATE runs SET phase='launching', dispatched=1,dispatched_at=?2 WHERE run_id=?1 AND phase='queued'", params![run_id,utc_ms()?]).map_err(write_error)?;
            if changed != 1 { return Err(Error::Storage); }
            transaction.execute("INSERT INTO launches (run_id,start_state,log_bytes,python_environment_version,supervisor,start_possible) VALUES (?1,'intent',?2,?3,?4,0)", params![run_id, limits.log_bytes_per_run as i64,python_version,self.supervisor.name()]).map_err(write_error)?;
            let repository = match (task.repository, policy) {
                (Some(definition), Some(policy)) if definition.valid() && crate::config::repository::digest(&policy) => {
                    Some(Box::new(RepositoryRun { definition, policy, deadline, checkout: None, failure: None, protection:self.checkouts.clone() }))
                }
                (None, None) => None,
                _ => return Err(Error::Storage),
            };
            if let Some(batch) = cleanup {
                batch.commit(transaction)?;
            } else {
                transaction.commit().map_err(storage)?;
            }
            return Ok(Claim::Ready(Permit {credential_denied,pipe:pipe.map(Box::new),input:None,deadline,supervisor:self.supervisor,owner,launch:Box::new(launch),runtime_id:runtime_id.into_boxed_str(),repository,python_environment}));
        });
        if matches!(&claimed, Ok(Claim::Ready(_))) {
            let (id, active) = timing.unwrap();
            if let Some(telemetry) = self.safety.telemetry() {
                telemetry.queue_change(false);
                telemetry.log(Event::new("dispatch_committed", "execution").run(&id));
            }
            self.active.insert(id, active);
        }
        claimed
    }

    /// Call start once after commit. The caller must first verify the retained
    /// runtime and prepare bounded output capture. No retry follows any reply.
    pub fn start(
        &mut self,
        permit: Permit,
        supervisor: &mut impl Supervisor,
        output: Output<'_>,
    ) -> Result<StartOutcome, Error> {
        if self.safety.failed() {
            return Err(Error::Closed);
        }
        if supervisor.kind() != self.supervisor || !Arc::ptr_eq(&permit.owner, &self.owner) {
            return Err(Error::InvalidTransition);
        }
        if permit.credential_denied {
            self.reject_credential(permit)?;
            return Ok(StartOutcome::Rejected);
        }
        let run_id = permit.launch.run_id.as_str();
        if self
            .active
            .get(run_id)
            .is_some_and(|active| active.expired(Instant::now()))
        {
            self.decide_stop(run_id, StopReason::Timeout)?;
            return Err(Error::Closed);
        }
        self.store.write(|connection| {
            let review: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM launches WHERE review_required=1)",
                    [],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            if review {
                return Err(Error::Closed);
            }
            let ready: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs JOIN launches USING(run_id)
                WHERE run_id=?1 AND phase='launching' AND start_state='intent')",
                    [run_id],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            if !ready || permit.repository.as_ref().is_some_and(|repo|repo.checkout.is_none())
                || (permit.python_environment.is_some() && !crate::runtime::normal_absolute(Path::new(&permit.launch.executable))) {
                return Err(Error::InvalidTransition);
            }
            if let Some(checkout) = permit.repository.as_ref().and_then(|repo|repo.checkout.as_ref()) {
                let changed = connection.execute("UPDATE launches SET repository_commit=?1,repository_manifest=?2 WHERE run_id=?3 AND repository_commit IS NULL",params![checkout.commit,checkout.manifest,run_id]).map_err(storage)?;
                if changed != 1 {return Err(Error::InvalidTransition);}
            }
            Ok(())
        })?;
        if permit.pipe.is_none() || permit.input.is_some() {
            let reserved = supervisor
                .reserve(&permit.launch.run_id)
                .map_err(|_| Error::Storage)?;
            if reserved.is_none() && self.supervisor == crate::config::SupervisorKind::Native {
                return Err(Error::Storage);
            }
            if let Some(identity) = reserved {
                if !identity.valid() {
                    return Err(Error::Storage);
                }
                self.store.write(|db| {
                    let changed=db.execute("UPDATE launches SET invocation=?2,control_group=?3,start_possible=1 WHERE run_id=?1 AND start_possible=0 AND invocation IS NULL AND start_state='intent'", params![run_id,identity.invocation.as_slice(),identity.control_group]).map_err(storage)?;
                    if changed!=1 {return Err(Error::Storage);}
                    Ok(())
                })?;
                self.active
                    .get_mut(run_id)
                    .ok_or(Error::InvalidTransition)?
                    .identity = Some(identity);
            } else {
                self.store.write(|db| {
                    let changed=db.execute("UPDATE launches SET start_possible=1 WHERE run_id=?1 AND start_possible=0 AND start_state='intent'", [run_id]).map_err(storage)?;
                    if changed!=1 {return Err(Error::Storage);}
                    Ok(())
                })?;
            }
        }
        let fault = self.safety.failed();
        if fault || permit.deadline.is_some_and(|limit| Instant::now() >= limit) {
            self.decide_stop(
                run_id,
                if fault {
                    StopReason::Storage
                } else {
                    StopReason::Timeout
                },
            )?;
            if self
                .active
                .get(run_id)
                .is_some_and(|run| run.identity.is_some())
            {
                supervisor
                    .discard_reservation(&permit.launch.run_id)
                    .map_err(|_| Error::Storage)?;
            }
            return Err(Error::Closed);
        }
        self.active
            .get_mut(run_id)
            .ok_or(Error::InvalidTransition)?
            .start_called = true;
        let outcome = match (permit.pipe, permit.input) {
            (None, None) => supervisor.start(&permit.launch, output),
            (Some(_), Some(input)) => supervisor.start_pipe(&permit.launch, None, output, input),
            _ => Ok(StartOutcome::Rejected),
        }
        .unwrap_or(StartOutcome::Uncertain);
        let saved = self.store.perform(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let (state, result, cleanup, review) = match outcome {
                StartOutcome::Accepted => ("accepted", None, false, false),
                StartOutcome::Rejected => ("rejected", Some("failure"), true, false),
                StartOutcome::Conflict => ("conflict", Some("interruption"), false, true),
                StartOutcome::Uncertain => ("uncertain", Some("interruption"), false, true),
            };
            let changed = transaction
                .execute(
                    "UPDATE launches SET start_state=?1,cleanup_confirmed=?2,review_required=?3
                WHERE run_id=?4 AND start_state='intent'",
                    params![state, cleanup, review, run_id],
                )
                .map_err(storage)?;
            if changed != 1 {
                return Err(Error::Storage);
            }
            if let Some(result) = result {
                let changed = transaction
                    .execute(
                        "UPDATE runs SET phase='cleaning_up',result=?1 WHERE run_id=?2",
                        params![result, run_id],
                    )
                    .map_err(storage)?;
                if changed != 1 {
                    return Err(Error::Storage);
                }
            }
            transaction.commit().map_err(storage)
        });
        if saved.is_err() {
            self.store.close();
            self.safety.fail();
        }
        saved?;
        if let Some(telemetry) = self.safety.telemetry() {
            let reason = match outcome {
                StartOutcome::Accepted => "accepted",
                StartOutcome::Rejected => "rejected",
                StartOutcome::Conflict => "conflict",
                StartOutcome::Uncertain => "uncertain",
            };
            telemetry.log(
                Event::new("launch_reply", "execution")
                    .run(run_id)
                    .reason(reason),
            );
        }
        if outcome == StartOutcome::Rejected {
            self.active.get_mut(run_id).unwrap().cleaned = true;
        }
        Ok(outcome)
    }
}
