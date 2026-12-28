use super::*;
#[test]
fn discovery_and_stop_failures_require_review_without_false_cleanup() {
    for observation in [
        Observation::Missing,
        Observation::Uncertain,
        known(false),
        known(true),
        Observation::Known {
            identity: identity(),
            state: ExecutionState::Running,
            exit: None,
            cleanup: Cleanup::Confirmed,
        },
    ] {
        let id = RunId::new(&"c".repeat(64)).unwrap();
        let safety = Safety::default();
        let registry = Registry::new(safety.clone());
        let mut fake = Fake::default();
        fake.0
            .lock()
            .unwrap()
            .observations
            .insert(id.as_str().into(), observation.clone());
        fake.0.lock().unwrap().stop_response = Some(StopOutcome::Uncertain);
        registry.insert(id.clone(), None, false, true, Duration::from_secs(1));
        safety.fail();
        registry.step(&mut fake, Instant::now());
        let entry = registry.snapshots().pop().unwrap();
        assert_eq!(entry.cleaned, observation == known(true));
        if observation == known(false) {
            assert!(entry.identity.is_some());
            assert!(entry.uncertain);
            assert_eq!(fake.0.lock().unwrap().stops.len(), 1);
        } else {
            assert!(fake.0.lock().unwrap().stops.is_empty());
        }
    }
    for group in ["/", "/../run", "/a//b", "relative", "/a\0b"] {
        let mut id = identity();
        id.control_group = group.into();
        assert!(!id.valid());
    }
    let mut id = identity();
    id.invocation = [0; 16];
    assert!(!id.valid());
}
#[test]
fn emergency_worker_panic_closes_the_controller_without_releasing_capacity() {
    let mut f = Fixture::new();
    let (_, id) = f.admit();
    let mut c = f.controller(Limits::default());
    c.set_paused(false).unwrap();
    c.start_next().unwrap();
    started(&mut c, &f);
    f.fake.0.lock().unwrap().panic_stop = true;
    c.cancel_active(&id).unwrap();
    until(|| c.emergency.failed());
    assert!(c.failed());
    assert_eq!(
        c.tick(Instant::now()),
        Err(crate::controller::Error::Resources)
    );
    assert_eq!(c.active_runs(), 1);
}
#[test]
fn bound_supervisor_delegates_observation_stop_and_release() {
    let registry = Registry::new(Safety::default());
    let profile = Profile::for_run(1000, Path::new("/runtime"), Path::new("/work")).unwrap();
    let mut fake = Fake::default();
    let id = RunId::new(&"c".repeat(64)).unwrap();
    fake.0
        .lock()
        .unwrap()
        .observations
        .insert(id.as_str().into(), known(true));
    let mut bound = Bound {
        inner: &mut fake,
        profile: &profile,
        registry: &registry,
    };
    assert_eq!(bound.observe(&id, Some(&identity())).unwrap(), known(true));
    assert_eq!(
        bound.stop(&id, &identity(), StopMode::Force).unwrap(),
        StopOutcome::Accepted
    );
    bound.release(&id, &identity()).unwrap();
}
struct PanicPreparation;
impl Preparation for PanicPreparation {
    fn prepare(&self, _: dispatch::Permit, _: u64, _: &Registry) -> Prepared {
        panic!("synthetic preparation panic")
    }
    fn remove_expired_files(&self, _: &RunId) -> Result<(), admission::Error> {
        unreachable!()
    }

    fn recover(&self, _: &RunId, _: u64) -> Result<capture::Report, capture::CaptureError> {
        panic!("synthetic recovery panic")
    }
}
#[test]
fn preparation_panic_closes_execution_and_keeps_the_unfinished_intent() {
    let mut f = Fixture::new();
    let (_, id) = f.admit();
    let mut c = f.controller(Limits::default());
    c.preparation = Arc::new(PanicPreparation);
    c.set_paused(false).unwrap();
    c.start_next().unwrap();
    until(|| c.tick(Instant::now()).is_err());
    assert!(c.failed());
    assert_eq!(
        c.tick(Instant::now()),
        Err(crate::controller::Error::Resources)
    );
    assert_eq!(c.active_runs(), 1);
    assert!(f.fake.0.lock().unwrap().launches.is_empty());
    assert_eq!(
        c.run_state(&id).unwrap().unwrap().phase,
        RunPhase::Launching
    );
}
#[test]
fn recovery_worker_panic_cannot_publish_completion_or_restart() {
    let mut f = Fixture::new();
    let (_, id) = f.admit();
    {
        let mut c = f.controller(Limits::default());
        c.set_paused(false).unwrap();
        c.start_next().unwrap();
        started(&mut c, &f);
    }
    f.ended(&id);
    f.safety = Safety::default();
    let mut c = f.controller(Limits::default());
    c.preparation = Arc::new(PanicPreparation);
    until(|| c.tick(Instant::now()).is_err());
    assert!(c.failed());
    assert_eq!(c.active_runs(), 1);
    assert_eq!(f.fake.0.lock().unwrap().launches.len(), 1);
}

#[test]
fn native_adapter_can_be_used_on_the_emergency_worker() {
    fn supported<S: Supervisor + Clone + Send + 'static>() {}
    supported::<crate::systemd::Systemd<crate::systemd::UserBus, crate::systemd::CgroupFs>>();
}

#[test]
fn emergency_retries_discovery_and_forces_at_the_first_deadline() {
    let registry = Registry::new(Safety::default());
    let id = RunId::new(&"b".repeat(64)).unwrap();
    let mut fake = Fake::default();
    let start = Instant::now();
    registry.insert(id.clone(), None, false, true, Duration::from_millis(150));
    registry.safety.fail();
    registry.step(&mut fake, start);
    fake.0
        .lock()
        .unwrap()
        .observations
        .insert(id.as_str().into(), known(false));
    fake.0.lock().unwrap().stop_response = Some(StopOutcome::Uncertain);
    for (ms, count) in [(99, 0), (100, 1), (149, 1), (150, 2), (249, 2), (250, 3)] {
        registry.step(&mut fake, start + Duration::from_millis(ms));
        assert_eq!(fake.0.lock().unwrap().stops.len(), count);
    }
    let entry = registry.snapshots().pop().unwrap();
    assert!(entry.uncertain);
    assert!(!entry.cleaned);
    let state = fake.0.lock().unwrap();
    assert_eq!(state.stops[0].1, StopMode::Graceful);
    assert_eq!(state.stops[1].1, StopMode::Force);
}

#[test]
fn cleanup_waits_for_preparation_after_the_safety_gate_closes() {
    let mut f = Fixture::new();
    f.admit();
    f.preparation.hold.store(true, Ordering::Release);
    let mut controller = f.controller(Limits::default());
    controller.set_paused(false).unwrap();
    controller.start_next().unwrap();
    until(|| f.preparation.entered.load(Ordering::Acquire));
    f.safety.fail();
    let pending = controller.local_cleanup_pending();
    f.preparation.hold.store(false, Ordering::Release);
    assert!(pending);
    until(|| {
        let _ = controller.tick(Instant::now());
        !controller.local_cleanup_pending()
    });
    assert!(f.fake.0.lock().unwrap().launches.is_empty());
}

#[test]
fn emergency_worker_confirms_cleanup_with_locked_storage_and_known_identity() {
    let mut f = Fixture::new();
    let (_, id) = f.admit();
    let mut controller = f.controller(Limits::default());
    controller.set_paused(false).unwrap();
    controller.start_next().unwrap();
    started(&mut controller, &f);
    assert_eq!(
        controller.registry.snapshots()[0].identity,
        Some(identity())
    );
    let db = rusqlite::Connection::open(&f.path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    f.safety.fail();
    until(|| !f.fake.0.lock().unwrap().stops.is_empty());
    assert!(controller.local_cleanup_pending());
    f.ended(&id);
    until(|| !controller.local_cleanup_pending());
    assert!(f.fake.0.lock().unwrap().released.is_empty());
    assert_eq!(controller.active_runs(), 1);
}
