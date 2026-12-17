use super::*;

#[test]
fn stop_errors_back_off_without_delaying_force_or_confirming_cleanup() {
    let mut fixture = Fixture::new();
    let (_, id) = fixture.admit();
    let mut session = fixture.session(Limits::default());
    let permit = claim(&mut session);
    let mut fake = StopFake::new(&fixture.path);
    launch(&mut session, permit, &mut fake);
    fake.stop_reply = Err(SupervisorError::Unavailable);
    let now = Instant::now() + Duration::from_secs(7200);
    for (ms, count) in [
        (0, 1),
        (99, 1),
        (100, 2),
        (299, 2),
        (300, 3),
        (29990, 4),
        (30000, 5),
        (30099, 5),
        (30100, 6),
    ] {
        session
            .poll(&mut fake, now + Duration::from_millis(ms))
            .unwrap();
        assert_eq!(fake.stops.len(), count);
    }
    assert_eq!(fake.stops[4].2, StopMode::Force);
    let record = session.record(&id).unwrap().unwrap();
    assert!(record.review_required);
    assert!(!record.cleanup_confirmed);
}

#[test]
fn discovery_retry_stops_as_soon_as_identity_is_available() {
    let mut fixture = Fixture::new();
    let (_, id) = fixture.admit();
    let mut session = fixture.session(Limits::default());
    let permit = claim(&mut session);
    let mut fake = StopFake::new(&fixture.path);
    launch(&mut session, permit, &mut fake);
    session.cancel_active(&id).unwrap();
    fake.observation = Observation::Missing;
    let now = Instant::now();
    session.poll(&mut fake, now).unwrap();
    fake.observation = known(ExecutionState::Running, None, Cleanup::Pending);
    session
        .poll(&mut fake, now + Duration::from_millis(99))
        .unwrap();
    assert!(fake.stops.is_empty());
    session
        .poll(&mut fake, now + Duration::from_millis(100))
        .unwrap();
    assert_eq!(fake.stops, [(id, identity(), StopMode::Graceful)]);
}
