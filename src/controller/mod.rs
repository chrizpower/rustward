//! Execution coordination. See docs/ARCHITECTURE.md.
use crate::{
    admission,
    capture::{self, Capture},
    dispatch::{self, Claim, Session},
    runtime::WorkDirectory,
    safety::Safety,
    supervision::{self, Observation, Profile, RunId, Supervisor},
};
use std::{collections::BTreeMap, path::Path, sync::Arc, thread::JoinHandle, time::Instant};

mod emergency;
mod flow;
mod preparation;
#[cfg(feature = "web-preview")]
pub(crate) mod preview;
use emergency::{Guard, Registry};
pub use preparation::Roots;
use preparation::{Preparation, Prepared};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    State(admission::Error),
    Context,
    Supervisor,
    Resources,
}
pub enum Start {
    Preparing(RunId),
    Blocked(dispatch::Block),
}
struct PendingCleanup {
    started: Instant,
    reason: &'static str,
    log: crate::telemetry::CleanupLog,
}

#[derive(serde::Serialize)]
pub(crate) struct CleanupStatus {
    reason: &'static str,
    elapsed_ms: u64,
    recovered: bool,
}

struct Run {
    id: RunId,
    preparation_thread: Option<JoinHandle<Prepared>>,
    recovery: Option<JoinHandle<Result<capture::Report, capture::CaptureError>>>,
    capture: Option<Capture>,
    work: Option<WorkDirectory>,
    final_report: Option<Result<capture::Report, capture::CaptureError>>,
    released: bool,
    access_revoked: bool,
    unit_retry: supervision::Retry,
    cleanup: Option<PendingCleanup>,
    recovered: bool,
    failure_saved: bool,
    uncertainty_saved: bool,
    last: Option<Observation>,
    worker_failed: bool,
}
impl Run {
    fn new(id: RunId) -> Self {
        Self {
            id,
            preparation_thread: None,
            recovery: None,
            capture: None,
            work: None,
            final_report: None,
            released: false,
            access_revoked: false,
            unit_retry: supervision::Retry::default(),
            cleanup: None,
            recovered: false,
            failure_saved: false,
            uncertainty_saved: false,
            last: None,
            worker_failed: false,
        }
    }
}

/// Supervisor clones must permit concurrent stop and observation calls.
pub struct Controller<S: Supervisor + Clone + Send + 'static> {
    session: Session,
    supervisor: S,
    registry: Registry,
    preparation: Arc<dyn Preparation>,
    runs: BTreeMap<String, Run>,
    // Keep stopping active while capture Drop can wait on file I/O.
    emergency: Guard,
}
impl<S: Supervisor + Clone + Send + 'static> Controller<S> {
    pub fn open(
        path: impl AsRef<Path>,
        roots: Roots,
        limits: dispatch::Limits,
        mut supervisor: S,
        safety: Safety,
    ) -> Result<Self, Error> {
        let uid = current_user()?;
        if !roots.binding(uid) {
            return Err(Error::Context);
        }
        if supervisor.execution_uid().map_err(|_| Error::Supervisor)? != uid {
            return Err(Error::Context);
        }
        let path = path.as_ref();
        let mut session = Session::open_for(path, limits, safety.clone(), supervisor.kind())
            .map_err(Error::State)?;
        session.reclaim_output = roots.logs.path() == path.with_file_name("output");
        Self::from_parts(session, supervisor, Arc::new(roots), safety)
    }
    fn from_parts(
        mut session: Session,
        mut supervisor: S,
        preparation: Arc<dyn Preparation>,
        safety: Safety,
    ) -> Result<Self, Error> {
        let registry = Registry::new(safety);
        let mut runs = BTreeMap::new();
        for (id, record, grace_period, called) in session.control_records().map_err(Error::State)? {
            if !called {
                supervisor
                    .discard_reservation(&id)
                    .map_err(|_| Error::Supervisor)?;
            }
            let reference_failed =
                called && supervisor.reference(&id, record.identity.as_ref()).is_err();
            registry.insert(
                id.clone(),
                record.identity,
                record.cleanup_confirmed,
                called,
                grace_period,
            );
            registry.update(id.as_str(), |entry| {
                entry.stop.request(Instant::now());
                entry.uncertain = reference_failed && !record.cleanup_confirmed;
            });
            let mut run = Run::new(id.clone());
            run.recovered = true;
            runs.insert(id.as_str().into(), run);
        }
        let emergency = Guard::start(supervisor.clone(), registry.clone()).map_err(|_| {
            registry.safety.fail();
            Error::Resources
        })?;
        Ok(Self {
            session,
            supervisor,
            registry,
            preparation,
            runs,
            emergency,
        })
    }
    pub(crate) fn remove_expired_files(&self, id: &RunId) -> Result<(), admission::Error> {
        self.preparation.remove_expired_files(id)
    }

    pub(crate) fn checkout_pressure(&mut self, pressure: crate::repository::Pressure) {
        Arc::get_mut(&mut self.session.checkouts)
            .expect("before dispatch")
            .pressure = pressure;
    }
    pub fn set_paused(&mut self, paused: bool) -> Result<(), Error> {
        self.session.set_paused(paused).map_err(Error::State)
    }
    pub fn run_state(&mut self, id: &str) -> Result<Option<admission::RunState>, Error> {
        self.session.run_state(id).map_err(Error::State)
    }
    pub fn record(&mut self, id: &str) -> Result<Option<dispatch::Record>, Error> {
        self.session.record(id).map_err(Error::State)
    }
    pub(crate) fn cleanup_status(&self, id: &str, now: Instant) -> Option<CleanupStatus> {
        let run = self.runs.get(id)?;
        let pending = run.cleanup.as_ref()?;
        Some(CleanupStatus {
            reason: pending.reason,
            elapsed_ms: u64::try_from(now.saturating_duration_since(pending.started).as_millis())
                .unwrap_or(u64::MAX),
            recovered: run.recovered,
        })
    }

    pub fn active_runs(&self) -> usize {
        self.runs.len()
    }
    pub(crate) fn local_cleanup_pending(&self) -> bool {
        self.runs
            .values()
            .any(|run| run.preparation_thread.is_some())
            || self
                .registry
                .snapshots()
                .iter()
                .any(|entry| entry.called && !entry.cleaned)
    }

    pub fn failed(&self) -> bool {
        self.registry.safety.failed()
    }
    pub fn cancel_active(&mut self, id: &str) -> Result<dispatch::StopDecision, Error> {
        let result = self.session.cancel_active(id).map_err(Error::State)?;
        if result == dispatch::StopDecision::Recorded {
            self.registry
                .update(id, |entry| entry.stop.request(Instant::now()));
        }
        Ok(result)
    }
    pub fn start_next(&mut self) -> Result<Start, Error> {
        self.start_next_with_credentials(&Default::default())
    }

    pub(crate) fn start_next_with_credentials(
        &mut self,
        credentials: &crate::config::Credentials,
    ) -> Result<Start, Error> {
        let permit = match self
            .session
            .claim_with_reclamation(
                credentials,
                |id| self.preparation.remove_expired_files(id),
                |name| self.preparation.select_python(name),
            )
            .map_err(Error::State)?
        {
            Claim::Blocked(block) => return Ok(Start::Blocked(block)),
            Claim::Ready(permit) => permit,
        };
        let id = permit.launch().run_id.clone();
        self.registry.insert(
            id.clone(),
            None,
            false,
            false,
            permit.launch().cleanup_grace,
        );
        let mut run = Run::new(id.clone());
        if permit.credential_denied {
            self.session
                .reject_credential(permit)
                .map_err(Error::State)?;
            run.final_report = Some(Ok(capture::Report::default()));
            self.runs.insert(id.as_str().into(), run);
            return Ok(Start::Preparing(id));
        }
        let preparation = Arc::clone(&self.preparation);
        let registry = self.registry.clone();
        let limit = self.session.limits().log_bytes_per_run;
        match std::thread::Builder::new()
            .name("rustward-prepare".into())
            .spawn(move || preparation.prepare(permit, limit, &registry))
        {
            Ok(thread) => run.preparation_thread = Some(thread),
            Err(_) => {
                self.registry.safety.fail();
                let saved = self.session.retain_unstarted(id.as_str());
                run.final_report = Some(Ok(capture::Report::default()));
                self.runs.insert(id.as_str().into(), run);
                saved.map_err(Error::State)?;
                return Err(Error::Resources);
            }
        }
        self.runs.insert(id.as_str().into(), run);
        Ok(Start::Preparing(id))
    }
    pub fn tick(&mut self, now: Instant) -> Result<(), Error> {
        if self.emergency.failed() {
            self.registry.safety.fail();
            return Err(Error::Resources);
        }
        let mut error = self.session.decide_expired(now).err().map(Error::State);
        for id in self.runs.keys().cloned().collect::<Vec<_>>() {
            let mut run = self.runs.remove(&id).unwrap();
            match self.advance(&mut run, now) {
                Ok(true) => self.registry.remove(&id),
                Ok(false) => {
                    self.runs.insert(id, run);
                }
                Err(failure) => {
                    error.get_or_insert(failure);
                    self.runs.insert(id, run);
                }
            }
        }
        error.map_or(Ok(()), Err)
    }
}
impl<S: Supervisor + Clone + Send + 'static> Drop for Controller<S> {
    fn drop(&mut self) {
        if !self.runs.is_empty() {
            self.registry.safety.fail();
        }
    }
}

fn current_user() -> Result<u32, Error> {
    use std::io::Read;
    let uid = rustix::process::geteuid().as_raw();
    if uid == 0 {
        return Err(Error::Context);
    }
    let mut text = String::new();
    std::fs::File::open("/proc/self/status")
        .and_then(|file| file.take(16_385).read_to_string(&mut text))
        .map_err(|_| Error::Context)?;
    if text.len() > 16_384 {
        return Err(Error::Context);
    }
    for name in ["CapEff:", "CapPrm:", "CapInh:", "CapAmb:"] {
        let value = text
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .ok_or(Error::Context)?;
        if u64::from_str_radix(value.trim(), 16).map_err(|_| Error::Context)? != 0 {
            return Err(Error::Context);
        }
    }
    Ok(uid)
}

struct Bound<'a, S> {
    inner: &'a mut S,
    profile: &'a Profile,
    registry: &'a Registry,
}
impl<S: Supervisor> Supervisor for Bound<'_, S> {
    fn kind(&self) -> crate::config::SupervisorKind {
        self.inner.kind()
    }
    fn reserve(
        &mut self,
        id: &RunId,
    ) -> Result<Option<supervision::ExecutionIdentity>, supervision::Error> {
        if self.inner.execution_uid() != Ok(self.profile.execution_uid()) {
            self.registry.safety.fail();
            return Err(supervision::Error::IdentityMismatch);
        }
        self.inner.reserve(id)
    }
    fn discard_reservation(&mut self, id: &RunId) -> Result<(), supervision::Error> {
        self.inner.discard_reservation(id)
    }
    fn start_pipe(
        &mut self,
        launch: &supervision::Launch,
        _: Option<&Profile>,
        output: supervision::Output<'_>,
        input: crate::credentials::pipe::Input,
    ) -> Result<supervision::StartOutcome, supervision::Error> {
        self.registry
            .update(launch.run_id.as_str(), |entry| entry.called = true);
        self.inner
            .start_pipe(launch, Some(self.profile), output, input)
    }
    fn start(
        &mut self,
        launch: &supervision::Launch,
        output: supervision::Output<'_>,
    ) -> Result<supervision::StartOutcome, supervision::Error> {
        self.registry
            .update(launch.run_id.as_str(), |entry| entry.called = true);
        self.inner.start_controlled(launch, self.profile, output)
    }
    fn observe(
        &mut self,
        id: &RunId,
        expected: Option<&supervision::ExecutionIdentity>,
    ) -> Result<Observation, supervision::Error> {
        self.inner.observe(id, expected)
    }
    fn stop(
        &mut self,
        id: &RunId,
        expected: &supervision::ExecutionIdentity,
        mode: supervision::StopMode,
    ) -> Result<supervision::StopOutcome, supervision::Error> {
        self.inner.stop(id, expected, mode)
    }
    fn release(
        &mut self,
        id: &RunId,
        expected: &supervision::ExecutionIdentity,
    ) -> Result<(), supervision::Error> {
        self.inner.release(id, expected)
    }
}

#[cfg(test)]
pub(crate) mod tests;
