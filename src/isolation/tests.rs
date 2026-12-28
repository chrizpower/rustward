use super::*;

#[test]
fn launch_report_requires_a_complete_status_and_explicit_start() {
    for data in [&[][..], &[2], &[0, 0, 0, 0], &[1, 0, 0, 0], &[1, 2]] {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(data).unwrap();
        drop(writer);
        assert!(receive(reader).is_err());
    }
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(&[0]).unwrap();
    writer.write_all(&libc::SIGTERM.to_ne_bytes()).unwrap();
    assert_eq!(receive(reader).unwrap().signal(), Some(libc::SIGTERM));
}

#[test]
fn matching_group_does_not_prove_start_without_monitor_confirmation() {
    let tid = unsafe { libc::gettid() } as u32;
    let membership = std::fs::read_to_string("/proc/thread-self/cgroup").unwrap();
    let group = membership.trim_end().strip_prefix("0::").unwrap();
    assert!(!confirmed(tid, group));
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(&[1, 0]).unwrap();
    writer.write_all(&(42i32 << 8).to_ne_bytes()).unwrap();
    assert_eq!(receive(reader).unwrap().code(), Some(42));
    assert!(confirmed(tid, group));
    assert!(!confirmed(tid, "/different"));
    assert!(!confirmed(u32::MAX, group));
}

#[test]
fn rejects_account_collisions_and_removes_probe_directories_on_failure() {
    let mut fixture = crate::controller::tests::native::Native::new(true);
    let roots = &mut fixture.roots;
    let publication = roots.runtimes.path().with_file_name("task-repositories");
    let owner = roots.runtimes.preparation_uid();
    assert!(probe_user(roots, owner, Command::new("/bin/true")).is_err());
    std::fs::create_dir(publication).unwrap();
    assert!(probe_user(roots, owner, Command::new("/bin/true")).is_err());
    let uid = 10000001;
    for program in ["/bin/false", "/missing-test-program"] {
        assert!(probe_user(roots, uid, Command::new(program)).is_err());
        assert!(roots.runtimes.workload_uid.is_none());
        assert_eq!(std::fs::read_dir(roots.work.path()).unwrap().count(), 0);
    }
    probe_user(roots, uid, Command::new("/bin/true")).unwrap();
    assert_eq!(roots.runtimes.workload_uid, Some(uid));
    assert_eq!(std::fs::read_dir(roots.work.path()).unwrap().count(), 0);
}

#[test]
fn pid_one_reaps_orphans_and_preserves_program_status() {
    const CHILD: &str = "RUSTWARD_REAPER_TEST";
    if let Some(dir) = std::env::var_os(CHILD) {
        assert_eq!(std::process::id(), 1);
        catch_term().unwrap();
        assert_eq!(
            unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) },
            0
        );
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "(sleep 0.1; exit 23) & sleep 0.05; exit 37"]);
        let (reader, writer) = std::io::pipe().unwrap();
        reap(command, Path::new(&dir), writer).unwrap();
        assert_eq!(receive(reader).unwrap().code(), Some(37));
        assert_eq!(wait_any().unwrap_err().raw_os_error(), Some(libc::ECHILD));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut unshare = Command::new("unshare");
    let options = [
        "--user",
        "--map-current-user",
        "--keep-caps",
        "--mount",
        "--ipc",
        "--pid",
        "--fork",
    ];
    if !Command::new("unshare")
        .args(options)
        .args(["--mount-proc", "true"])
        .status()
        .is_ok_and(|s| s.success())
    {
        eprintln!("Cannot create unprivileged PID namespace");
        return;
    }
    let status = unshare
        .args(options)
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "isolation::tests::pid_one_reaps_orphans_and_preserves_program_status",
            "--nocapture",
        ])
        .env(CHILD, dir.path())
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn write_probe_leaves_no_files_and_preserves_existing_data() {
    let root = tempfile::tempdir().unwrap();
    let dirs = ["work", "tmp", "shm"].map(|name| root.path().join(name));
    let paths = dirs.each_ref().map(|path| path.as_path());
    for path in paths {
        std::fs::create_dir(path).unwrap();
    }
    check_writes(paths).unwrap();
    for path in paths {
        assert_eq!(std::fs::read_dir(path).unwrap().count(), 0);
    }
    let existing = paths[1].join(".rustward-check");
    std::fs::write(&existing, b"original").unwrap();
    assert_eq!(
        check_writes(paths).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(existing).unwrap(), b"original");
}

#[test]
fn monitor_preserves_program_status_and_reaps_adopted_processes() {
    const CHILD: &str = "RUSTWARD_MONITOR_TEST";
    if let Ok(mode) = std::env::var(CHILD) {
        catch_term().unwrap();
        assert_eq!(
            unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
            0
        );
        let (reader, writer) = std::io::pipe().unwrap();
        let mut command = Command::new("/bin/sh");
        match mode.as_str() {
            "exit" => command.args(["-c", "(sleep 0.1; exit 23) & sleep 0.05; exit 37"]),
            "signal" => command.args(["-c", "kill -TERM $$"]),
            "missing" => {
                let result = supervise_program(Command::new("/missing-rustward-program"), writer);
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
                assert_eq!(
                    finish_monitor(reader).unwrap_err().kind(),
                    io::ErrorKind::UnexpectedEof
                );
                return;
            }
            _ => unreachable!(),
        };
        supervise_program(command, writer).unwrap();
        assert_eq!(wait_any().unwrap_err().raw_os_error(), Some(libc::ECHILD));
        finish_monitor(reader).unwrap();
    }
    for (mode, code, signal) in [
        ("exit", Some(37), None),
        ("signal", None, Some(libc::SIGTERM)),
        ("missing", Some(0), None),
    ] {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "isolation::tests::monitor_preserves_program_status_and_reaps_adopted_processes",
            ])
            .env(CHILD, mode)
            .status()
            .unwrap();
        assert_eq!((status.code(), status.signal()), (code, signal), "{mode}");
    }
}

#[test]
fn reaper_rejects_launch_outside_the_new_pid_namespace() {
    let work = tempfile::tempdir().unwrap();
    let (mut reader, writer) = std::io::pipe().unwrap();
    let mut command = Command::new("/usr/bin/touch");
    let marker = work.path().join("started");
    command.arg(&marker);
    assert_eq!(
        reap(command, work.path(), writer).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!marker.exists());
    assert_eq!(reader.read(&mut [0]).unwrap(), 0);
}
