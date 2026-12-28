mod credentials;
mod group;
use crate::{
    config::{RunResources, SupervisorKind},
    credentials::pipe::Input,
    supervision::*,
};
use group::{Group, Root};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    os::{
        fd::AsRawFd,
        unix::process::{CommandExt, ExitStatusExt},
    },
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub(crate) struct Native {
    root: Root,
    runs: Arc<Mutex<BTreeMap<String, Execution>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Reserved,
    Spawning,
    Active,
}

struct Execution {
    group: Group,
    id: ExecutionIdentity,
    child: Option<Child>,
    exit: Option<ProcessExit>,
    stage: Stage,
}

fn unavailable(_: io::Error) -> Error {
    Error::Unavailable
}

impl Execution {
    fn identity(control_group: String, stamp: &str) -> ExecutionIdentity {
        let digest = Sha256::digest(format!("{control_group}\n{stamp}"));
        let mut invocation = [0; 16];
        invocation.copy_from_slice(&digest[..16]);
        ExecutionIdentity {
            invocation,
            control_group,
        }
    }
    fn new(group: Group, stage: Stage) -> Result<Self, Error> {
        let control_group = group.path();
        let stamp = group.stamp().map_err(unavailable)?;
        Ok(Self {
            group,
            id: Self::identity(control_group, &stamp),
            child: None,
            exit: None,
            stage,
        })
    }
    fn check(&self, expected: Option<&ExecutionIdentity>) -> Result<(), Error> {
        if expected.is_some_and(|id| id != &self.id) {
            return Err(Error::IdentityMismatch);
        }
        Ok(())
    }
    fn observe(&mut self) -> Result<Observation, Error> {
        if let Some(child) = &mut self.child
            && let Some(status) = child.try_wait().map_err(unavailable)?
        {
            self.exit = Some(match status.code() {
                Some(code) => ProcessExit::Code(code),
                None => ProcessExit::Signal(status.signal().ok_or(Error::Unavailable)?),
            });
            self.child = None;
        }
        let empty = self.group.empty().map_err(unavailable)?;
        let (state, cleanup) = if self.stage != Stage::Active {
            (ExecutionState::Starting, Cleanup::Pending)
        } else if let Some(child) = &self.child {
            let state = if !empty && crate::isolation::confirmed(child.id(), &self.id.control_group)
            {
                ExecutionState::Running
            } else {
                ExecutionState::Starting
            };
            (state, Cleanup::Pending)
        } else if empty {
            (ExecutionState::Ended, Cleanup::Confirmed)
        } else if self.exit.is_some() {
            (ExecutionState::Exited, Cleanup::Pending)
        } else {
            (ExecutionState::Stopping, Cleanup::Pending)
        };
        Ok(Observation::Known {
            identity: self.id.clone(),
            state,
            exit: self.exit.clone(),
            cleanup,
        })
    }
}

impl Native {
    #[cfg(test)]
    pub(crate) fn fixture(path: &std::path::Path) -> Self {
        Self {
            root: Root::fixture(path),
            runs: Arc::default(),
        }
    }
    pub(crate) fn open(resources: RunResources) -> io::Result<Self> {
        Ok(Self {
            root: Root::open(resources)?,
            runs: Arc::default(),
        })
    }

    fn register(&mut self, id: &RunId, group: Group) -> Result<Option<ExecutionIdentity>, Error> {
        let execution = Execution::new(group, Stage::Reserved)?;
        let identity = execution.id.clone();
        self.insert(id, execution)?;
        Ok(Some(identity))
    }
    fn insert(&mut self, id: &RunId, execution: Execution) -> Result<(), Error> {
        let mut runs = self.runs.lock().map_err(|_| Error::Unavailable)?;
        if runs.contains_key(id.as_str()) {
            return Err(Error::IdentityMismatch);
        }
        runs.insert(id.as_str().into(), execution);
        Ok(())
    }

    fn spawn(
        &mut self,
        launch: &Launch,
        profile: &Profile,
        output: Output<'_>,
        input: Option<Input>,
    ) -> Result<StartOutcome, Error> {
        let key = launch.run_id.as_str();
        let group = {
            let mut runs = self.runs.lock().map_err(|_| Error::Unavailable)?;
            let run = runs
                .get_mut(key)
                .filter(|run| run.stage == Stage::Reserved)
                .ok_or(Error::InvalidRequest)?;
            run.stage = Stage::Spawning;
            run.group.clone()
        };
        let start = || -> io::Result<Child> {
            let target = group.target()?;
            let parent = std::process::id();
            let directory = launch
                .credential_file
                .as_ref()
                .map(|_| credentials::create(&launch.run_id))
                .transpose()?;
            let args = crate::launcher::arguments(
                launch,
                profile,
                directory.as_deref().and_then(|path| path.to_str()),
            )
            .map_err(|_| io::Error::other("Credential unavailable"))?;
            let mut cmd = Command::new("/proc/self/exe");
            cmd.arg("launch-native")
                .args(args)
                .env_clear()
                .current_dir(&launch.working_directory)
                .stdin(input.map_or_else(Stdio::null, |i| Stdio::from(i.into_reader())))
                .stdout(output.stdout.try_clone_to_owned()?)
                .stderr(output.stderr.try_clone_to_owned()?);
            // The child must join before the parent check. Recovery can then see it
            // even if the parent dies immediately after the check.
            unsafe {
                cmd.pre_exec(move || join(&target, parent));
            }
            if let Some(path) = directory {
                cmd.env("RUNTIME_DIRECTORY", path);
            }
            cmd.spawn()
        };
        let child = start();
        let mut runs = self.runs.lock().map_err(|_| Error::Unavailable)?;
        let run = runs.get_mut(key).ok_or(Error::Unavailable)?;
        run.stage = Stage::Active;
        match child {
            Ok(child) => {
                run.child = Some(child);
                Ok(StartOutcome::Accepted)
            }
            Err(_) => {
                credentials::cleanup(&launch.run_id).map_err(unavailable)?;
                Ok(StartOutcome::Rejected)
            }
        }
    }
}

fn join(target: &std::fs::File, parent: u32) -> io::Result<()> {
    unsafe {
        if libc::write(target.as_raw_fd(), b"0".as_ptr().cast(), 1) != 1
            || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        if libc::getppid() as u32 != parent {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        Ok(())
    }
}

impl Supervisor for Native {
    fn kind(&self) -> SupervisorKind {
        SupervisorKind::Native
    }
    fn execution_uid(&mut self) -> Result<u32, Error> {
        Ok(rustix::process::geteuid().as_raw())
    }
    fn discard_reservation(&mut self, id: &RunId) -> Result<(), Error> {
        let mut runs = self.runs.lock().map_err(|_| Error::Unavailable)?;
        if let Some(run) = runs.get(id.as_str()) {
            if run.stage != Stage::Reserved {
                return Err(Error::InvalidRequest);
            }
            run.group.remove().map_err(unavailable)?;
            runs.remove(id.as_str());
            return Ok(());
        }
        match self.root.load(id) {
            Ok(group) => group.remove().map_err(unavailable),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::Unavailable),
        }
    }
    fn reserve(&mut self, id: &RunId) -> Result<Option<ExecutionIdentity>, Error> {
        let group = self.root.create(id).map_err(unavailable)?;
        self.register(id, group)
    }
    fn reference(&mut self, id: &RunId, expected: Option<&ExecutionIdentity>) -> Result<(), Error> {
        let group = self.root.load(id).map_err(unavailable)?;
        let execution = Execution::new(group, Stage::Active)?;
        execution.check(expected)?;
        if expected.is_none() && !execution.group.empty().map_err(unavailable)? {
            return Err(Error::IdentityMismatch);
        }
        self.insert(id, execution)
    }
    fn start(&mut self, _: &Launch, _: Output<'_>) -> Result<StartOutcome, Error> {
        Err(Error::InvalidRequest)
    }
    fn start_controlled(
        &mut self,
        launch: &Launch,
        profile: &Profile,
        output: Output<'_>,
    ) -> Result<StartOutcome, Error> {
        self.spawn(launch, profile, output, None)
    }
    fn start_pipe(
        &mut self,
        launch: &Launch,
        profile: Option<&Profile>,
        output: Output<'_>,
        input: Input,
    ) -> Result<StartOutcome, Error> {
        if launch.credential_file.is_some() {
            return Err(Error::InvalidRequest);
        }
        self.spawn(
            launch,
            profile.ok_or(Error::InvalidRequest)?,
            output,
            Some(input),
        )
    }
    fn observe(
        &mut self,
        id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<Observation, Error> {
        let mut runs = self.runs.lock().map_err(|_| Error::Unavailable)?;
        let run = if let Some(run) = runs.get_mut(id.as_str()) {
            run.check(expected)?;
            run
        } else {
            let group = match self.root.load(id) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Observation::Missing),
                Ok(group) if expected.is_some() => group,
                _ => return Ok(Observation::Uncertain),
            };
            let recovered = Execution::new(group, Stage::Active)?;
            recovered.check(expected)?;
            runs.entry(id.as_str().into()).or_insert(recovered)
        };
        let observed = run.observe()?;
        if matches!(
            observed,
            Observation::Known {
                cleanup: Cleanup::Confirmed,
                ..
            }
        ) {
            credentials::cleanup(id).map_err(|_| Error::CleanupPending)?;
        }
        Ok(observed)
    }
    fn stop(
        &mut self,
        id: &RunId,
        expected: &ExecutionIdentity,
        mode: StopMode,
    ) -> Result<StopOutcome, Error> {
        let runs = self.runs.lock().map_err(|_| Error::Unavailable)?;
        let run = runs.get(id.as_str()).ok_or(Error::IdentityMismatch)?;
        run.check(Some(expected))?;
        let started = run.stage == Stage::Active
            && run
                .child
                .as_ref()
                .is_none_or(|child| crate::isolation::confirmed(child.id(), &run.id.control_group));
        run.group.stop(mode).map_err(unavailable)?;
        // A signal sent before the program joins the group can miss it.
        Ok(if started {
            StopOutcome::Accepted
        } else {
            StopOutcome::Uncertain
        })
    }
    fn release(&mut self, id: &RunId, expected: &ExecutionIdentity) -> Result<(), Error> {
        let mut runs = self.runs.lock().map_err(|_| Error::Unavailable)?;
        let run = runs.get(id.as_str()).ok_or(Error::IdentityMismatch)?;
        run.check(Some(expected))?;
        if run.child.is_some() || run.stage != Stage::Active {
            return Err(Error::CleanupPending);
        }
        run.group.remove().map_err(unavailable)?;
        runs.remove(id.as_str());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
