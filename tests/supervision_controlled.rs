#![cfg(target_os = "linux")]

use rustward::{config::RunResources, supervision::*, systemd::*};
use std::{fs::File, os::fd::AsFd, path::Path, time::Duration};
use zbus::Variant;
struct ManagerFake {
    uid: u32,
    names: Vec<String>,
    calls: usize,
    resources: bool,
}
impl Manager for ManagerFake {
    fn version(&mut self) -> Result<String, ManagerError> {
        Ok("257".into())
    }
    fn authenticated_uid(&mut self) -> Result<u32, ManagerError> {
        Ok(self.uid)
    }
    fn environment_names(&mut self) -> Result<Vec<String>, ManagerError> {
        Ok(self.names.clone())
    }
    fn start(&mut self, _: &str, properties: &[(&str, Variant<'_>)]) -> Result<(), ManagerError> {
        let get = |name| &properties.iter().find(|(key, _)| *key == name).unwrap().1;
        assert_eq!(get("NoNewPrivileges"), &Variant::from(true));
        assert_eq!(get("CapabilityBoundingSet"), &Variant::from(0u64));
        assert_eq!(get("AmbientCapabilities"), &Variant::from(0u64));
        if self.resources {
            assert_eq!(get("MemoryMax"), &Variant::from(67_108_864_u64));
            assert_eq!(get("TasksMax"), &Variant::from(32_u64));
            assert_eq!(get("CPUQuotaPerSecUSec"), &Variant::from(1_500_000_u64));
        } else {
            for name in ["MemoryMax", "TasksMax", "CPUQuotaPerSecUSec"] {
                assert!(!properties.iter().any(|(key, _)| *key == name));
            }
        }
        assert_eq!(
            get("ExecStartEx"),
            &Variant::new(vec![(
                "/pinned/launcher",
                vec![
                    "/pinned/launcher",
                    "/runtime=a",
                    "/work dir",
                    "/runtime=a/bin/task=b",
                    "a=b",
                    "two words",
                    "$HOME %i; *",
                    ""
                ],
                vec!["no-env-expand"]
            )])
        );
        let unset = get("UnsetEnvironment").try_clone().unwrap();
        let names: Vec<String> = unset.try_into().unwrap();
        assert!(names.contains(&"SYNTHETIC_INHERITED".into()));
        assert!(names.contains(&"RUSTWARD_WORK_DIRECTORY".into()));
        assert!(names.contains(&"LD_PRELOAD".into()));
        assert!(names.contains(&"GLIBC_TUNABLES".into()));
        self.calls += 1;
        Ok(())
    }
    fn snapshot(&mut self, _: &str) -> Result<Snapshot, ManagerError> {
        unreachable!()
    }
    fn stop(&mut self, _: &str, _: StopMode) -> Result<(), ManagerError> {
        unreachable!()
    }
    fn release(&mut self, _: &str) -> Result<(), ManagerError> {
        unreachable!()
    }
}
struct Groups;
impl Cgroups for Groups {
    fn state(&mut self, _: &str) -> GroupState {
        unreachable!()
    }
}
#[test]
fn controlled_start_pins_uid_drops_privileges_and_preserves_command_arguments() {
    let profile = Profile::with_launcher(
        1000,
        Path::new("/runtime=a"),
        Path::new("/work dir"),
        Path::new("/pinned/launcher"),
    )
    .unwrap();
    let launch = Launch {
        credential_file: None,
        run_id: RunId::new(&"1".repeat(64)).unwrap(),
        executable: "/runtime=a/bin/task=b".into(),
        working_directory: "/runtime=a".into(),
        arguments: vec![
            "a=b".into(),
            "two words".into(),
            "$HOME %i; *".into(),
            "".into(),
        ],
        cleanup_grace: Duration::from_secs(30),
    };
    let file = File::open("/dev/null").unwrap();
    let mut required = launch.clone();
    required.credential_file =
        Some(CredentialFile::new("test-missing-credential", "sample").unwrap());
    let mut adapter = Systemd::new(
        ManagerFake {
            uid: 1000,
            names: vec![],
            resources: false,
            calls: 0,
        },
        Groups,
    )
    .unwrap();
    let error = tempfile::tempfile().unwrap();
    assert_eq!(
        adapter.start(
            &required,
            Output {
                stdout: file.as_fd(),
                stderr: error.as_fd()
            }
        ),
        Err(Error::InvalidRequest)
    );
    assert_eq!(
        adapter.start_controlled(
            &required,
            &profile,
            Output {
                stdout: file.as_fd(),
                stderr: error.as_fd()
            }
        ),
        Ok(StartOutcome::Rejected)
    );
    use std::os::unix::fs::FileExt;
    let mut diagnostic = [0; 128];
    let bytes = error.read_at(&mut diagnostic, 0).unwrap();
    assert_eq!(&diagnostic[..bytes], b"Required credential is missing.\n");
    for (uid, names, resources, expected) in [
        (
            1000,
            vec!["SYNTHETIC_INHERITED".into()],
            true,
            Ok(StartOutcome::Accepted),
        ),
        (
            1000,
            vec!["SYNTHETIC_INHERITED".into()],
            false,
            Ok(StartOutcome::Accepted),
        ),
        (1001, vec![], false, Err(Error::IdentityMismatch)),
        (
            1000,
            vec!["bad=name".into()],
            false,
            Err(Error::InvalidRequest),
        ),
        (1000, vec!["".into()], false, Err(Error::InvalidRequest)),
        (
            1000,
            vec!["a".into(); 4097],
            false,
            Err(Error::InvalidRequest),
        ),
    ] {
        let mut adapter = Systemd::new(
            ManagerFake {
                uid,
                names,
                calls: 0,
                resources,
            },
            Groups,
        )
        .unwrap();
        if resources {
            adapter = adapter.with_run_resources(RunResources {
                memory_max_bytes: 67_108_864_u64.try_into().ok(),
                tasks_max: 32_u32.try_into().ok(),
                cpu_quota_percent: 150_u32.try_into().ok(),
            });
        }
        assert_eq!(
            adapter.start_controlled(
                &launch,
                &profile,
                Output {
                    stdout: file.as_fd(),
                    stderr: file.as_fd()
                }
            ),
            expected
        );
    }
}
