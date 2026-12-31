use super::*;
use crate::{
    dispatch::{Limits, Session},
    safety::Safety,
};
use std::os::unix::fs::{PermissionsExt, symlink};

pub(crate) fn private_directory() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

#[test]
fn ordinary_opens_do_not_create_missing_state() {
    let temp = private_directory();
    let root = temp.path();
    let database = root.join("state.db");
    assert!(prepare(root).is_err());
    assert!(Session::open(&database, Limits::default()).is_err());
    assert!(Store::open(&database).is_err());
    assert!(fs::read_dir(root).unwrap().next().is_none());
    Store::initialize(&database).unwrap();
    for name in [
        "state.db",
        "installation",
        "maintenance/lock",
        "output",
        "recovery",
    ] {
        let original = root.join(name);
        let moved = root.join("saved");
        fs::rename(&original, &moved).unwrap();
        assert!(prepare(root).is_err());
        assert!(Store::open(&database).is_err());
        assert!(!original.exists());
        fs::rename(moved, original).unwrap();
        Store::open(&database).unwrap();
    }
}

#[test]
fn aliases_and_replaced_files_cannot_take_ownership() {
    let temp = private_directory();
    let root = temp.path().join("state");
    create_directory(&root).unwrap();
    let database = root.join("state.db");
    Store::initialize(&database).unwrap();
    let guard = prepare(&root).unwrap();
    let original = root.join(LOCK);
    let saved = root.join("saved");
    fs::rename(&original, &saved).unwrap();
    write(&original, &[]).unwrap();
    assert!(prepare(&root).is_err());
    fs::remove_file(&original).unwrap();
    fs::rename(&saved, &original).unwrap();
    let alias = temp.path().join("alias");
    symlink(&root, &alias).unwrap();
    assert!(identity(&alias.join("state.db")).is_err());
    for name in ["state.db", LOCK, INSTALLATION] {
        let path = root.join(name);
        fs::hard_link(&path, &saved).unwrap();
        assert!(identity(&database).is_err());
        fs::remove_file(&saved).unwrap();
        fs::rename(&path, &saved).unwrap();
        symlink(&saved, &path).unwrap();
        assert!(identity(&database).is_err());
        fs::remove_file(&path).unwrap();
        fs::rename(&saved, &path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(identity(&database).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    drop(guard);
    prepare(&root).unwrap();
    let moved = temp.path().join("moved");
    fs::rename(&root, &moved).unwrap();
    assert!(prepare(&moved).is_err());
    create_directory(&root).unwrap();
    assert!(prepare(&root).is_err());
    assert!(fs::read_dir(root).unwrap().next().is_none());
}

#[test]
fn preparation_ownership_transfers_once_and_survives_through_stopping() {
    let temp = private_directory();
    let root = temp.path();
    let database = root.join("state.db");
    Store::initialize(&database).unwrap();
    let safety = Safety::default().prepared(prepare(root).unwrap());
    assert_eq!(lock(&database).err(), Some(Error::OwnerBusy));
    let open = || Session::open_with_safety(&database, Limits::default(), safety.clone());
    let session = open().unwrap();
    assert_eq!(open().err(), Some(Error::OwnerBusy));
    drop(session);
    assert_eq!(lock(&database).err(), Some(Error::OwnerBusy));
    drop(safety);
    prepare(root).unwrap();
}

#[test]
fn only_a_matching_pending_database_can_be_published() {
    let temp = private_directory();
    let path = temp.path();
    let root = directory(path).unwrap();
    let database = path.join("state.db");
    create_layout(path, &root).unwrap();
    let id = pending(path, &root, &database).unwrap();
    assert!(prepare(path).is_err());
    Store::create_bound(&database, &[0; 32]).unwrap();
    assert!(prepare(path).is_err());
    assert!(identity(&database).is_err());
    fs::remove_file(&database).unwrap();
    Store::create_bound(&database, &id).unwrap();
    assert!(Store::open(&database).is_err());
    prepare(path).unwrap();
    assert_eq!(identity(&database), Ok(id));
    assert!(!path.join(PENDING).exists());
    Store::open(&database).unwrap();
}

#[test]
fn restart_finishes_publication_after_a_process_exits_with_the_lock() {
    const CHILD: &str = "RUSTWARD_TEST_PENDING_DATABASE";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = Path::new(&path);
        let root = directory(path).unwrap();
        create_layout(path, &root).unwrap();
        let _guard = owner(&root).unwrap();
        let database = path.join("state.db");
        let id = pending(path, &root, &database).unwrap();
        let _store = Store::create_bound(&database, &id).unwrap();
        std::process::exit(71);
    }
    let temp = private_directory();
    let path = temp.path();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(
            "installation::tests::restart_finishes_publication_after_a_process_exits_with_the_lock",
        )
        .env(CHILD, path)
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(71), "{child:?}");
    let database = path.join("state.db");
    let before = fs::read(&database).unwrap();
    let pending = fs::read(path.join(PENDING)).unwrap();
    assert!(Store::open(&database).is_err());
    let guard = prepare(path).unwrap();
    assert_eq!(fs::read(path.join(INSTALLATION)).unwrap(), pending);
    assert_eq!(fs::read(&database).unwrap(), before);
    assert_eq!(lock(&database).err(), Some(Error::OwnerBusy));
    drop(guard);
    Session::open(&database, Limits::default()).unwrap();
}

#[test]
fn moving_a_database_cannot_bypass_the_lock_or_change_the_installation() {
    let a = private_directory();
    let b = private_directory();
    let original = a.path().join("state.db");
    let other = b.path().join("state.db");
    Store::initialize(&original).unwrap();
    Store::initialize(&other).unwrap();
    let guard = prepare(a.path()).unwrap();
    fs::rename(&original, a.path().join("saved.db")).unwrap();
    fs::rename(&other, &original).unwrap();
    assert_eq!(lock(&original).err(), Some(Error::OwnerBusy));
    assert!(Store::open(&original).is_err());
    let safety = Safety::default().prepared(guard);
    assert!(Session::open_with_safety(&other, Limits::default(), safety.clone()).is_err());
    assert!(safety.failed());
    drop(safety);
    assert!(Session::open(&original, Limits::default()).is_err());
}

#[test]
fn work_and_state_require_separate_directories() {
    let state = private_directory();
    let work = private_directory();
    check_work(state.path(), work.path()).unwrap();
    assert!(check_work(state.path(), state.path()).is_err());
    let alias = work.path().join("alias");
    symlink(state.path(), &alias).unwrap();
    assert!(check_work(state.path(), &alias).is_err());
}

#[test]
fn state_members_cannot_cross_a_mount_boundary() {
    let root = File::open("/").unwrap();
    let error = open(&root, Path::new("proc"), OFlags::DIRECTORY | OFlags::RDONLY).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EXDEV));
}

fn provision(path: &Path) {
    write(&path.join(NEW), format!("{}\n", path.display()).as_bytes()).unwrap();
}

#[test]
fn first_use_requires_a_private_correctly_addressed_marker_and_empty_directory() {
    let temp = private_directory();
    let path = temp.path();
    let marker = path.join(NEW);
    let database = path.join("state.db");
    write(&marker, b"/wrong/path\n").unwrap();
    assert!(prepare(path).is_err());
    fs::remove_file(&marker).unwrap();
    provision(path);
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(prepare(path).is_err());
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
    let alias = path.join("alias");
    fs::hard_link(&marker, &alias).unwrap();
    assert!(prepare(path).is_err());
    fs::remove_file(&alias).unwrap();
    write(&database, b"old database").unwrap();
    assert!(prepare(path).is_err());
    assert_eq!(fs::read(&database).unwrap(), b"old database");
    fs::remove_file(&database).unwrap();
    assert!(!path.join("maintenance").exists());
    assert!(Store::open(&database).is_err());
    assert!(Session::open(&database, Limits::default()).is_err());
    assert!(marker.exists());
    prepare(path).unwrap();
    assert!(!marker.exists());
    let id = identity(&database).unwrap();
    prepare(path).unwrap();
    assert_eq!(identity(&database), Ok(id));
    provision(path);
    assert!(prepare(path).is_err());
    assert!(Store::open(&database).is_err());
    assert!(marker.exists());
}

#[test]
fn first_use_resumes_the_recorded_operation_before_marker_removal() {
    let temp = private_directory();
    let path = temp.path();
    let root = directory(path).unwrap();
    let database = path.join("state.db");
    provision(path);
    create_layout(path, &root).unwrap();
    assert!(prepare(path).is_err());
    let expected = pending(path, &root, &database).unwrap();
    let extra = path.join("output/unexpected");
    write(&extra, b"retained").unwrap();
    assert!(prepare(path).is_err());
    fs::remove_file(extra).unwrap();
    prepare(path).unwrap();
    assert_eq!(identity(&database), Ok(expected));
    assert!(!path.join(NEW).exists());
    assert!(!path.join(PENDING).exists());
    Store::open(&database).unwrap();
}

#[test]
fn only_one_concurrent_start_can_consume_the_marker() {
    let temp = private_directory();
    let path = temp.path();
    provision(path);
    let ready = std::sync::Barrier::new(2);
    let start = || {
        ready.wait();
        prepare(path)
    };
    let (a, b) = std::thread::scope(|scope| {
        let other = scope.spawn(start);
        (start(), other.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    assert!(a.err().or_else(|| b.err()).unwrap().contains("OwnerBusy"));
    assert!(!path.join(NEW).exists());
    Store::open(path.join("state.db")).unwrap();
}
