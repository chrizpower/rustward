mod stop;
pub(crate) use stop::{Retry, StopState};
mod credential;
pub use credential::CredentialFile;
mod profile;
pub use profile::Profile;
use std::{os::fd::BorrowedFd, time::Duration};

pub const DEFAULT_CLEANUP_GRACE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunId(String);

impl RunId {
    pub fn new(value: &str) -> Result<Self, Error> {
        if value.len() != 64
            || !value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::InvalidRequest);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone)]
pub struct Launch {
    pub run_id: RunId,
    pub credential_file: Option<CredentialFile>,
    pub executable: String,
    pub arguments: Vec<String>,
    pub working_directory: String,
    pub cleanup_grace: Duration,
}

pub struct Output<'a> {
    pub stdout: BorrowedFd<'a>,
    pub stderr: BorrowedFd<'a>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExecutionIdentity {
    pub invocation: [u8; 16],
    pub control_group: String,
}

impl ExecutionIdentity {
    pub(crate) fn valid(&self) -> bool {
        self.invocation != [0; 16]
            && self.control_group != "/"
            && self
                .control_group
                .split('/')
                .skip(1)
                .all(|part| !part.is_empty() && part != "." && part != "..")
            && self.control_group.starts_with('/')
            && self.control_group.len() <= 4096
            && !self.control_group.contains('\0')
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProcessExit {
    Code(i32),
    Signal(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionState {
    Starting,
    Running,
    Exited,
    Stopping,
    Ended,
}

impl ExecutionState {
    pub(crate) fn accepts(self, exit: Option<&ProcessExit>, cleanup: Cleanup) -> bool {
        match self {
            Self::Starting | Self::Running => exit.is_none() && cleanup == Cleanup::Pending,
            Self::Exited | Self::Stopping => cleanup == Cleanup::Pending,
            Self::Ended => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleanup {
    Pending,
    Confirmed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observation {
    Missing,
    Uncertain,
    Known {
        identity: ExecutionIdentity,
        state: ExecutionState,
        exit: Option<ProcessExit>,
        cleanup: Cleanup,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartOutcome {
    Accepted,
    Rejected,
    Conflict,
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopMode {
    Graceful,
    Force,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    Accepted,
    Missing,
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Credential,
    InvalidRequest,
    Unavailable,
    IncompatibleManager,
    IdentityMismatch,
    CleanupPending,
}

/// The caller must durably record launch intent before calling start once.
/// Accepted means a start job was queued, not that the program executed.
pub trait Supervisor {
    fn kind(&self) -> crate::config::SupervisorKind {
        crate::config::SupervisorKind::Systemd
    }
    /// Hold an existing execution for observation and cleanup after recovery.
    /// This must not start work or treat a missing unit as cleanup evidence.
    fn reference(
        &mut self,
        _run_id: &RunId,
        _expected: Option<&ExecutionIdentity>,
    ) -> Result<(), Error> {
        Err(Error::Unavailable)
    }
    fn execution_uid(&mut self) -> Result<u32, Error> {
        Err(Error::Unavailable)
    }
    fn discard_reservation(&mut self, _id: &RunId) -> Result<(), Error> {
        Ok(())
    }
    fn reserve(&mut self, _id: &RunId) -> Result<Option<ExecutionIdentity>, Error> {
        Ok(None)
    }
    fn start_controlled(
        &mut self,
        _launch: &Launch,
        _profile: &Profile,
        _output: Output<'_>,
    ) -> Result<StartOutcome, Error> {
        Err(Error::Unavailable)
    }
    fn start_pipe(
        &mut self,
        _launch: &Launch,
        _profile: Option<&Profile>,
        _output: Output<'_>,
        _input: crate::credentials::pipe::Input,
    ) -> Result<StartOutcome, Error> {
        Ok(StartOutcome::Rejected)
    }
    fn start(&mut self, launch: &Launch, output: Output<'_>) -> Result<StartOutcome, Error>;
    fn observe(
        &mut self,
        run_id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<Observation, Error>;
    fn stop(
        &mut self,
        run_id: &RunId,
        expected: &ExecutionIdentity,
        mode: StopMode,
    ) -> Result<StopOutcome, Error>;
    fn release(&mut self, run_id: &RunId, expected: &ExecutionIdentity) -> Result<(), Error>;
}
