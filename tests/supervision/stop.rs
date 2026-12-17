use super::*;

#[test]
fn retries_unit_stop_after_grace_when_the_last_process_has_exited() {
    let mut exited = snapshot();
    exited.sub_state = "exited".into();
    exited.main_pid = 0;
    exited.exit_timestamp = 1;
    exited.exit_code = 1;
    exited.control_group.clear();
    for (group, expected) in [
        (GroupState::Absent, StopMode::Graceful),
        (GroupState::Empty, StopMode::Graceful),
        (GroupState::Populated, StopMode::Force),
        (GroupState::Unknown, StopMode::Force),
    ] {
        let manager = manager(vec![Ok(exited.clone()); 4], Ok(()));
        let last_stop = manager.last_stop.clone();
        let mut native = Systemd::new(manager, Groups(group)).unwrap();
        assert_eq!(
            native.stop(&id(), &identity(), StopMode::Graceful),
            Ok(StopOutcome::Accepted)
        );
        assert_eq!(last_stop.take(), Some(StopMode::Graceful));
        assert_eq!(
            native.stop(&id(), &identity(), StopMode::Force),
            Ok(StopOutcome::Accepted)
        );
        assert_eq!(last_stop.get(), Some(expected), "{group:?}");
    }
}

#[test]
fn stop_and_release_require_matching_identity_and_cleanup_evidence() {
    for mode in [StopMode::Graceful, StopMode::Force] {
        for (response, expected) in [
            (Ok(()), StopOutcome::Accepted),
            (Err(ManagerError::Missing), StopOutcome::Missing),
            (Err(ManagerError::Unavailable), StopOutcome::Uncertain),
        ] {
            let raw = snapshot();
            let mut adapter = Systemd::new(
                manager(vec![Ok(raw.clone()), Ok(raw)], response),
                Groups(GroupState::Empty),
            )
            .unwrap();
            assert_eq!(adapter.stop(&id(), &identity(), mode), Ok(expected));
        }
    }
    let mut missing = Systemd::new(
        manager(vec![Err(ManagerError::Missing)], Ok(())),
        Groups(GroupState::Empty),
    )
    .unwrap();
    assert_eq!(
        missing.stop(&id(), &identity(), StopMode::Graceful),
        Ok(StopOutcome::Missing)
    );
    let mut raw = snapshot();
    raw.invocation = vec![0; 16];
    assert_eq!(
        adapter(raw, GroupState::Empty).stop(&id(), &identity(), StopMode::Force),
        Ok(StopOutcome::Uncertain)
    );
    assert_eq!(
        adapter(snapshot(), GroupState::Empty).release(&id(), &identity()),
        Err(Error::CleanupPending)
    );
    for response in [Ok(()), Err(ManagerError::Unavailable)] {
        let mut raw = snapshot();
        raw.active_state = "inactive".into();
        raw.main_pid = 0;
        let mut adapter = Systemd::new(
            manager(vec![Ok(raw.clone()), Ok(raw)], response),
            Groups(GroupState::Empty),
        )
        .unwrap();
        assert_eq!(
            adapter.release(&id(), &identity()),
            response.map_err(|_| Error::Unavailable)
        );
    }
}
