use super::*;
use crate::{
    admission::{Admission, RunPhase, RunResult, Store},
    dispatch::{Block, Limits},
    supervision::*,
};
use preparation::{Failure, Prepared};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

mod emergency;
mod failures;
mod lifecycle;
pub(crate) mod native;
mod setup;

#[derive(Default)]
struct State {
    kind: crate::config::SupervisorKind,
    pipes: Vec<RunId>,
    launches: Vec<Launch>,
    references: Vec<(String, Option<ExecutionIdentity>)>,
    profiles: Vec<Profile>,
    writers: BTreeMap<String, (File, File)>,
    observations: BTreeMap<String, Observation>,
    stops: Vec<(String, StopMode)>,
    released: Vec<String>,
    reject: Option<StartOutcome>,
    uid: Option<u32>,
    release_failure: bool,
    stop_response: Option<StopOutcome>,
    panic_stop: bool,
}
#[derive(Clone, Default)]
pub(crate) struct Fake(Arc<Mutex<State>>);
fn identity() -> ExecutionIdentity {
    ExecutionIdentity {
        invocation: [1; 16],
        control_group: "/synthetic/run".into(),
    }
}
fn known(ended: bool) -> Observation {
    Observation::Known {
        identity: identity(),
        state: if ended {
            ExecutionState::Ended
        } else {
            ExecutionState::Running
        },
        exit: ended.then_some(ProcessExit::Code(0)),
        cleanup: if ended {
            Cleanup::Confirmed
        } else {
            Cleanup::Pending
        },
    }
}
impl Supervisor for Fake {
    fn kind(&self) -> crate::config::SupervisorKind {
        self.0.lock().unwrap().kind
    }
    fn reserve(&mut self, _: &RunId) -> Result<Option<ExecutionIdentity>, supervision::Error> {
        Ok((self.kind() == crate::config::SupervisorKind::Native).then(identity))
    }
    fn start_pipe(
        &mut self,
        launch: &Launch,
        profile: Option<&Profile>,
        output: Output<'_>,
        input: crate::credentials::pipe::Input,
    ) -> Result<StartOutcome, supervision::Error> {
        use std::io::Read;
        let mut reader = input.into_reader();
        let mut byte = [0];
        reader.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [42]);
        assert_eq!(reader.read(&mut byte).unwrap(), 0);
        self.0.lock().unwrap().pipes.push(launch.run_id.clone());
        self.start_controlled(launch, profile.unwrap(), output)
    }

    fn reference(
        &mut self,
        id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<(), supervision::Error> {
        self.0
            .lock()
            .unwrap()
            .references
            .push((id.as_str().into(), expected.cloned()));
        Ok(())
    }
    fn execution_uid(&mut self) -> Result<u32, supervision::Error> {
        Ok(self.0.lock().unwrap().uid.unwrap_or(1000))
    }
    fn start(&mut self, _: &Launch, _: Output<'_>) -> Result<StartOutcome, supervision::Error> {
        panic!("uncontrolled start")
    }
    fn start_controlled(
        &mut self,
        launch: &Launch,
        profile: &Profile,
        output: Output<'_>,
    ) -> Result<StartOutcome, supervision::Error> {
        let mut state = self.0.lock().unwrap();
        state.launches.push(launch.clone());
        state.profiles.push(profile.clone());
        let reply = state.reject.unwrap_or(StartOutcome::Accepted);
        if reply != StartOutcome::Rejected {
            let mut out = File::from(output.stdout.try_clone_to_owned().unwrap());
            let mut err = File::from(output.stderr.try_clone_to_owned().unwrap());
            out.write_all(b"synthetic output").unwrap();
            err.write_all(b"synthetic error").unwrap();
            state
                .writers
                .insert(launch.run_id.as_str().into(), (out, err));
            state
                .observations
                .insert(launch.run_id.as_str().into(), known(false));
        }
        Ok(reply)
    }
    fn observe(
        &mut self,
        id: &RunId,
        expected: Option<&ExecutionIdentity>,
    ) -> Result<Observation, supervision::Error> {
        let state = self.0.lock().unwrap();
        let observed = state
            .observations
            .get(id.as_str())
            .cloned()
            .unwrap_or(Observation::Missing);
        if let (Some(expected), Observation::Known { identity, .. }) = (expected, &observed) {
            assert_eq!(expected, identity);
        }
        Ok(observed)
    }
    fn stop(
        &mut self,
        id: &RunId,
        expected: &ExecutionIdentity,
        mode: StopMode,
    ) -> Result<StopOutcome, supervision::Error> {
        assert_eq!(expected, &identity());
        let mut state = self.0.lock().unwrap();
        state.stops.push((id.as_str().into(), mode));
        let panic_stop = state.panic_stop;
        let response = state.stop_response.unwrap_or(StopOutcome::Accepted);
        drop(state);
        assert!(!panic_stop, "synthetic supervisor panic");
        Ok(response)
    }
    fn release(
        &mut self,
        id: &RunId,
        expected: &ExecutionIdentity,
    ) -> Result<(), supervision::Error> {
        assert_eq!(expected, &identity());
        let mut state = self.0.lock().unwrap();
        if state.release_failure {
            return Err(supervision::Error::Unavailable);
        }
        state.released.push(id.as_str().into());
        state.writers.remove(id.as_str());
        Ok(())
    }
}
struct Prepare {
    output_root: PathBuf,
    hold: AtomicBool,
    entered: AtomicBool,
    hold_after_capture: AtomicBool,
    failure: Mutex<Option<Failure>>,
}
impl Preparation for Prepare {
    fn prepare(&self, permit: dispatch::Permit, limit: u64, registry: &Registry) -> Prepared {
        self.entered.store(true, Ordering::Release);
        while self.hold.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let failure = self.failure.lock().unwrap().take();
        if matches!(
            failure,
            Some(Failure::Capture(capture::SetupError::Storage))
                | Some(Failure::Runtime(dispatch::LaunchFailure::WorkStorage))
        ) {
            registry.safety.fail();
        }
        let (capture, writers) = if failure.is_none() {
            let (capture, writers) = Capture::create(
                &self.output_root,
                &permit.launch().run_id,
                capture::Options {
                    retained_bytes: limit,
                },
            )
            .unwrap();
            registry.monitor(permit.launch().run_id.as_str(), capture.monitor());
            (Some(capture), Some(writers))
        } else {
            (None, None)
        };
        while self.hold_after_capture.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Prepared {
            permit,
            capture,
            writers,
            work: None,
            profile: Some(
                Profile::for_run(1000, Path::new("/synthetic/runtime"), &self.output_root).unwrap(),
            ),
            failure,
        }
    }
    fn remove_expired_files(&self, id: &RunId) -> Result<(), admission::Error> {
        let root = File::open(&self.output_root).unwrap();
        capture::remove_output(&root, id).map_err(|_| admission::Error::Storage)
    }

    fn recover(&self, id: &RunId, limit: u64) -> Result<capture::Report, capture::CaptureError> {
        capture::recover(&self.output_root, id, limit)
    }
}
pub(crate) struct Fixture {
    _root: tempfile::TempDir,
    pub(crate) path: PathBuf,
    store: Store,
    preparation: Arc<Prepare>,
    fake: Fake,
    pub(crate) safety: Safety,
}
impl Fixture {
    pub(crate) fn new() -> Self {
        let root = crate::installation::tests::private_directory();
        let path = root.path().join("state.db");
        let store = Store::initialize(&path).unwrap();
        let output_root = root.path().join("output");
        Self {
            _root: root,
            path,
            store,
            preparation: Arc::new(Prepare {
                output_root,
                hold: AtomicBool::new(false),
                entered: AtomicBool::new(false),
                hold_after_capture: AtomicBool::new(false),
                failure: Mutex::new(None),
            }),
            fake: Fake::default(),
            safety: Safety::default(),
        }
    }
    pub(crate) fn output_path(&self) -> &Path {
        &self.preparation.output_root
    }
    pub(crate) fn admit(&mut self) -> (String, String) {
        let key = self.store.issue_key().unwrap();
        let config = crate::config::load("examples/rustward.toml").unwrap();
        let Admission::Admitted { run_id } = self
            .store
            .admit(
                &key,
                &config,
                "synthetic-report",
                &BTreeMap::from([("name".into(), "sample".into())]),
                "runtime-1",
            )
            .unwrap()
        else {
            panic!()
        };
        (key, run_id)
    }
    pub(crate) fn controller(&self, limits: Limits) -> Controller<Fake> {
        self.controller_at(&self.path, limits, self.safety.clone())
    }
    pub(crate) fn controller_at(
        &self,
        path: &Path,
        limits: Limits,
        safety: Safety,
    ) -> Controller<Fake> {
        let session = Session::open_with_safety(path, limits, safety.clone()).unwrap();
        Controller::from_parts(session, self.fake.clone(), self.preparation.clone(), safety)
            .unwrap()
    }
    pub(crate) fn stopped(&self, id: &str) -> bool {
        self.fake
            .0
            .lock()
            .unwrap()
            .stops
            .iter()
            .any(|(run, _)| run == id)
    }
    pub(crate) fn ended(&self, id: &str) {
        self.fake.finish(id);
    }
}
fn until(mut condition: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < end, "condition did not complete");
        std::thread::sleep(Duration::from_millis(2));
    }
}
pub(crate) fn started(controller: &mut Controller<Fake>, fixture: &Fixture) {
    until(|| {
        controller.tick(Instant::now()).unwrap();
        !fixture.fake.0.lock().unwrap().launches.is_empty()
    });
}
fn completed(controller: &mut Controller<Fake>, id: &str) {
    until(|| {
        controller.tick(Instant::now()).unwrap();
        controller.run_state(id).unwrap().unwrap().phase == RunPhase::Completed
    });
}

struct SyntheticProvider(Roots);

impl Preparation for SyntheticProvider {
    fn select_python(&self, name: &str) -> dispatch::PythonSelection {
        self.0.select_python(name)
    }

    fn prepare(&self, permit: dispatch::Permit, limit: u64, registry: &Registry) -> Prepared {
        use std::os::unix::process::ExitStatusExt;
        self.0
            .prepare_with(permit, limit, registry, |credential, _, cancelled| {
                assert_eq!(credential.name(), "sample");
                assert!(!cancelled());
                let (pending, mut writer) = crate::credentials::pipe::channel().unwrap();
                writer.write_all(&[42]).unwrap();
                drop(writer);
                Ok(pending
                    .finish(std::process::ExitStatus::from_raw(0))
                    .unwrap())
            })
    }

    fn remove_expired_files(&self, id: &RunId) -> Result<(), admission::Error> {
        self.0.remove_expired_files(id)
    }

    fn recover(&self, id: &RunId, limit: u64) -> Result<capture::Report, capture::CaptureError> {
        self.0.recover(id, limit)
    }
}

impl Fake {
    pub(crate) fn controller_for(
        &self,
        path: &Path,
        roots: Roots,
        limits: Limits,
        safety: Safety,
        kind: crate::config::SupervisorKind,
    ) -> Result<Controller<Self>, String> {
        {
            let mut state = self.0.lock().unwrap();
            state.kind = kind;
            state.uid = Some(roots.runtimes.execution_uid());
        }
        let session =
            Session::open_for(path, limits, safety.clone(), kind).map_err(|e| format!("{e:?}"))?;
        Controller::from_parts(
            session,
            self.clone(),
            Arc::new(SyntheticProvider(roots)),
            safety,
        )
        .map_err(|e| format!("{e:?}"))
    }

    pub(crate) fn starts(&self) -> Vec<(Launch, Profile, bool)> {
        let state = self.0.lock().unwrap();
        state
            .launches
            .iter()
            .zip(&state.profiles)
            .map(|(launch, profile)| {
                (
                    launch.clone(),
                    profile.clone(),
                    state.pipes.contains(&launch.run_id),
                )
            })
            .collect()
    }

    pub(crate) fn finish(&self, id: &str) {
        self.0
            .lock()
            .unwrap()
            .observations
            .insert(id.into(), known(true));
    }
}
