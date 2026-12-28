use super::*;
use std::{
    fs::{self, File},
    io::Write,
    os::fd::AsFd,
    path::Path,
    time::Duration,
};

fn setup(root: &Path) -> (Native, Launch, Profile) {
    let mut native = Native::fixture(root);
    let id = RunId::new(&"a".repeat(64)).unwrap();
    let path = root.join(id.as_str());
    fs::create_dir(&path).unwrap();
    for (name, value) in [
        ("cgroup.events", "populated 0\n"),
        ("cgroup.procs", ""),
        ("cgroup.kill", ""),
    ] {
        fs::write(path.join(name), value).unwrap();
    }
    let identity = native
        .register(&id, native.root.load(&id).unwrap())
        .unwrap()
        .unwrap();
    assert!(identity.valid());
    assert_eq!(
        native.reference(&id, Some(&identity)),
        Err(Error::IdentityMismatch)
    );
    let profile = Profile::build(1000, Path::new("/runtime"), &path, None).unwrap();
    let launch = Launch {
        run_id: id,
        executable: "/runtime/consumer".into(),
        arguments: vec![],
        working_directory: root.display().to_string(),
        credential_file: None,
        cleanup_grace: Duration::ZERO,
    };
    assert!(native.execution_uid().is_ok());
    (native, launch, profile)
}

fn output(file: &File) -> Output<'_> {
    Output {
        stdout: file.as_fd(),
        stderr: file.as_fd(),
    }
}

#[test]
fn verifies_membership_and_observes_the_launched_child_through_the_emergency_handle() {
    for pipe in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (mut native, launch, profile) = setup(root.path());
        let mut other = native.clone();
        let id = &launch.run_id;
        let file = File::options().write(true).open("/dev/null").unwrap();
        assert_eq!(
            native.start(&launch, output(&file)),
            Err(Error::InvalidRequest)
        );
        let Observation::Known {
            identity,
            state: ExecutionState::Starting,
            ..
        } = other.observe(id, None).unwrap()
        else {
            panic!()
        };
        assert_eq!(native.release(id, &identity), Err(Error::CleanupPending));
        let start = if pipe {
            let (pending, mut writer) = crate::credentials::pipe::channel().unwrap();
            writer.write_all(b"test").unwrap();
            drop(writer);
            native.start_pipe(
                &launch,
                Some(&profile),
                output(&file),
                pending
                    .finish(std::process::ExitStatus::from_raw(0))
                    .unwrap(),
            )
        } else {
            native.start_controlled(&launch, &profile, output(&file))
        };
        assert_eq!(start, Ok(StartOutcome::Accepted));
        let path = root.path().join(id.as_str());
        assert_eq!(fs::read(path.join("cgroup.procs")).unwrap(), b"0");
        assert_eq!(
            native.start_controlled(&launch, &profile, output(&file)),
            Err(Error::InvalidRequest)
        );
        assert_eq!(other.discard_reservation(id), Err(Error::InvalidRequest));
        let mut done = false;
        for _ in 0..200 {
            if let Observation::Known {
                state: ExecutionState::Ended,
                exit: Some(_),
                cleanup: Cleanup::Confirmed,
                ..
            } = other.observe(id, Some(&identity)).unwrap()
            {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done);
        fs::write(path.join("cgroup.events"), "populated 1").unwrap();
        assert!(matches!(
            native.observe(id, None),
            Ok(Observation::Known {
                state: ExecutionState::Exited,
                cleanup: Cleanup::Pending,
                ..
            })
        ));
        assert_eq!(other.release(id, &identity), Err(Error::Unavailable));
    }
}

#[test]
fn preserves_group_on_spawn_failure_and_rejects_replaced_groups() {
    let root = tempfile::tempdir().unwrap();
    let (mut native, mut launch, profile) = setup(root.path());
    let file = File::options().write(true).open("/dev/null").unwrap();
    let id = &launch.run_id;
    let path = root.path().join(id.as_str());
    launch.working_directory = "/missing-rustward-test-directory".into();
    assert_eq!(
        native.start_controlled(&launch, &profile, output(&file)),
        Ok(StartOutcome::Rejected)
    );
    let Observation::Known {
        identity,
        state: ExecutionState::Ended,
        ..
    } = native.observe(id, None).unwrap()
    else {
        panic!()
    };
    let mut recovered = Native::fixture(root.path());
    assert_eq!(recovered.kind(), SupervisorKind::Native);
    assert_eq!(recovered.observe(id, None).unwrap(), Observation::Uncertain);
    recovered.reference(id, Some(&identity)).unwrap();
    fs::write(path.join("cgroup.events"), "populated 1").unwrap();
    assert!(matches!(
        recovered.observe(id, Some(&identity)),
        Ok(Observation::Known {
            state: ExecutionState::Stopping,
            ..
        })
    ));
    assert_eq!(recovered.reference(id, None), Err(Error::IdentityMismatch));
    assert_eq!(
        recovered.stop(id, &identity, StopMode::Force),
        Ok(StopOutcome::Accepted)
    );
    assert_eq!(fs::read(path.join("cgroup.kill")).unwrap(), b"1");
    fs::rename(&path, root.path().join("previous")).unwrap();
    fs::create_dir(&path).unwrap();
    let mut replaced = Native::fixture(root.path());
    assert_eq!(
        replaced.reference(id, Some(&identity)),
        Err(Error::IdentityMismatch)
    );
    assert_eq!(
        replaced.stop(id, &identity, StopMode::Force),
        Err(Error::IdentityMismatch)
    );
    assert_eq!(recovered.release(id, &identity), Err(Error::Unavailable));
    fs::remove_dir(path).unwrap();
    assert_eq!(replaced.observe(id, None).unwrap(), Observation::Missing);
    replaced.discard_reservation(id).unwrap();
}

#[test]
fn refuses_unconfigured_delegation() {
    let root = tempfile::tempdir().unwrap();
    let mut native = Native::fixture(root.path());
    let id = RunId::new(&"b".repeat(64)).unwrap();
    assert_eq!(native.reserve(&id), Err(Error::Unavailable));
    assert_eq!(native.reference(&id, None), Err(Error::Unavailable));
}

#[test]
fn join_requires_a_writable_group_and_the_original_parent() {
    const CHILD: &str = "RUSTWARD_TEST_CGROUP_JOIN";
    if let Some(pid) = std::env::var_os(CHILD) {
        let pid = pid.to_str().unwrap().parse().unwrap();
        assert!(join(&File::open("/dev/null").unwrap(), pid).is_err());
        let group = tempfile::tempfile().unwrap();
        assert_eq!(
            join(&group, 0).unwrap_err().raw_os_error(),
            Some(libc::ESRCH)
        );
        join(&group, pid).unwrap();
        assert_eq!(group.metadata().unwrap().len(), 2);
        assert_eq!(
            unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) },
            1
        );
        assert_ne!(
            unsafe { libc::fcntl(group.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
        return;
    }
    assert!(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native::tests::join_requires_a_writable_group_and_the_original_parent"
            ])
            .env(CHILD, std::process::id().to_string())
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn recovery_refuses_evidence_from_another_boot_or_namespace() {
    let root = tempfile::tempdir().unwrap();
    let (native, launch, _) = setup(root.path());
    let id = &launch.run_id;
    let group = native.root.load(id).unwrap();
    let stamp = group.stamp().unwrap();
    let fields: Vec<_> = stamp.split_whitespace().collect();
    assert_eq!(fields.len(), 6);
    let mut reopened = Native::fixture(root.path());
    for (index, changed) in [
        (0, "previous-boot"),
        (1, "previous-cgroup-namespace"),
        (2, "previous-mount-namespace"),
        (3, "previous-mount"),
        (4, "previous-device"),
        (5, "previous-inode"),
    ] {
        let mut previous = fields.clone();
        previous[index] = changed;
        let evidence = Execution::identity(group.path(), &previous.join(" "));
        assert_eq!(
            reopened.reference(id, Some(&evidence)),
            Err(Error::IdentityMismatch)
        );
        assert_eq!(
            reopened.observe(id, Some(&evidence)),
            Err(Error::IdentityMismatch)
        );
        assert_eq!(
            reopened.stop(id, &evidence, StopMode::Force),
            Err(Error::IdentityMismatch)
        );
        assert_eq!(
            reopened.release(id, &evidence),
            Err(Error::IdentityMismatch)
        );
        assert_eq!(
            fs::read(root.path().join(id.as_str()).join("cgroup.kill")).unwrap(),
            b""
        );
    }
    reopened
        .reference(id, Some(&Execution::identity(group.path(), &stamp)))
        .unwrap();
}

#[test]
fn emergency_stop_retries_until_the_program_can_receive_the_signal() {
    let root = tempfile::tempdir().unwrap();
    let (native, launch, _) = setup(root.path());
    let mut emergency = native.clone();
    let id = &launch.run_id;
    for stage in [Stage::Reserved, Stage::Spawning] {
        let identity = {
            let mut runs = native.runs.lock().unwrap();
            let run = runs.get_mut(id.as_str()).unwrap();
            run.stage = stage;
            run.id.clone()
        };
        for mode in [StopMode::Graceful, StopMode::Force] {
            assert_eq!(
                emergency.stop(id, &identity, mode),
                Ok(StopOutcome::Uncertain)
            );
        }
    }
}

#[test]
fn observation_retries_recovery_after_temporary_loss_of_access() {
    let root = tempfile::tempdir().unwrap();
    let (native, launch, _) = setup(root.path());
    let id = &launch.run_id;
    let identity = native.runs.lock().unwrap()[id.as_str()].id.clone();
    let path = root.path().join(id.as_str());
    let hidden = root.path().join("hidden");
    fs::write(path.join("cgroup.events"), "populated 1").unwrap();
    fs::rename(&path, &hidden).unwrap();
    let mut reopened = Native::fixture(root.path());
    assert_eq!(
        reopened.reference(id, Some(&identity)),
        Err(Error::Unavailable)
    );
    fs::rename(&hidden, &path).unwrap();
    assert!(matches!(
        reopened.observe(id, Some(&identity)),
        Ok(Observation::Known {
            cleanup: Cleanup::Pending,
            ..
        })
    ));
    assert_eq!(
        reopened.stop(id, &identity, StopMode::Force),
        Ok(StopOutcome::Accepted)
    );
}
