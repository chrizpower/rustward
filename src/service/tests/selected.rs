use super::*;
use std::{
    fs,
    io::Write,
    os::{fd::AsFd, unix::process::ExitStatusExt},
    process::ExitStatus,
};

#[test]
fn native_adapter_refuses_unreserved_starts_with_and_without_pipe_input() {
    let root = tempfile::tempdir().unwrap();
    let mut selected = SelectedSupervisor(Adapter::Native(Native::fixture(root.path())));
    assert_eq!(selected.kind(), SupervisorKind::Native);
    assert_eq!(
        selected.execution_uid().unwrap(),
        rustix::process::geteuid().as_raw()
    );
    let launch = Launch {
        run_id: RunId::new(&"c".repeat(64)).unwrap(),
        credential_file: None,
        executable: "/runtime/bin/task".into(),
        arguments: vec![],
        working_directory: "/runtime".into(),
        cleanup_grace: DEFAULT_CLEANUP_GRACE,
    };
    let sink = fs::File::open("/dev/null").unwrap();
    let output = || Output {
        stdout: sink.as_fd(),
        stderr: sink.as_fd(),
    };
    let profile = Profile::build(1234, "/runtime".as_ref(), "/work".as_ref(), None).unwrap();
    assert_eq!(
        selected.start(&launch, output()),
        Err(Error::InvalidRequest)
    );
    assert_eq!(
        selected.start_controlled(&launch, &profile, output()),
        Err(Error::InvalidRequest)
    );
    let (pipe, mut writer) = crate::credentials::pipe::channel().unwrap();
    writer.write_all(b"synthetic").unwrap();
    drop(writer);
    let input = pipe.finish(ExitStatus::from_raw(0)).unwrap();
    assert_eq!(
        selected.start_pipe(&launch, Some(&profile), output(), input),
        Err(Error::InvalidRequest)
    );
    assert_eq!(
        selected.observe(&launch.run_id, None).unwrap(),
        Observation::Missing
    );
    assert!(root.path().read_dir().unwrap().next().is_none());
}

#[test]
fn native_adapter_rejects_unknown_ownership_and_protects_existing_groups() {
    let root = tempfile::tempdir().unwrap();
    let mut selected = SelectedSupervisor(Adapter::Native(Native::fixture(root.path())));
    let id = RunId::new(&"d".repeat(64)).unwrap();
    selected.discard_reservation(&id).unwrap();
    let group = root.path().join(id.as_str());
    fs::create_dir(&group).unwrap();
    fs::write(group.join("cgroup.events"), "populated 1\n").unwrap();
    fs::write(group.join("cgroup.kill"), "").unwrap();
    assert_eq!(selected.reserve(&id), Err(Error::Unavailable));
    assert_eq!(selected.reference(&id, None), Err(Error::IdentityMismatch));
    assert_eq!(selected.observe(&id, None), Ok(Observation::Uncertain));
    assert!(selected.discard_reservation(&id).is_err());
    fs::write(group.join("cgroup.events"), "populated 0\n").unwrap();
    selected.reference(&id, None).unwrap();
    let stale = ExecutionIdentity {
        invocation: [1; 16],
        control_group: "/wrong".into(),
    };
    let mut other = selected.clone();
    assert_eq!(
        other.observe(&id, Some(&stale)),
        Err(Error::IdentityMismatch)
    );
    assert_eq!(
        other.stop(&id, &stale, StopMode::Force),
        Err(Error::IdentityMismatch)
    );
    assert_eq!(other.release(&id, &stale), Err(Error::IdentityMismatch));
    assert_eq!(fs::read(group.join("cgroup.kill")).unwrap(), b"");
}

#[test]
fn startup_distinguishes_missing_isolation_from_adapter_failures() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    const CHILD: &str = "RUSTWARD_ADAPTER_FAILURE_TEST";
    if std::env::var_os(CHILD).is_none() {
        let result=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","service::selected::tests::startup_distinguishes_missing_isolation_from_adapter_failures"])
            .env(CHILD,"1")
            .env("DBUS_SESSION_BUS_ADDRESS","invalid-test-address")
            .output().unwrap();
        assert!(result.status.success(), "{result:?}");
        return;
    }
    let limits = RunResources::default();
    let bus = SelectedSupervisor::connect(SupervisorKind::Systemd, limits)
        .err()
        .unwrap();
    assert!(bus.starts_with("user bus:"), "{bus}");
    let original = getrlimit(Resource::Nofile);
    let mut denied = original;
    denied.current = Some(0);
    setrlimit(Resource::Nofile, denied).unwrap();
    let native = SelectedSupervisor::connect(SupervisorKind::Native, limits)
        .err()
        .unwrap();
    let errors = [SupervisorKind::Native, SupervisorKind::Systemd]
        .map(|kind| SelectedSupervisor::open(kind, limits).err().unwrap());
    setrlimit(Resource::Nofile, original).unwrap();
    assert!(native.starts_with("native preflight:"), "{native}");
    for error in errors {
        assert!(
            error.starts_with("Workload isolation unavailable:"),
            "{error}"
        );
    }
}
