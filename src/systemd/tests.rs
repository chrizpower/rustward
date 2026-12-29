use super::*;
use std::collections::VecDeque;

struct Observer(VecDeque<Snapshot>);

impl Manager for Observer {
    fn version(&mut self) -> Result<String, ManagerError> {
        Ok("257".into())
    }
    fn start(&mut self, _: &str, _: &[(&str, Variant<'_>)]) -> Result<(), ManagerError> {
        panic!("Unexpected start")
    }
    fn snapshot(&mut self, _: &str) -> Result<Snapshot, ManagerError> {
        self.0.pop_front().ok_or(ManagerError::Missing)
    }
    fn stop(&mut self, _: &str, _: StopMode) -> Result<(), ManagerError> {
        panic!("Unexpected stop")
    }
    fn release(&mut self, _: &str) -> Result<(), ManagerError> {
        panic!("Unexpected release")
    }
}

struct Occupied;
impl Cgroups for Occupied {
    fn state(&mut self, _: &str) -> GroupState {
        GroupState::Populated
    }
}

#[test]
fn isolated_observation_requires_program_and_identity_evidence() {
    let run = RunId::new(&"e".repeat(64)).unwrap();
    let running = Snapshot {
        description: description(&run),
        transient: true,
        service_type: "exec".into(),
        invocation: vec![1; 16],
        control_group: "/synthetic".into(),
        runtime_directories: vec![],
        active_state: "active".into(),
        sub_state: "running".into(),
        job: 0,
        main_pid: u32::MAX,
        exit_timestamp: 0,
        exit_code: 0,
        exit_status: 0,
    };
    let mut missing = running.clone();
    missing.invocation.clear();
    let mut ended = running.clone();
    ended.active_state = "failed".into();
    ended.main_pid = 0;
    ended.exit_timestamp = 1;
    let manager = Observer(VecDeque::from([
        running.clone(),
        running.clone(),
        running.clone(),
        running,
        missing,
        ended.clone(),
        ended,
    ]));
    let mut unit = Systemd::new(manager, Occupied).unwrap().isolated();
    assert_eq!(unit.execution_uid(), Err(Error::Unavailable));
    assert_eq!(
        unit.manager.environment_names(),
        Err(ManagerError::Unavailable)
    );
    assert_eq!(unit.reference(&run, None), Err(Error::Unavailable));
    assert!(matches!(
        unit.observe(&run, None),
        Ok(Observation::Known {
            state: ExecutionState::Starting,
            cleanup: Cleanup::Pending,
            ..
        })
    ));
    assert_eq!(unit.observe(&run, None), Ok(Observation::Uncertain));
    assert!(matches!(
        unit.observe(&run, None),
        Ok(Observation::Known {
            state: ExecutionState::Ended,
            exit: None,
            cleanup: Cleanup::Pending,
            ..
        })
    ));
}
