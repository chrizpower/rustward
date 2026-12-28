use super::*;
use crate::config::SupervisorKind;
use std::os::fd::AsFd;

#[test]
fn missing_pipe_grant_does_not_start_a_program_or_retry() {
    for owner in [SupervisorKind::Native, SupervisorKind::Systemd] {
        let n = Native::with_client(true, true);
        let safety = Safety::default();
        let (mut session, mut permit) = n.claim(None, owner, safety.clone());
        let id = permit.launch().run_id.clone();
        permit.pipe = Some(Box::new(
            CredentialFile::new("synthetic-denial", "empty").unwrap(),
        ));
        let registry = Registry::new(safety);
        registry.insert(id.clone(), None, false, false, Duration::ZERO);
        let mut prepared = n.roots.prepare(permit, 128, &registry);
        assert!(prepared.failure.is_none());
        assert!(prepared.permit.input.is_none());
        let mut supervisor = Fake::default();
        supervisor.0.lock().unwrap().kind = owner;
        assert_eq!(
            session.start(
                prepared.permit,
                &mut supervisor,
                prepared.writers.take().unwrap().output()
            ),
            Ok(StartOutcome::Rejected)
        );
        assert!(supervisor.starts().is_empty());
        let record = session.record(id.as_str()).unwrap().unwrap();
        assert!(record.cleanup_confirmed && record.identity.is_none());
        assert_eq!(
            session.run_state(id.as_str()).unwrap().unwrap().result,
            Some(RunResult::Failure)
        );
    }
}

#[test]
fn late_deadline_releases_reservation_without_start() {
    for owner in [SupervisorKind::Native, SupervisorKind::Systemd] {
        let n = Native::new(true);
        let safety = Safety::default();
        let (mut session, mut permit) = n.claim(None, owner, safety.clone());
        let id = permit.launch().run_id.clone();
        permit.deadline = Some(Instant::now());
        let file = File::open("/dev/null").unwrap();
        let registry = Registry::new(safety);
        let profile = Profile::for_run(1000, &n.path, n.roots.work.path()).unwrap();
        let mut supervisor = Fake::default();
        supervisor.0.lock().unwrap().kind = owner;
        let mut bound = Bound {
            inner: &mut supervisor,
            profile: &profile,
            registry: &registry,
        };
        let output = Output {
            stdout: file.as_fd(),
            stderr: file.as_fd(),
        };
        assert_eq!(
            session.start(permit, &mut bound, output),
            Err(admission::Error::Closed)
        );
        assert!(supervisor.starts().is_empty());
        assert_eq!(
            session.run_state(id.as_str()).unwrap().unwrap().result,
            Some(RunResult::Timeout)
        );
        assert!(
            session
                .record(id.as_str())
                .unwrap()
                .unwrap()
                .cleanup_confirmed
        );
    }
}
