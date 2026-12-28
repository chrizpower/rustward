use super::{CgroupFs, Systemd, UserBus};
use crate::{
    config::{RunResources, SupervisorKind},
    credentials::pipe::Input,
    native::Native,
    supervision::*,
};

#[derive(Clone)]
pub struct SelectedSupervisor(Adapter);

#[derive(Clone)]
enum Adapter {
    Systemd(Systemd<UserBus, CgroupFs>),
    Native(Native),
}

impl SelectedSupervisor {
    pub fn open(kind: SupervisorKind, resources: RunResources) -> Result<Self, String> {
        crate::isolation::namespace::preflight()
            .map_err(|e| format!("Workload isolation unavailable: {e}"))?;
        Self::connect(kind, resources)
    }

    fn connect(kind: SupervisorKind, resources: RunResources) -> Result<Self, String> {
        Ok(Self(match kind {
            SupervisorKind::Systemd => Adapter::Systemd(
                Systemd::new(
                    UserBus::connect().map_err(|error| format!("user bus: {error:?}"))?,
                    CgroupFs::default(),
                )
                .map_err(|error| format!("systemd: {error:?}"))?
                .with_run_resources(resources)
                .isolated(),
            ),
            SupervisorKind::Native => Adapter::Native(
                Native::open(resources).map_err(|error| format!("native preflight: {error}"))?,
            ),
        }))
    }
    fn submit(
        &mut self,
        send: impl FnOnce(&mut dyn Supervisor) -> Result<StartOutcome, Error>,
    ) -> Result<StartOutcome, Error> {
        let reply = send(self.adapter());
        // The systemd adapter returns Uncertain for errors after a send attempt.
        match (&self.0, reply) {
            (Adapter::Systemd(_), Err(_)) => Ok(StartOutcome::Rejected),
            (_, reply) => reply,
        }
    }
    fn adapter(&mut self) -> &mut dyn Supervisor {
        match &mut self.0 {
            Adapter::Systemd(s) => s,
            Adapter::Native(s) => s,
        }
    }
}

impl Supervisor for SelectedSupervisor {
    fn kind(&self) -> SupervisorKind {
        match &self.0 {
            Adapter::Systemd(s) => s.kind(),
            Adapter::Native(s) => s.kind(),
        }
    }
    fn discard_reservation(&mut self, id: &RunId) -> Result<(), Error> {
        self.adapter().discard_reservation(id)
    }
    fn reserve(&mut self, id: &RunId) -> Result<Option<ExecutionIdentity>, Error> {
        self.adapter().reserve(id)
    }
    fn execution_uid(&mut self) -> Result<u32, Error> {
        self.adapter().execution_uid()
    }
    fn reference(&mut self, id: &RunId, expected: Option<&ExecutionIdentity>) -> Result<(), Error> {
        self.adapter().reference(id, expected)
    }
    fn start(&mut self, launch: &Launch, output: Output<'_>) -> Result<StartOutcome, Error> {
        self.submit(|adapter| adapter.start(launch, output))
    }
    fn start_controlled(
        &mut self,
        launch: &Launch,
        profile: &Profile,
        output: Output<'_>,
    ) -> Result<StartOutcome, Error> {
        self.submit(|adapter| adapter.start_controlled(launch, profile, output))
    }
    fn start_pipe(
        &mut self,
        launch: &Launch,
        profile: Option<&Profile>,
        output: Output<'_>,
        input: Input,
    ) -> Result<StartOutcome, Error> {
        self.submit(|adapter| adapter.start_pipe(launch, profile, output, input))
    }
    fn observe(
        &mut self,
        id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<Observation, Error> {
        self.adapter().observe(id, expected)
    }
    fn stop(
        &mut self,
        id: &RunId,
        expected: &ExecutionIdentity,
        mode: StopMode,
    ) -> Result<StopOutcome, Error> {
        self.adapter().stop(id, expected, mode)
    }
    fn release(&mut self, id: &RunId, expected: &ExecutionIdentity) -> Result<(), Error> {
        self.adapter().release(id, expected)
    }
}

#[cfg(test)]
#[path = "tests/selected.rs"]
mod tests;
