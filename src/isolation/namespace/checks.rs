use super::*;
use std::{os::unix::fs::PermissionsExt, process::Command};

#[test]
fn workload_id_requires_a_protected_file_and_distinct_nonzero_accounts() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("workload-id");
    let owner = root.path().metadata().unwrap().uid();
    let read = |owner, service| read_workload_id(open(&path, false).unwrap(), owner, service);
    for value in [
        "",
        "0",
        "1",
        "4294967295",
        "4294967296",
        "000000000002",
        "2 3",
    ] {
        fs::write(&path, value).unwrap();
        assert!(read(owner, 1).is_err(), "{value}");
    }
    fs::write(&path, "2\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(read(owner, 1).unwrap(), 2);
    assert!(read(owner, 0).is_err());
    assert!(read(owner ^ 1, 1).is_err());
    for mode in [0o664, 0o646] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        assert!(read(owner, 1).is_err());
    }
}

#[test]
fn unavailable_mount_cannot_publish_the_credential() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("missing/run/key");
    let source = tempfile::tempfile().unwrap();
    assert!(deliver(&mut mount, &path, source).is_err());
    assert!(!path.exists());
    assert!(verify_namespace(&File::open("/proc/self/ns/mnt").unwrap(), 1).is_err());
    assert!(verify_namespace(&File::open(root.path()).unwrap(), 1).is_err());
}

#[test]
fn workload_write_policy_applies_without_a_user_namespace() {
    const CHILD: &str = "RUSTWARD_LANDLOCK_TEST";
    if std::env::var_os(CHILD).is_some() {
        let invalid = tempfile::tempfile().unwrap();
        assert!(switch(&invalid, 1).is_err());
        assert_eq!(
            unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) },
            1
        );
        drop_caps().unwrap();
        if require_landlock().is_err() {
            eprintln!("Landlock ABI 6 unavailable");
            return;
        }
        let work = tempfile::tempdir().unwrap();
        restrict(work.path()).unwrap();
        fs::write(work.path().join("result"), b"ok").unwrap();
        File::options().write(true).open("/dev/null").unwrap();
        assert_eq!(
            File::options()
                .write(true)
                .open("/dev/zero")
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        return;
    }
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "isolation::namespace::checks::workload_write_policy_applies_without_a_user_namespace",
        ])
        .env(CHILD, "1")
        .status()
        .unwrap();
    assert!(result.success());
}

#[test]
fn mount_order_protects_sources_and_binds_the_original_work_directory() {
    let root = tempfile::tempdir_in("/dev/shm").unwrap();
    let work = root.path().join("work");
    let sources = root.path().join("encrypted");
    let destination = root.path().join("run/key");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&sources).unwrap();
    let dir = File::open(&work).unwrap();
    let mut mounted = Vec::new();
    let mut record =
        |source: &CStr, path: &Path, kind: Option<&CStr>, flags, options: Option<&CStr>| {
            if path == Path::new("/") {
                assert_eq!(flags, libc::MS_REC | libc::MS_PRIVATE);
            } else if path == work {
                assert_eq!(flags, libc::MS_BIND | libc::MS_REC);
                let held = fs::metadata(source.to_str().unwrap())?;
                assert_eq!(held.ino(), dir.metadata()?.ino());
                assert_ne!(held.ino(), work.metadata()?.ino());
            } else if path == Path::new("/dev/mqueue") {
                assert_eq!(kind, Some(c"mqueue"));
                assert_eq!(flags, libc::MS_NOEXEC | libc::MS_NODEV | libc::MS_NOSUID);
            } else {
                assert_eq!(kind, Some(c"tmpfs"));
                let private = libc::MS_NODEV | libc::MS_NOSUID;
                if path == sources {
                    assert_eq!(options, Some(c"mode=0000"));
                    assert_eq!(flags, private | libc::MS_RDONLY | libc::MS_NOEXEC);
                } else {
                    assert_eq!(options, Some(c"mode=0700"));
                    assert_eq!(flags, private);
                }
            }
            mounted.push(path.to_owned());
            Ok(())
        };
    let bind = private_mounts(&mut record, &work, &dir, &sources).unwrap();
    fs::rename(&work, root.path().join("original")).unwrap();
    let data = root.path().join("sample");
    fs::write(&data, b"sample").unwrap();
    mount_run(
        &mut record,
        &work,
        bind,
        Some((&destination, File::open(data).unwrap())),
    )
    .unwrap();
    assert_eq!(fs::read(&destination).unwrap(), b"sample");
    assert_eq!(
        mounted[..6],
        [
            Path::new("/"),
            &sources,
            Path::new("/tmp"),
            Path::new("/dev/shm"),
            root.path(),
            &work
        ]
    );
    assert_eq!(mounted[6], root.path());
}

#[test]
fn mount_setup_rejects_source_aliases_and_stops_on_the_first_error() {
    let root = tempfile::tempdir().unwrap();
    let dir = File::open(root.path()).unwrap();
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink(root.path(), &alias).unwrap();
    let mut count = 0;
    let result = private_mounts(
        &mut |_, _, _, _, _| {
            count += 1;
            Ok(())
        },
        root.path(),
        &dir,
        &alias,
    );
    assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(count, 1);
    let work = root.path().join("new");
    let result = mount_run(
        &mut |_, path, _, _, _| {
            assert_eq!(path, Path::new("/tmp"));
            Err(ErrorKind::PermissionDenied.into())
        },
        &work,
        dir,
        None,
    );
    assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert!(!work.exists());
}
