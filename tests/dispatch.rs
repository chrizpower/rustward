#![cfg(target_os = "linux")]

mod common;

use std::{
    collections::BTreeMap,
    os::{fd::AsFd, unix::net::UnixStream},
    path::PathBuf,
    sync::{Arc, Barrier},
    thread,
};

use rusqlite::Connection;
use rustward::{
    admission::{Admission, Cancellation, Error, RunPhase, RunResult, Store},
    config,
    dispatch::{Block, Claim, Limits, Permit, Session},
    supervision::{
        Cleanup, Error as SupervisorError, ExecutionIdentity, ExecutionState, Launch, Observation,
        Output, ProcessExit, RunId, StartOutcome, StopMode, StopOutcome, Supervisor,
    },
};
use tempfile::TempDir;

#[path = "dispatch/preflight.rs"]
mod preflight;
#[path = "dispatch/prepared_runtime.rs"]
mod prepared_runtime;
#[path = "dispatch/recovery.rs"]
mod recovery;
#[path = "dispatch/reservation.rs"]
mod reservation;
#[path = "dispatch/review.rs"]
mod review;
#[path = "dispatch/review_failure.rs"]
mod review_failure;
#[path = "dispatch/stopping.rs"]
mod stopping;

#[test]
fn shared_failure_gate_blocks_an_already_granted_start() {
    let mut fixture = Fixture::new();
    fixture.admit();
    let safety = rustward::safety::Safety::default();
    let mut session =
        Session::open_with_safety(&fixture.path, Limits::default(), safety.clone()).unwrap();
    session.set_paused(false).unwrap();
    let permit = claim(&mut session);
    let mut fake = Fake::new(&fixture.path);
    safety.fail();
    assert_eq!(start(&mut session, permit, &mut fake), Err(Error::Closed));
    assert_eq!(fake.calls, 0);
}

struct Fixture {
    _root: TempDir,
    path: PathBuf,
    store: Store,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .unwrap();
        let path = root.path().join("state.db");
        let store = Store::initialize(&path).unwrap();
        Self {
            _root: root,
            path,
            store,
        }
    }
    fn admit(&mut self) -> (String, String) {
        let key = self.store.issue_key().unwrap();
        let config = config::load("examples/rustward.toml").unwrap();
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
    fn session(&self, limits: Limits) -> Session {
        let mut session = Session::open(&self.path, limits).unwrap();
        session.set_paused(false).unwrap();
        session
    }
    fn db(&self) -> Connection {
        Connection::open(&self.path).unwrap()
    }
}
fn claim(session: &mut Session) -> Permit {
    match session.claim_next().unwrap() {
        Claim::Ready(permit) => permit,
        Claim::Blocked(block) => panic!("blocked: {block:?}"),
    }
}
fn blocked(session: &mut Session, expected: Block) {
    match session.claim_next().unwrap() {
        Claim::Blocked(block) => assert_eq!(block, expected),
        Claim::Ready(_) => panic!("unexpected permit"),
    }
}
fn identity() -> ExecutionIdentity {
    ExecutionIdentity {
        invocation: [1; 16],
        control_group: "/synthetic/run".into(),
    }
}
fn known(state: ExecutionState, exit: Option<ProcessExit>, cleanup: Cleanup) -> Observation {
    Observation::Known {
        identity: identity(),
        state,
        exit,
        cleanup,
    }
}
fn start(session: &mut Session, permit: Permit, fake: &mut Fake) -> Result<StartOutcome, Error> {
    let (out, err) = UnixStream::pair().unwrap();
    session.start(
        permit,
        fake,
        Output {
            stdout: out.as_fd(),
            stderr: err.as_fd(),
        },
    )
}

struct Fake {
    path: PathBuf,
    calls: usize,
    reply: Result<StartOutcome, SupervisorError>,
    fail_reply_write: bool,
    busy_after_start: bool,
    held_writer: Option<Connection>,
    reservation: Option<reservation::Native>,
}
impl Fake {
    fn new(path: &std::path::Path) -> Self {
        Self {
            path: path.into(),
            calls: 0,
            reply: Ok(StartOutcome::Accepted),
            fail_reply_write: false,
            busy_after_start: false,
            held_writer: None,
            reservation: None,
        }
    }
}
impl Supervisor for Fake {
    fn kind(&self) -> config::SupervisorKind {
        if self.reservation.is_some() {
            config::SupervisorKind::Native
        } else {
            config::SupervisorKind::Systemd
        }
    }
    fn reserve(&mut self, _: &RunId) -> Result<Option<ExecutionIdentity>, SupervisorError> {
        let Some(native) = &self.reservation else {
            return Ok(None);
        };
        native.safety.fail();
        Ok(native.identity.clone())
    }
    fn discard_reservation(&mut self, id: &RunId) -> Result<(), SupervisorError> {
        let native = self.reservation.as_mut().unwrap();
        assert!(native.discarded.replace(id.as_str().to_owned()).is_none());
        Ok(())
    }

    fn start(&mut self, launch: &Launch, _: Output<'_>) -> Result<StartOutcome, SupervisorError> {
        let connection = Connection::open(&self.path).unwrap();
        // A second write transaction must be possible during the external call.
        connection.execute_batch("BEGIN IMMEDIATE").unwrap();
        let state: (String, String) = connection
            .query_row(
                "SELECT phase,start_state FROM runs JOIN launches USING(run_id) WHERE run_id=?1",
                [launch.run_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, ("launching".into(), "intent".into()));
        connection.execute_batch("COMMIT").unwrap();
        assert_eq!(launch.executable, "/synthetic/runtime/bin/report");
        assert_eq!(launch.arguments, ["--name", "sample", "2", "false"]);
        self.calls += 1;
        let events = Connection::open(self.path.with_extension("events")).unwrap();
        events
            .execute_batch("CREATE TABLE IF NOT EXISTS synthetic_starts (run_id TEXT)")
            .unwrap();
        events
            .execute(
                "INSERT INTO synthetic_starts VALUES (?1)",
                [launch.run_id.as_str()],
            )
            .unwrap();
        if std::env::var("RUSTWARD_DISPATCH_CRASH").as_deref() == Ok("reply") {
            std::process::exit(0);
        }
        if self.fail_reply_write {
            connection.execute_batch("CREATE TRIGGER fail_reply BEFORE UPDATE ON launches BEGIN SELECT RAISE(ABORT,'synthetic'); END;").unwrap();
        }
        if self.busy_after_start {
            connection.execute_batch("BEGIN IMMEDIATE").unwrap();
            self.held_writer = Some(connection);
        }
        self.reply
    }
    fn observe(
        &mut self,
        _: &RunId,
        _: Option<&ExecutionIdentity>,
    ) -> Result<Observation, SupervisorError> {
        unreachable!()
    }
    fn stop(
        &mut self,
        _: &RunId,
        _: &ExecutionIdentity,
        _: StopMode,
    ) -> Result<StopOutcome, SupervisorError> {
        unreachable!()
    }
    fn release(&mut self, _: &RunId, _: &ExecutionIdentity) -> Result<(), SupervisorError> {
        unreachable!()
    }
}

#[test]
fn fifo_capacity_pause_and_admission_controls_are_independent() {
    let mut fixture = Fixture::new();
    let (_, first) = fixture.admit();
    let (_, second) = fixture.admit();
    let mut session = Session::open(&fixture.path, Limits::default()).unwrap();
    blocked(&mut session, Block::Paused);
    fixture.store.set_closed(true).unwrap();
    session.set_paused(false).unwrap();
    let permit = claim(&mut session);
    assert_eq!(permit.launch().run_id.as_str(), first);
    assert_eq!(permit.runtime_id(), "runtime-1");
    assert_eq!(permit.launch().working_directory, "/synthetic/runtime");
    assert_eq!(
        session.run_state(&first).unwrap().unwrap().phase,
        RunPhase::Launching
    );
    assert_eq!(
        fixture.store.cancel_queued(&first),
        Ok(Cancellation::NotQueued)
    );
    blocked(&mut session, Block::ExecutionCapacity);
    let mut fake = Fake::new(&fixture.path);
    assert_eq!(
        start(&mut session, permit, &mut fake),
        Ok(StartOutcome::Accepted)
    );
    assert_eq!(
        session.record(&first).unwrap().unwrap().start_state,
        "accepted"
    );
    assert_eq!(
        session.run_state(&first).unwrap().unwrap().phase,
        RunPhase::Launching
    );
    session
        .observe(
            &first,
            &known(ExecutionState::Running, None, Cleanup::Pending),
        )
        .unwrap();
    assert_eq!(
        session.run_state(&first).unwrap().unwrap().phase,
        RunPhase::Running
    );
    assert_eq!(session.finish(&first, 0), Err(Error::InvalidTransition));
    session.set_paused(true).unwrap();
    session
        .observe(
            &first,
            &known(
                ExecutionState::Exited,
                Some(ProcessExit::Code(0)),
                Cleanup::Pending,
            ),
        )
        .unwrap();
    assert_eq!(session.finish(&first, 0), Err(Error::InvalidTransition));
    session
        .observe(
            &first,
            &known(
                ExecutionState::Ended,
                Some(ProcessExit::Code(0)),
                Cleanup::Confirmed,
            ),
        )
        .unwrap();
    assert_eq!(
        session.run_state(&first).unwrap().unwrap().phase,
        RunPhase::CleaningUp
    );
    assert_eq!(
        session.finish(&first, 11 * 1024 * 1024),
        Err(Error::InvalidTransition)
    );
    session.finish(&first, 12).unwrap();
    let state = session.run_state(&first).unwrap().unwrap();
    assert_eq!(state.phase, RunPhase::Completed);
    assert_eq!(state.result, Some(RunResult::Success));
    assert_eq!(
        fixture.store.cancel_queued(&first),
        Ok(Cancellation::NotQueued)
    );
    assert_eq!(session.record(&first).unwrap().unwrap().log_bytes, 12);
    blocked(&mut session, Block::Paused);
    session.set_paused(false).unwrap();
    assert_eq!(claim(&mut session).launch().run_id.as_str(), second);
    assert_eq!(fake.calls, 1);
    assert_eq!(session.finish(&first, 12), Err(Error::InvalidTransition));
    assert_eq!(
        session.observe(&first, &Observation::Missing),
        Err(Error::InvalidTransition)
    );
    assert_eq!(session.finish("missing", 0), Err(Error::InvalidTransition));
    assert_eq!(
        session.observe("missing", &Observation::Missing),
        Err(Error::InvalidTransition)
    );
    assert_eq!(session.record("missing"), Ok(None));
}

#[test]
fn output_accounting_preserves_retained_bytes_and_blocks_new_claims() {
    let mut fixture = Fixture::new();
    let (_, run) = fixture.admit();
    fixture.admit();
    let mut session = fixture.session(Limits {
        active_runs: 2,
        log_bytes_per_run: 10,
        retained_log_bytes: 15,
    });
    let permit = claim(&mut session);
    blocked(&mut session, Block::LogCapacity);
    let mut fake = Fake::new(&fixture.path);
    fake.reply = Ok(StartOutcome::Rejected);
    assert_eq!(
        start(&mut session, permit, &mut fake),
        Ok(StartOutcome::Rejected)
    );
    let record = session.record(&run).unwrap().unwrap();
    assert!(record.cleanup_confirmed);
    assert!(!record.review_required);
    assert_eq!(
        session.run_state(&run).unwrap().unwrap().result,
        Some(RunResult::Failure)
    );
    session.finish(&run, 6).unwrap();
    blocked(&mut session, Block::LogCapacity);
    drop(session);
    let mut session = fixture.session(Limits {
        active_runs: 1,
        log_bytes_per_run: 10,
        retained_log_bytes: 16,
    });
    let permit = claim(&mut session);
    assert_eq!(
        start(&mut session, permit, &mut fake),
        Ok(StartOutcome::Rejected)
    );
    let second: String = fixture
        .db()
        .query_row(
            "SELECT run_id FROM runs ORDER BY sequence DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    session.finish(&second, 0).unwrap();
    blocked(&mut session, Block::Empty);
}

#[test]
fn lock_covers_aliases_competing_sessions_and_outstanding_permits() {
    let mut fixture = Fixture::new();
    fixture.admit();
    let mut session = fixture.session(Limits::default());
    let alias = fixture.path.with_file_name("alias.db");
    std::fs::hard_link(&fixture.path, &alias).unwrap();
    assert!(matches!(
        Session::open(&alias, Limits::default()),
        Err(Error::OwnerBusy)
    ));
    std::fs::remove_file(alias).unwrap();
    let permit = claim(&mut session);
    drop(session);
    assert!(matches!(
        Session::open(&fixture.path, Limits::default()),
        Err(Error::OwnerBusy)
    ));
    drop(permit);
    let mut next = fixture.session(Limits::default());
    blocked(&mut next, Block::ReviewRequired);
}

#[test]
fn competing_dispatchers_grant_one_permit() {
    let mut fixture = Fixture::new();
    fixture.admit();
    let mut session = fixture.session(Limits::default());
    session.set_paused(false).unwrap();
    drop(session);
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let path = fixture.path.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                let session = Session::open(path, Limits::default());
                barrier.wait();
                match session {
                    Ok(mut session) => {
                        let permit = claim(&mut session);
                        barrier.wait();
                        drop(permit);
                        true
                    }
                    Err(Error::OwnerBusy) => {
                        barrier.wait();
                        false
                    }
                    _ => panic!("unexpected ownership result"),
                }
            })
        })
        .collect();
    assert_eq!(
        handles
            .into_iter()
            .map(|h| h.join().unwrap() as usize)
            .sum::<usize>(),
        1
    );
}

#[test]
fn cancellation_and_dispatch_have_one_durable_winner() {
    for _ in 0..8 {
        let mut fixture = Fixture::new();
        let (_, run) = fixture.admit();
        let mut session = fixture.session(Limits::default());
        let barrier = Arc::new(Barrier::new(2));
        let mut store = Store::open(&fixture.path).unwrap();
        let other = Arc::clone(&barrier);
        let run_copy = run.clone();
        let cancel = thread::spawn(move || {
            other.wait();
            store.cancel_queued(&run_copy).unwrap()
        });
        barrier.wait();
        let claimed = session.claim_next().unwrap();
        match (cancel.join().unwrap(), claimed) {
            (Cancellation::Cancelled, Claim::Blocked(Block::Empty)) => assert_eq!(
                session.run_state(&run).unwrap().unwrap().phase,
                RunPhase::Completed
            ),
            (Cancellation::NotQueued, Claim::Ready(permit)) => {
                assert_eq!(permit.launch().run_id.as_str(), run)
            }
            _ => panic!("invalid race outcome"),
        }
    }
}

#[test]
fn constraints_limits_and_missing_data_fail_without_claiming() {
    let mut fixture = Fixture::new();
    fixture.admit();
    for limits in [
        Limits {
            log_bytes_per_run: u64::MAX,
            ..Limits::default()
        },
        Limits {
            retained_log_bytes: u64::MAX,
            ..Limits::default()
        },
    ] {
        assert!(matches!(
            Session::open(&fixture.path, limits),
            Err(Error::InvalidLimits)
        ));
    }
    let mut session = fixture.session(Limits {
        active_runs: 0,
        ..Limits::default()
    });
    blocked(&mut session, Block::ExecutionCapacity);
    drop(session);
    let mut session = fixture.session(Limits::default());
    fixture
        .db()
        .execute("UPDATE runs SET arguments='{}'", [])
        .unwrap();
    assert!(matches!(session.claim_next(), Err(Error::Storage)));
    assert!(matches!(session.claim_next(), Err(Error::Closed)));
    assert_eq!(
        fixture
            .db()
            .query_row("SELECT phase FROM runs", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "queued"
    );
}

#[test]
fn legacy_supervisor_cannot_silently_accept_controlled_execution() {
    let fixture = Fixture::new();
    let mut fake = Fake::new(&fixture.path);
    assert_eq!(fake.execution_uid(), Err(SupervisorError::Unavailable));
    assert_eq!(
        fake.reference(&RunId::new(&"a".repeat(64)).unwrap(), None),
        Err(SupervisorError::Unavailable)
    );
    let profile = rustward::supervision::Profile::for_run(
        1000,
        std::path::Path::new("/runtime"),
        std::path::Path::new("/work"),
    )
    .unwrap();
    let launch = Launch {
        credential_file: None,
        run_id: RunId::new(&"a".repeat(64)).unwrap(),
        executable: "/runtime/task".into(),
        working_directory: "/runtime".into(),
        arguments: vec![],
        cleanup_grace: std::time::Duration::from_secs(30),
    };
    let file = std::fs::File::open("/dev/null").unwrap();
    assert_eq!(
        fake.start_controlled(
            &launch,
            &profile,
            Output {
                stdout: file.as_fd(),
                stderr: file.as_fd()
            }
        ),
        Err(SupervisorError::Unavailable)
    );
    assert_eq!(fake.calls, 0);
}

#[test]
fn a_supervisor_without_pipe_support_must_not_start_without_the_credential() {
    use std::{io::Write, os::unix::process::ExitStatusExt, process::ExitStatus};

    let mut fixture = Fixture::new();
    fixture.admit();
    let mut session = fixture.session(Limits::default());
    let permit = claim(&mut session);
    let mut fake = Fake::new(&fixture.path);
    let (pending, mut writer) = rustward::credentials::pipe::channel().unwrap();
    writer.write_all(b"synthetic").unwrap();
    drop(writer);
    let input = pending.finish(ExitStatus::from_raw(0)).unwrap();
    let (out, err) = UnixStream::pair().unwrap();
    let output = Output {
        stdout: out.as_fd(),
        stderr: err.as_fd(),
    };
    assert_eq!(
        fake.start_pipe(permit.launch(), None, output, input),
        Ok(StartOutcome::Rejected)
    );
    assert_eq!(fake.calls, 0);
}

#[test]
fn another_session_cannot_use_a_permit_after_the_original_session_closes() {
    let mut fixture = Fixture::new();
    fixture.admit();
    let mut original = fixture.session(Limits::default());
    let permit = claim(&mut original);
    drop(original);
    let other = Fixture::new();
    let mut session = other.session(Limits::default());
    let mut fake = Fake::new(&other.path);
    assert_eq!(
        start(&mut session, permit, &mut fake),
        Err(Error::InvalidTransition)
    );
    assert_eq!(fake.calls, 0);
    blocked(
        &mut fixture.session(Limits::default()),
        Block::ReviewRequired,
    );
}
