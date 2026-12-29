mod bus;
mod cgroup;
mod program;

pub use bus::UserBus;
pub use cgroup::CgroupFs;

use crate::{config::RunResources, supervision::*};
use std::path::{Component, Path};
use zbus::{Fd, Variant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagerError {
    Missing,
    Conflict,
    Rejected,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub description: String,
    pub transient: bool,
    pub service_type: String,
    pub invocation: Vec<u8>,
    pub control_group: String,
    pub runtime_directories: Vec<String>,
    pub active_state: String,
    pub sub_state: String,
    pub job: u32,
    pub main_pid: u32,
    pub exit_timestamp: u64,
    pub exit_code: i32,
    pub exit_status: i32,
}

/// Systemd transport boundary. Implementations must read fresh properties.
pub trait Manager {
    fn reference(&mut self, _name: &str) -> Result<(), ManagerError> {
        Err(ManagerError::Unavailable)
    }
    fn environment_names(&mut self) -> Result<Vec<String>, ManagerError> {
        Err(ManagerError::Unavailable)
    }
    fn authenticated_uid(&mut self) -> Result<u32, ManagerError> {
        Err(ManagerError::Unavailable)
    }
    fn version(&mut self) -> Result<String, ManagerError>;
    fn start(&mut self, name: &str, properties: &[(&str, Variant<'_>)])
    -> Result<(), ManagerError>;
    fn snapshot(&mut self, name: &str) -> Result<Snapshot, ManagerError>;
    /// The flag is true only when Type=exec starts the program directly.
    fn snapshot_for_observation(&mut self, name: &str) -> Result<(Snapshot, bool), ManagerError> {
        self.snapshot(name).map(|snapshot| (snapshot, false))
    }
    fn stop(&mut self, name: &str, mode: StopMode) -> Result<(), ManagerError>;
    fn release(&mut self, name: &str) -> Result<(), ManagerError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupState {
    Empty,
    Absent,
    Populated,
    Unknown,
}

impl GroupState {
    fn has_no_processes(self) -> bool {
        matches!(self, Self::Empty | Self::Absent)
    }
}

pub trait Cgroups {
    fn state(&mut self, path: &str) -> GroupState;
}

#[derive(Clone)]
pub struct Systemd<M, C> {
    manager: M,
    cgroups: C,
    isolated: bool,
    run_resources: RunResources,
}

impl<M: Manager, C: Cgroups> Systemd<M, C> {
    pub fn new(mut manager: M, cgroups: C) -> Result<Self, Error> {
        let version = manager.version().map_err(|_| Error::Unavailable)?;
        let major = version
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap_or("");
        if major.parse::<u32>().ok().is_none_or(|v| v < 257) {
            return Err(Error::IncompatibleManager);
        }
        Ok(Self {
            manager,
            cgroups,
            isolated: false,
            run_resources: RunResources::default(),
        })
    }

    pub(crate) fn isolated(mut self) -> Self {
        self.isolated = true;
        self
    }
    pub fn with_run_resources(mut self, limits: RunResources) -> Self {
        self.run_resources = limits;
        self
    }

    fn identity(
        &self,
        run_id: &RunId,
        snapshot: &Snapshot,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<Option<ExecutionIdentity>, Error> {
        if snapshot.description != description(run_id)
            || !snapshot.transient
            || snapshot.service_type != "exec"
        {
            return Err(Error::IdentityMismatch);
        }
        let invocation: [u8; 16] = match snapshot.invocation.as_slice().try_into() {
            Ok(value) if value != [0; 16] => value,
            _ => return Ok(None),
        };
        if let Some(expected) = expected {
            if expected.invocation != invocation
                || !valid_group(&expected.control_group)
                || (!snapshot.control_group.is_empty()
                    && snapshot.control_group != expected.control_group)
            {
                return Err(Error::IdentityMismatch);
            }
            return Ok(Some(expected.clone()));
        }
        if !valid_group(&snapshot.control_group) {
            return Ok(None);
        }
        Ok(Some(ExecutionIdentity {
            invocation,
            control_group: snapshot.control_group.clone(),
        }))
    }
}

fn unit_name(run_id: &RunId) -> String {
    format!("rustward-run-{}.service", run_id.as_str())
}
fn credential_directory(run_id: &RunId) -> String {
    format!("rustward-credentials-{}", run_id.as_str())
}

fn user_directory(uid: u32, directory: &str) -> String {
    format!("/run/user/{uid}/{directory}")
}

fn credential_cleanup(run_id: &RunId, snapshot: &Snapshot) -> bool {
    if snapshot.runtime_directories.is_empty() {
        return true;
    }
    let directory = credential_directory(run_id);
    snapshot.runtime_directories == [directory.as_str()]
        && std::fs::symlink_metadata(user_directory(
            rustix::process::geteuid().as_raw(),
            &directory,
        ))
        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
}

fn description(run_id: &RunId) -> String {
    format!("Rustward run {}", run_id.as_str())
}

fn valid_group(path: &str) -> bool {
    path.starts_with('/')
        && path != "/"
        && !path.contains('\0')
        && path
            .split('/')
            .skip(1)
            .all(|p| !p.is_empty() && p != "." && p != "..")
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

impl<M: Manager, C: Cgroups> Systemd<M, C> {
    fn start_unit(
        &mut self,
        launch: &Launch,
        output: Output<'_>,
        profile: Option<&Profile>,
        input: Option<crate::credentials::pipe::Input>,
    ) -> Result<StartOutcome, Error> {
        let valid_path = |text: &str| Path::new(text).is_absolute() && !text.contains('\0');
        if !valid_path(&launch.executable)
            || !valid_path(&launch.working_directory)
            || launch.arguments.len() > 65536
            || launch.arguments.iter().any(|a| a.contains('\0'))
            || launch.arguments.iter().map(String::len).sum::<usize>()
                + launch.executable.len()
                + launch.working_directory.len()
                > 1024 * 1024
            || launch.cleanup_grace.as_micros() == 0
            || launch.cleanup_grace.as_micros() > u64::MAX as u128
        {
            return Err(Error::InvalidRequest);
        }
        let directory = credential_directory(&launch.run_id);
        let absolute_directory;
        let mut argv = Vec::new();
        if let Some(profile) = profile {
            if profile.launcher().is_empty() {
                return Err(Error::InvalidRequest);
            }
            argv.push(profile.launcher());
            if self.isolated {
                argv.push("--isolated");
            }
            absolute_directory = user_directory(profile.execution_uid(), &directory);
            match crate::launcher::arguments(launch, profile, Some(&absolute_directory)) {
                Ok(args) => argv.extend(args),
                Err(message) => {
                    let _ = rustix::io::write(output.stderr, message);
                    return Ok(StartOutcome::Rejected);
                }
            }
        } else {
            if launch.credential_file.is_some() {
                return Err(Error::InvalidRequest);
            }
            argv.push(launch.executable.as_str());
            argv.extend(launch.arguments.iter().map(String::as_str));
        }
        let label = description(&launch.run_id);
        let mut properties = vec![
            ("Description", Variant::from(label.as_str())),
            ("Type", Variant::from("exec")),
            ("Restart", Variant::from("no")),
            ("RemainAfterExit", Variant::from(true)),
            ("AddRef", Variant::from(true)),
            ("KillMode", Variant::from("control-group")),
            ("SendSIGKILL", Variant::from(true)),
            (
                "TimeoutStopUSec",
                Variant::from(launch.cleanup_grace.as_micros() as u64),
            ),
            (
                "WorkingDirectory",
                Variant::from(launch.working_directory.as_str()),
            ),
            (
                "ExecStartEx",
                Variant::new(vec![(
                    profile.map_or(launch.executable.as_str(), Profile::launcher),
                    argv,
                    vec!["no-env-expand"],
                )]),
            ),
            (
                "StandardOutputFileDescriptor",
                Variant::from(Fd::from(output.stdout)),
            ),
            (
                "StandardErrorFileDescriptor",
                Variant::from(Fd::from(output.stderr)),
            ),
        ];
        let reader = input.map(crate::credentials::pipe::Input::into_reader);
        if let Some(reader) = &reader {
            use std::os::fd::AsFd;
            properties.push((
                "StandardInputFileDescriptor",
                Variant::from(Fd::from(reader.as_fd())),
            ));
        } else {
            properties.push(("StandardInput", Variant::from("null")));
        }
        if launch.credential_file.is_some() {
            properties.push(("RuntimeDirectory", Variant::new(vec![directory])));
            properties.push(("RuntimeDirectoryMode", Variant::from(0o700_u32)));
        }
        if let Some(memory) = self.run_resources.memory_max_bytes {
            properties.push(("MemoryMax", Variant::from(memory.get())));
        }
        if let Some(tasks) = self.run_resources.tasks_max {
            properties.push(("TasksMax", Variant::from(u64::from(tasks.get()))));
        }
        if let Some(percent) = self.run_resources.cpu_quota_percent {
            let usec_per_second = u64::from(percent.get()) * 10_000;
            properties.push(("CPUQuotaPerSecUSec", Variant::from(usec_per_second)));
        }
        let unset = if profile.is_some() {
            let mut names = self
                .manager
                .environment_names()
                .map_err(|_| Error::Unavailable)?;
            if names.len() > 4096
                || names.iter().map(String::len).sum::<usize>() > 1024 * 1024
                || names
                    .iter()
                    .any(|name| name.is_empty() || name.contains(['=', '\0']))
            {
                return Err(Error::InvalidRequest);
            }
            names.extend(
                [
                    "RUSTWARD_WORK_DIRECTORY",
                    "LD_PRELOAD",
                    "LD_LIBRARY_PATH",
                    "LD_AUDIT",
                    "LD_DEBUG",
                    "LD_DEBUG_OUTPUT",
                    "GLIBC_TUNABLES",
                    "GCONV_PATH",
                    "LOCPATH",
                    "NLSPATH",
                    "MALLOC_TRACE",
                    "MALLOC_CONF",
                    "MALLOC_CHECK_",
                    "MALLOC_PERTURB_",
                ]
                .into_iter()
                .map(str::to_owned),
            );
            names.sort();
            names.dedup();
            names
        } else {
            vec![]
        };
        if profile.is_some() {
            properties.push(("NoNewPrivileges", Variant::from(true)));
            properties.push(("CapabilityBoundingSet", Variant::from(0_u64)));
            properties.push(("AmbientCapabilities", Variant::from(0_u64)));
            properties.push((
                "UnsetEnvironment",
                Variant::new(unset.iter().map(String::as_str).collect::<Vec<_>>()),
            ));
        }
        Ok(
            match self.manager.start(&unit_name(&launch.run_id), &properties) {
                Ok(()) => StartOutcome::Accepted,
                Err(ManagerError::Rejected) => StartOutcome::Rejected,
                Err(ManagerError::Conflict) => StartOutcome::Conflict,
                Err(_) => StartOutcome::Uncertain,
            },
        )
    }

    fn observe_unit(
        &mut self,
        run_id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<(Observation, GroupState), Error> {
        const UNCERTAIN: (Observation, GroupState) = (Observation::Uncertain, GroupState::Unknown);
        let name = unit_name(run_id);
        let mut retained = expected.cloned();
        for _ in 0..3 {
            let (before, direct) = match self.manager.snapshot_for_observation(&name) {
                Ok(snapshot) => snapshot,
                Err(ManagerError::Missing) => {
                    return Ok((Observation::Missing, GroupState::Unknown));
                }
                Err(_) => return Err(Error::Unavailable),
            };
            let Some(identity) = self.identity(run_id, &before, retained.as_ref())? else {
                return Ok(UNCERTAIN);
            };
            retained = Some(identity.clone());
            let group = self.cgroups.state(&identity.control_group);
            let started = (direct && !self.isolated)
                || (before.active_state == "active"
                    && before.sub_state == "running"
                    && before.main_pid != 0
                    && group == GroupState::Populated
                    && if self.isolated {
                        crate::isolation::confirmed(before.main_pid, &identity.control_group)
                    } else {
                        program::started(before.main_pid, &identity.control_group, run_id)
                    });
            let (after, still_direct) = match self.manager.snapshot_for_observation(&name) {
                Ok(snapshot) => snapshot,
                Err(_) => return Ok(UNCERTAIN),
            };
            if self.identity(run_id, &after, Some(&identity))?.is_none() {
                return Ok(UNCERTAIN);
            }
            if before != after || direct != still_direct {
                continue;
            }
            let state = match before.active_state.as_str() {
                "activating" => ExecutionState::Starting,
                "active" if before.sub_state == "running" && before.main_pid > 0 => {
                    if started {
                        ExecutionState::Running
                    } else {
                        ExecutionState::Starting
                    }
                }
                "active" if before.sub_state == "exited" && before.exit_timestamp > 0 => {
                    ExecutionState::Exited
                }
                "inactive" | "failed" => ExecutionState::Ended,
                "deactivating" => ExecutionState::Stopping,
                _ => return Ok(UNCERTAIN),
            };
            let exit = if before.exit_timestamp == 0 {
                None
            } else {
                match before.exit_code {
                    1 => Some(ProcessExit::Code(before.exit_status)),
                    2 | 3 => Some(ProcessExit::Signal(before.exit_status)),
                    _ => None,
                }
            };
            let cleanup = if state == ExecutionState::Ended
                && before.job == 0
                && before.main_pid == 0
                && group.has_no_processes()
                && credential_cleanup(run_id, &before)
            {
                Cleanup::Confirmed
            } else {
                Cleanup::Pending
            };
            return Ok((
                Observation::Known {
                    identity,
                    state,
                    exit,
                    cleanup,
                },
                group,
            ));
        }
        Ok(UNCERTAIN)
    }
}

impl<M: Manager, C: Cgroups> Supervisor for Systemd<M, C> {
    fn reference(
        &mut self,
        run_id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<(), Error> {
        let name = unit_name(run_id);
        let before = self
            .manager
            .snapshot(&name)
            .map_err(|_| Error::Unavailable)?;
        let identity = self
            .identity(run_id, &before, expected)?
            .ok_or(Error::IdentityMismatch)?;
        self.manager
            .reference(&name)
            .map_err(|_| Error::Unavailable)?;
        let after = self
            .manager
            .snapshot(&name)
            .map_err(|_| Error::Unavailable)?;
        self.identity(run_id, &after, Some(&identity))?
            .ok_or(Error::IdentityMismatch)?;
        Ok(())
    }
    fn execution_uid(&mut self) -> Result<u32, Error> {
        self.manager
            .authenticated_uid()
            .map_err(|_| Error::Unavailable)
    }
    fn start(&mut self, launch: &Launch, output: Output<'_>) -> Result<StartOutcome, Error> {
        self.start_unit(launch, output, None, None)
    }
    fn start_controlled(
        &mut self,
        launch: &Launch,
        profile: &Profile,
        output: Output<'_>,
    ) -> Result<StartOutcome, Error> {
        if self.execution_uid()? != profile.execution_uid() {
            return Err(Error::IdentityMismatch);
        }
        self.start_unit(launch, output, Some(profile), None)
    }
    fn start_pipe(
        &mut self,
        launch: &Launch,
        profile: Option<&Profile>,
        output: Output<'_>,
        input: crate::credentials::pipe::Input,
    ) -> Result<StartOutcome, Error> {
        let profile = profile.ok_or(Error::InvalidRequest)?;
        if self.execution_uid()? != profile.execution_uid() || launch.credential_file.is_some() {
            return Err(Error::InvalidRequest);
        }
        self.start_unit(launch, output, Some(profile), Some(input))
    }

    fn observe(
        &mut self,
        run_id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<Observation, Error> {
        self.observe_unit(run_id, expected)
            .map(|(observation, _)| observation)
    }

    fn stop(
        &mut self,
        run_id: &RunId,
        expected: &ExecutionIdentity,
        mode: StopMode,
    ) -> Result<StopOutcome, Error> {
        let mode = match self.observe_unit(run_id, Some(expected))? {
            (Observation::Missing, _) => return Ok(StopOutcome::Missing),
            (Observation::Uncertain, _) => return Ok(StopOutcome::Uncertain),
            (
                Observation::Known {
                    state: ExecutionState::Exited,
                    ..
                },
                group,
            ) if group.has_no_processes() => StopMode::Graceful,
            (Observation::Known { .. }, _) => mode,
        };
        Ok(match self.manager.stop(&unit_name(run_id), mode) {
            Ok(()) => StopOutcome::Accepted,
            Err(ManagerError::Missing) => StopOutcome::Missing,
            Err(_) => StopOutcome::Uncertain,
        })
    }

    fn release(&mut self, run_id: &RunId, expected: &ExecutionIdentity) -> Result<(), Error> {
        if !matches!(
            self.observe(run_id, Some(expected))?,
            Observation::Known {
                cleanup: Cleanup::Confirmed,
                ..
            }
        ) {
            return Err(Error::CleanupPending);
        }
        self.manager
            .release(&unit_name(run_id))
            .map_err(|_| Error::Unavailable)
    }
}

#[cfg(test)]
mod tests;
