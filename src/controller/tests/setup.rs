use super::*;
use crate::controller::Error as ControllerError;
use crate::runtime::{Catalog, Protection, WorkRoot, host};
use std::process::Command;

#[test]
fn open_binds_distinct_roots_and_a_matching_non_root_account() {
    let uid = rustix::process::geteuid().as_raw();
    if uid == 0 {
        assert_eq!(current_user(), Err(ControllerError::Context));
        return;
    }
    let directory = crate::installation::tests::private_directory();
    let root = |name: &str| {
        let path = directory.path().join(name);
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        WorkRoot::open(path).unwrap()
    };
    let policy = Protection {
        preparation_uid: 0,
        execution_uid: uid,
    };
    let roots = Roots {
        runtimes: Catalog::open("/usr/bin", policy, Default::default()).unwrap(),
        hosts: host::Catalog::open("/usr/lib", policy, Default::default()).unwrap(),
        work: root("work"),
        logs: root("logs"),
    };
    assert!(roots.binding(uid));
    let mut duplicate = roots.clone();
    duplicate.logs = duplicate.work.clone();
    assert!(!duplicate.binding(uid));
    let db = directory.path().join("state.db");
    let open = |account| {
        let fake = Fake::default();
        fake.0.lock().unwrap().uid = Some(account);
        Controller::open(
            &db,
            roots.clone(),
            Limits::default(),
            fake,
            Safety::default(),
        )
    };
    assert!(matches!(open(uid + 1), Err(ControllerError::Context)));
    assert!(!db.exists());
    Store::initialize(&db).unwrap();
    let mut controller = open(uid).unwrap();
    assert!(matches!(
        controller.start_next(),
        Ok(Start::Blocked(Block::Paused))
    ));
    assert!(matches!(
        open(uid),
        Err(ControllerError::State(admission::Error::OwnerBusy))
    ));
    assert!(!controller.failed());
    assert!(!controller.session.reclaim_output);
}

#[test]
fn thread_creation_failure_blocks_dispatch_and_retains_the_queue_decision() {
    const CHILD: &str = "RUSTWARD_THREAD_LIMIT_TEST";
    if rustix::process::geteuid().is_root() {
        return;
    }
    if std::env::var_os(CHILD).is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "controller::tests::setup::thread_creation_failure_blocks_dispatch_and_retains_the_queue_decision"])
            .env(CHILD, "1")
            .output().unwrap();
        assert!(result.status.success(), "{result:?}");
        return;
    }
    let mut fixture = Fixture::new();
    let (_, id) = fixture.admit();
    let mut controller = fixture.controller(Limits::default());
    controller.set_paused(false).unwrap();
    let other = Fixture::new();
    let session = Session::open(&other.path, Limits::default()).unwrap();
    let mut interrupted = Fixture::new();
    let (_, previous) = interrupted.admit();
    {
        let mut prior = Session::open(&interrupted.path, Limits::default()).unwrap();
        prior.set_paused(false).unwrap();
        assert!(matches!(prior.claim_next().unwrap(), Claim::Ready(_)));
    }
    let mut recovering = interrupted.controller(Limits::default());
    use rustix::process::{Resource, getrlimit, setrlimit};
    let mut limit = getrlimit(Resource::Nproc);
    limit.current = Some(0);
    setrlimit(Resource::Nproc, limit).unwrap();
    let result = Controller::from_parts(
        session,
        other.fake.clone(),
        other.preparation.clone(),
        other.safety.clone(),
    );
    assert!(matches!(result, Err(ControllerError::Resources)));
    assert!(other.safety.failed());
    assert!(matches!(
        controller.start_next(),
        Err(ControllerError::Resources)
    ));
    assert!(controller.failed());
    assert!(fixture.fake.starts().is_empty());
    let record = controller.record(&id).unwrap().unwrap();
    assert!(record.review_required && record.cleanup_confirmed);
    assert_eq!(record.start_state, "rejected");
    assert_eq!(
        recovering.tick(Instant::now()),
        Err(ControllerError::Resources)
    );
    assert!(recovering.failed());
    assert_eq!(recovering.active_runs(), 1);
    assert!(
        recovering
            .record(&previous)
            .unwrap()
            .unwrap()
            .review_required
    );
    assert!(interrupted.fake.starts().is_empty());
}

#[test]
fn uncertain_stop_preserves_review_until_the_original_execution_is_released() {
    let mut fixture = Fixture::new();
    let (_, id) = fixture.admit();
    let mut controller = fixture.controller(Limits::default());
    controller.set_paused(false).unwrap();
    controller.start_next().unwrap();
    started(&mut controller, &fixture);
    controller
        .registry
        .update(&id, |entry| entry.uncertain = true);
    let now = Instant::now();
    controller.tick(now).unwrap();
    assert!(controller.record(&id).unwrap().unwrap().review_required);
    fixture.fake.0.lock().unwrap().release_failure = true;
    fixture.ended(&id);
    controller.tick(now + Duration::from_secs(1)).unwrap();
    assert_eq!(controller.active_runs(), 1);
    {
        let mut state = fixture.fake.0.lock().unwrap();
        state
            .observations
            .insert(id.clone(), Observation::Uncertain);
        state.release_failure = false;
    }
    controller.tick(now + Duration::from_secs(2)).unwrap();
    assert!(fixture.fake.0.lock().unwrap().released.is_empty());
    fixture.ended(&id);
    controller.tick(now + Duration::from_secs(3)).unwrap();
    completed(&mut controller, &id);
    assert_eq!(
        controller.run_state(&id).unwrap().unwrap().result,
        Some(RunResult::Interruption)
    );
    assert!(matches!(
        controller.start_next(),
        Ok(Start::Blocked(Block::ReviewRequired))
    ));
    assert_eq!(fixture.fake.0.lock().unwrap().released, [id]);
}
