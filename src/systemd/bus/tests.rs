use super::*;
use std::{
    io::Write,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{Arc, Mutex},
};
use zbus::Fd;

#[derive(Default)]
struct Calls {
    starts: usize,
    unit: Option<HashMap<String, OwnedVariant>>,
    stops: usize,
    kills: usize,
    releases: usize,
    references: usize,
    exited: bool,
    slice_group: String,
    owner: String,
    environment: Vec<String>,
}
struct FakeManager(Arc<Mutex<Calls>>);
#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl FakeManager {
    #[zbus(property)]
    fn environment(&self) -> Vec<String> {
        self.0.lock().unwrap().environment.clone()
    }
    #[zbus(property)]
    fn version(&self) -> &str {
        "257.13"
    }
    fn start_transient_unit(
        &self,
        name: &str,
        mode: &str,
        properties: Vec<(String, OwnedVariant)>,
        auxiliary: Vec<(String, Vec<(String, OwnedVariant)>)>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        assert_eq!(mode, "fail");
        assert!(auxiliary.is_empty());
        if name == format!("rustward-run-{}.service", "a".repeat(64)) {
            let count = properties.len();
            let values: HashMap<_, _> = properties.into_iter().collect();
            assert_eq!(values.len(), count);
            self.0.lock().unwrap().unit = Some(values);
            return Ok(OwnedObjectPath::try_from("/job/3").unwrap());
        }
        assert_eq!(name, "synthetic.service");
        assert_eq!(properties.len(), 1);
        let value = properties.into_iter().next().unwrap().1;
        let fd: Fd<'_> = value.try_into().unwrap();
        let fd: OwnedFd = fd.try_into().unwrap();
        let mut file = std::fs::File::from(fd);
        file.write_all(b"synthetic output").unwrap();
        self.0.lock().unwrap().starts += 1;
        Ok(OwnedObjectPath::try_from("/job/1").unwrap())
    }
    fn get_unit(&self, name: &str) -> zbus::fdo::Result<OwnedObjectPath> {
        if name == "missing" {
            return Err(zbus::fdo::Error::UnknownObject("synthetic".into()));
        }
        if name == "app.slice" {
            return Ok(OwnedObjectPath::try_from("/unit/slice").unwrap());
        }
        Ok(OwnedObjectPath::try_from("/unit/1").unwrap())
    }
    fn stop_unit(&self, name: &str, mode: &str) -> OwnedObjectPath {
        assert_eq!(name, "synthetic.service");
        assert_eq!(mode, "replace");
        self.0.lock().unwrap().stops += 1;
        OwnedObjectPath::try_from("/job/2").unwrap()
    }
    fn kill_unit(&self, name: &str, who: &str, signal: i32) {
        assert_eq!(name, "synthetic.service");
        assert_eq!(who, "all");
        assert_eq!(signal, 9);
        self.0.lock().unwrap().kills += 1;
    }
    fn ref_unit(&self, name: &str) {
        assert_eq!(name, "synthetic.service");
        self.0.lock().unwrap().references += 1;
    }
    fn unref_unit(&self, name: &str) {
        assert_eq!(name, "synthetic.service");
        self.0.lock().unwrap().releases += 1;
    }
}
struct FakeBus(Arc<Mutex<Calls>>);
#[zbus::interface(name = "org.freedesktop.DBus")]
impl FakeBus {
    fn get_name_owner(&self, name: &str) -> String {
        assert_eq!(name, DESTINATION);
        let owner = self.0.lock().unwrap().owner.clone();
        if owner.is_empty() {
            ":1.7".into()
        } else {
            owner
        }
    }
    fn get_connection_unix_user(&self, owner: &str) -> u32 {
        assert_eq!(owner, ":1.7");
        1000
    }
}
struct FakeUnit(Arc<Mutex<Calls>>);
#[zbus::interface(name = "org.freedesktop.systemd1.Unit")]
impl FakeUnit {
    #[zbus(property)]
    fn id(&self) -> &str {
        "synthetic.service"
    }
    #[zbus(property)]
    fn description(&self) -> &str {
        "synthetic"
    }
    #[zbus(property)]
    fn transient(&self) -> bool {
        true
    }
    #[zbus(property, name = "InvocationID")]
    fn invocation_id(&self) -> Vec<u8> {
        vec![1; 16]
    }
    #[zbus(property)]
    fn active_state(&self) -> &str {
        "active"
    }
    #[zbus(property)]
    fn sub_state(&self) -> &str {
        if self.0.lock().unwrap().exited {
            "exited"
        } else {
            "running"
        }
    }
    #[zbus(property)]
    fn job(&self) -> (u32, OwnedObjectPath) {
        (0, OwnedObjectPath::try_from("/").unwrap())
    }
}
struct FakeService(Arc<Mutex<Calls>>);
#[zbus::interface(name = "org.freedesktop.systemd1.Service")]
impl FakeService {
    #[zbus(property, name = "Type")]
    fn service_type(&self) -> &str {
        "exec"
    }
    #[zbus(property)]
    fn runtime_directory(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn control_group(&self) -> &str {
        if self.0.lock().unwrap().exited {
            ""
        } else {
            "/synthetic"
        }
    }
    #[zbus(property)]
    fn slice(&self) -> &str {
        "app.slice"
    }
    #[zbus(property, name = "MainPID")]
    fn main_pid(&self) -> u32 {
        if self.0.lock().unwrap().exited { 0 } else { 42 }
    }
    #[zbus(property)]
    fn exec_main_exit_timestamp_monotonic(&self) -> u64 {
        u64::from(self.0.lock().unwrap().exited)
    }
    #[zbus(property)]
    fn exec_main_code(&self) -> i32 {
        0
    }
    #[zbus(property)]
    fn exec_main_status(&self) -> i32 {
        0
    }
}

struct FakeSlice(Arc<Mutex<Calls>>);
#[zbus::interface(name = "org.freedesktop.systemd1.Slice")]
impl FakeSlice {
    #[zbus(property)]
    fn control_group(&self) -> String {
        self.0.lock().unwrap().slice_group.clone()
    }
}

fn peer() -> (Connection, UserBus, Arc<Mutex<Calls>>) {
    let (server, client) = UnixStream::pair().unwrap();
    let calls = Arc::new(Mutex::new(Calls::default()));
    let state = calls.clone();
    let thread = std::thread::spawn(move || {
        zbus::block_on(
            Builder::unix_stream(server)
                .server(zbus::Guid::generate())
                .p2p()
                .serve_at("/org/freedesktop/DBus", FakeBus(state.clone()))
                .serve_at(PATH, FakeManager(state.clone()))
                .serve_at("/unit/1", FakeUnit(state.clone()))
                .serve_at("/unit/1", FakeService(state.clone()))
                .serve_at("/unit/slice", FakeSlice(state))
                .build(),
        )
        .unwrap()
    });
    let bus = UserBus::open(Builder::unix_stream(client).p2p()).unwrap();
    (thread.join().unwrap(), bus, calls)
}

#[test]
fn a_stop_thread_can_use_the_shared_connection_while_the_controller_waits() {
    let (_server, mut bus, calls) = peer();
    let mut stop_bus = bus.clone();
    let stop = std::thread::spawn(move || stop_bus.stop("synthetic.service", StopMode::Force));
    assert_eq!(stop.join().unwrap(), Ok(()));
    assert_eq!(calls.lock().unwrap().kills, 1);
    assert_eq!(bus.version(), Ok("257.13".into()));
}

#[test]
fn exchanges_real_dbus_messages_with_a_private_test_peer() {
    let (_server, mut bus, calls) = peer();
    assert_eq!(bus.owner.as_deref(), Some(":1.7"));
    assert_eq!(bus.exited_group("bad/name", &mut HashMap::new()), None);
    assert_eq!(bus.version(), Ok("257.13".into()));
    let file = tempfile::tempfile().unwrap();
    bus.start(
        "synthetic.service",
        &[(
            "StandardOutputFileDescriptor",
            Variant::from(Fd::from(file.as_fd())),
        )],
    )
    .unwrap();
    let raw = bus.snapshot("synthetic.service").unwrap();
    assert_eq!(raw.main_pid, 42);
    assert_eq!(raw.invocation, vec![1; 16]);
    assert_eq!(raw.control_group, "/synthetic");
    assert!(raw.transient);
    assert_eq!(raw.service_type, "exec");
    assert_eq!(raw.job, 0);
    calls.lock().unwrap().exited = true;
    assert_eq!(bus.snapshot("synthetic.service").unwrap().control_group, "");
    calls.lock().unwrap().slice_group = "/synthetic/app.slice".into();
    assert_eq!(
        bus.snapshot("synthetic.service").unwrap().control_group,
        "/synthetic/app.slice/synthetic.service"
    );
    assert_eq!(bus.snapshot("alias.service").unwrap().control_group, "");
    assert_eq!(bus.snapshot("missing"), Err(ManagerError::Unavailable));
    bus.stop("synthetic.service", StopMode::Graceful).unwrap();
    bus.stop("synthetic.service", StopMode::Force).unwrap();
    bus.reference("synthetic.service").unwrap();
    bus.release("synthetic.service").unwrap();
    assert_eq!(bus.authenticated_uid(), Ok(1000));
    assert_eq!(bus.authenticated_uid(), Ok(1000));
    assert_eq!(bus.owner.as_deref(), Some(":1.7"));
    calls.lock().unwrap().environment =
        vec!["SYNTHETIC=private".into(), "LD_PRELOAD=synthetic".into()];
    assert_eq!(
        bus.environment_names(),
        Ok(vec!["SYNTHETIC".into(), "LD_PRELOAD".into()])
    );
    calls.lock().unwrap().environment = vec!["invalid".into()];
    assert_eq!(bus.environment_names(), Err(ManagerError::Unavailable));
    calls.lock().unwrap().environment = vec!["A=x".into(); 4097];
    assert_eq!(bus.environment_names(), Err(ManagerError::Unavailable));
    calls.lock().unwrap().owner = ":1.8".into();
    assert_eq!(bus.authenticated_uid(), Err(ManagerError::Unavailable));
    let calls = calls.lock().unwrap();
    assert_eq!(calls.references, 1);
    assert_eq!(
        (calls.starts, calls.stops, calls.kills, calls.releases),
        (1, 1, 1, 1)
    );
    let mut file = file;
    use std::io::{Read, Seek};
    file.rewind().unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "synthetic output");
}

#[test]
fn classifies_errors_without_exposing_details_and_rejects_bad_properties() {
    for (name, expected) in [
        ("org.freedesktop.systemd1.NoSuchUnit", ManagerError::Missing),
        (
            "org.freedesktop.systemd1.UnitExists",
            ManagerError::Conflict,
        ),
        (
            "org.freedesktop.DBus.Error.AccessDenied",
            ManagerError::Rejected,
        ),
        (
            "org.freedesktop.DBus.Error.InvalidArgs",
            ManagerError::Rejected,
        ),
        (
            "org.freedesktop.DBus.Error.NoReply",
            ManagerError::Unavailable,
        ),
    ] {
        let message = zbus::message::Message::signal("/", "org.example.Test", "Synthetic")
            .build(&())
            .unwrap();
        let error = zbus::Error::MethodError(
            name.try_into().unwrap(),
            Some("synthetic-private-data".into()),
            message,
        );
        assert_eq!(classify(error), expected);
    }
    assert_eq!(
        classify(zbus::Error::Failure("synthetic".into())),
        ManagerError::Unavailable
    );
    let mut props = HashMap::new();
    assert_eq!(
        get::<u32>(&mut props, "missing"),
        Err(ManagerError::Unavailable)
    );
    props.insert("wrong".into(), OwnedVariant::from(true));
    assert_eq!(
        get::<u32>(&mut props, "wrong"),
        Err(ManagerError::Unavailable)
    );
}

#[test]
fn isolated_start_only_forwards_validated_input_as_a_read_descriptor() {
    use crate::{
        credentials::pipe,
        supervision::*,
        systemd::{CgroupFs, Systemd},
    };
    use std::{io::Read, os::unix::process::ExitStatusExt, path::Path, process::ExitStatus};

    let (_server, bus, calls) = peer();
    let mut systemd = Systemd::new(bus, CgroupFs::default()).unwrap().isolated();
    let profile = Profile::with_launcher(
        1000,
        Path::new("/runtime"),
        Path::new("/work"),
        Path::new("/launcher"),
    )
    .unwrap()
    .with_python_environment(Path::new("/python"))
    .unwrap();
    let mut launch = Launch {
        run_id: RunId::new(&"a".repeat(64)).unwrap(),
        credential_file: None,
        executable: "/runtime/bin/task".into(),
        working_directory: "/runtime".into(),
        arguments: vec!["--literal".into()],
        cleanup_grace: DEFAULT_CLEANUP_GRACE,
    };
    let output = tempfile::tempfile().unwrap();
    let logs = || Output {
        stdout: output.as_fd(),
        stderr: output.as_fd(),
    };
    let input = || {
        let (pending, mut writer) = pipe::channel().unwrap();
        writer.write_all(b"synthetic\0input").unwrap();
        drop(writer);
        pending.finish(ExitStatus::from_raw(0)).unwrap()
    };
    let mismatch = Profile::for_run(1001, Path::new("/runtime"), Path::new("/work")).unwrap();
    let missing = Profile::build(1000, Path::new("/runtime"), Path::new("/work"), None).unwrap();
    for invalid in [None, Some(&mismatch), Some(&missing)] {
        assert_eq!(
            systemd.start_pipe(&launch, invalid, logs(), input()),
            Err(Error::InvalidRequest)
        );
    }
    launch.credential_file = Some(CredentialFile::new("task", "sample").unwrap());
    assert_eq!(
        systemd.start_pipe(&launch, Some(&profile), logs(), input()),
        Err(Error::InvalidRequest)
    );
    assert!(calls.lock().unwrap().unit.is_none());
    launch.credential_file = None;
    assert_eq!(
        systemd.start_pipe(&launch, Some(&profile), logs(), input()),
        Ok(StartOutcome::Accepted)
    );
    let mut values = calls.lock().unwrap().unit.take().unwrap();
    for name in [
        "StandardInput",
        "RuntimeDirectory",
        "RuntimeDirectoryMode",
        "Environment",
    ] {
        assert!(!values.contains_key(name));
    }
    assert_eq!(
        &**values.get("ExecStartEx").unwrap(),
        &Variant::new(vec![(
            "/launcher",
            vec![
                "/launcher",
                "--isolated",
                "--python-environment",
                "/python",
                "/runtime",
                "/work",
                "/runtime/bin/task",
                "--literal"
            ],
            vec!["no-env-expand"]
        )])
    );
    let reader: Fd<'_> = values
        .remove("StandardInputFileDescriptor")
        .unwrap()
        .try_into()
        .unwrap();
    let mut file = std::fs::File::from(OwnedFd::try_from(reader).unwrap());
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"synthetic\0input");
    assert!(file.write_all(b"x").is_err());

    assert_eq!(
        systemd.start_controlled(&launch, &profile, logs()),
        Ok(StartOutcome::Accepted)
    );
    let mut values = calls.lock().unwrap().unit.take().unwrap();
    assert_eq!(get::<String>(&mut values, "StandardInput").unwrap(), "null");
    assert!(!values.contains_key("StandardInputFileDescriptor"));

    launch.credential_file = Some(CredentialFile::metadata_fixture());
    assert!(crate::launcher::arguments(&launch, &profile, None).is_err());
    assert_eq!(
        systemd.start_controlled(&launch, &profile, logs()),
        Ok(StartOutcome::Accepted)
    );
    let mut values = calls.lock().unwrap().unit.take().unwrap();
    let directory = format!("rustward-credentials-{}", launch.run_id.as_str());
    assert_eq!(get::<String>(&mut values, "StandardInput").unwrap(), "null");
    assert!(!values.contains_key("StandardInputFileDescriptor"));
    assert_eq!(
        get::<u32>(&mut values, "RuntimeDirectoryMode").unwrap(),
        0o700
    );
    assert_eq!(
        get::<Vec<String>>(&mut values, "RuntimeDirectory").unwrap(),
        [directory.as_str()]
    );
    let args: Vec<(String, Vec<String>, Vec<String>)> = get(&mut values, "ExecStartEx").unwrap();
    assert_eq!(
        &args[0].1[2..6],
        &[
            "--credential-file",
            "sample",
            "/usr/bin/true",
            &format!("/run/user/1000/{directory}")
        ]
    );
}
