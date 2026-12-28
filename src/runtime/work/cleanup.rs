use crate::isolation::namespace;
use rustix::{
    fs::{
        AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, fcntl_getfl, openat2, statat, unlinkat,
    },
    io::Errno,
    process::{self, DumpableBehavior, Signal},
};
use std::{
    ffi::CStr,
    fs::File,
    io,
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::{MetadataExt, PermissionsExt},
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const RESOLVE: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_XDEV);
const DEPTH: u8 = 128;
const TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn remove_run(root: &File, name: &CStr, owner: u32) -> io::Result<()> {
    remove_tree(root, name, 0, owner, Some(Instant::now() + TIMEOUT))
}

fn remove_tree(
    parent: &File,
    name: &CStr,
    depth: u8,
    owner: u32,
    deadline: Option<Instant>,
) -> io::Result<()> {
    if depth >= DEPTH {
        return Err(Errno::LOOP.into());
    }
    let directory = match openat2(
        parent,
        name,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        RESOLVE,
    ) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let meta = directory.metadata()?;
    if depth == 0 && meta.mode() & 0o077 != 0 {
        return Err(Errno::PERM.into());
    }
    if meta.uid() == owner {
        remove_contents(&directory, depth, owner, deadline)?;
    } else if let Some(deadline) = deadline
        && depth > 0
        && meta.uid() == namespace::workload_uid()?
    {
        delegate(directory.try_clone()?, depth, deadline)?;
    } else {
        return Err(Errno::PERM.into());
    }
    let current = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if current.st_dev != meta.dev() || current.st_ino != meta.ino() {
        return Err(Errno::STALE.into());
    }
    unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

fn remove_contents(
    handle: &File,
    depth: u8,
    owner: u32,
    deadline: Option<Instant>,
) -> io::Result<()> {
    let meta = handle.metadata()?;
    if !meta.is_dir() || meta.uid() != owner {
        return Err(Errno::PERM.into());
    }
    if deadline.is_none() && meta.mode() & 0o700 != 0o700 {
        // fchmod does not accept O_PATH handles. Keep the same directory across renames.
        std::fs::set_permissions(
            format!("/proc/self/fd/{}", handle.as_raw_fd()),
            std::fs::Permissions::from_mode(0o700),
        )?;
    }
    let directory = File::from(openat2(
        handle,
        c".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        RESOLVE,
    )?);
    for entry in Dir::read_from(&directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let stat = statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            remove_tree(&directory, name, depth + 1, owner, deadline)?;
        } else {
            unlinkat(&directory, name, AtFlags::empty())?;
        }
    }
    directory.sync_all()
}

fn helper(directory: File, depth: u8) -> Command {
    let mut child = Command::new("/proc/self/exe");
    child
        .arg("clean-work")
        .env_clear()
        .env("RUSTWARD_CLEAN_DEPTH", depth.to_string())
        .current_dir("/")
        .stdin(directory)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    child
}

fn delegate(directory: File, depth: u8, deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        return Err(Errno::TIMEDOUT.into());
    }
    wait(helper(directory, depth).spawn()?, deadline)
}

fn wait(mut child: std::process::Child, deadline: Instant) -> io::Result<()> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(Errno::PERM.into()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            result => {
                let _ = child.kill();
                child.wait()?;
                return Err(result.err().unwrap_or_else(|| Errno::TIMEDOUT.into()));
            }
        }
    }
}

fn check_handle(directory: &File, depth: u8, owner: u32) -> io::Result<()> {
    let meta = directory.metadata()?;
    if !(1..DEPTH).contains(&depth)
        || !meta.is_dir()
        || meta.uid() != owner
        || !fcntl_getfl(directory)?.contains(OFlags::PATH)
    {
        return Err(Errno::PERM.into());
    }
    Ok(())
}

fn clean() -> io::Result<()> {
    let parent = process::getppid().ok_or(Errno::SRCH)?;
    let directory = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let depth = match std::env::var("RUSTWARD_CLEAN_DEPTH") {
        Ok(value) => value.parse().map_err(|_| Errno::INVAL)?,
        Err(std::env::VarError::NotPresent) => 1,
        Err(_) => return Err(Errno::INVAL.into()),
    };
    let uid = namespace::workload_uid()?;
    if uid == 0 || uid == rustix::process::geteuid().as_raw() {
        return Err(Errno::PERM.into());
    }
    check_handle(&directory, depth, uid)?;
    namespace::switch_user()?;
    process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    process::set_parent_process_death_signal(Some(Signal::KILL))?;
    if process::getppid() != Some(parent) || process::geteuid().as_raw() != uid {
        return Err(Errno::PERM.into());
    }
    remove_contents(&directory, depth, uid, None)
}

pub fn clean_work() -> Result<(), String> {
    clean().map_err(|_| "Work directory cleanup failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    fn handle(path: &std::path::Path) -> File {
        openat2(
            rustix::fs::CWD,
            path,
            OFlags::PATH | OFlags::DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .unwrap()
        .into()
    }

    #[test]
    fn helper_requires_bounded_depth_and_an_owned_path_descriptor() {
        let root = tempfile::tempdir().unwrap();
        let dir = handle(root.path());
        let uid = process::geteuid().as_raw();
        for depth in [1, DEPTH - 1] {
            check_handle(&dir, depth, uid).unwrap();
        }
        for depth in [0, DEPTH, u8::MAX] {
            assert!(check_handle(&dir, depth, uid).is_err());
        }
        assert!(check_handle(&dir, 1, uid + 1).is_err());
        assert!(check_handle(&File::open(root.path()).unwrap(), 1, uid).is_err());
        assert!(check_handle(&tempfile::tempfile().unwrap(), 1, uid).is_err());
        let command = helper(dir, 7);
        assert_eq!(command.get_program(), "/proc/self/exe");
        assert!(command.get_args().eq(["clean-work"]));
        assert_eq!(command.get_current_dir(), Some(std::path::Path::new("/")));
        let env = command.get_envs().collect::<Vec<_>>();
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, "RUSTWARD_CLEAN_DEPTH");
        assert_eq!(env[0].1.unwrap(), "7");
    }

    #[test]
    fn helper_rejects_invalid_input_before_deleting_anything() {
        if std::env::var_os("RUSTWARD_BAD_CLEAN_INPUT").is_some() {
            assert_eq!(clean_work().unwrap_err(), "Work directory cleanup failed");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let keep = root.path().join("keep");
        fs::write(&keep, b"untouched").unwrap();
        for depth in [None, Some("invalid"), Some("128")] {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "runtime::work::cleanup::tests::helper_rejects_invalid_input_before_deleting_anything"])
                .env("RUSTWARD_BAD_CLEAN_INPUT","1")
                .env_remove("RUSTWARD_CLEAN_DEPTH")
                .stdin(handle(root.path()));
            if let Some(value) = depth {
                cmd.env("RUSTWARD_CLEAN_DEPTH", value);
            }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(fs::read(&keep).unwrap(), b"untouched");
        }
    }

    #[test]
    fn inherited_handle_limits_cleanup_to_the_selected_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("private");
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let keep = root.path().join("keep");
        fs::write(&keep, b"retained").unwrap();
        fs::write(dir.join("nested/data"), b"expired").unwrap();
        symlink(root.path(), dir.join("nested/alias")).unwrap();
        let owner = process::geteuid().as_raw();
        assert!(remove_contents(&handle(&dir), 1, owner + 1, None).is_err());
        assert!(remove_contents(&handle(&dir), DEPTH - 1, owner, None).is_err());
        let opened = handle(&dir);
        let moved = root.path().join("moved");
        fs::rename(&dir, &moved).unwrap();
        symlink(root.path(), &dir).unwrap();
        remove_contents(&opened, 1, owner, None).unwrap();
        assert_eq!(fs::read(keep).unwrap(), b"retained");
        assert_eq!(moved.read_dir().unwrap().count(), 0);
        assert!(dir.is_symlink());
    }

    #[test]
    fn cleaner_restores_owner_access_only_on_held_workload_directories() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("private");
        let nested = dir.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("expired"), b"data").unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
        let opened = handle(&dir);
        let owner = process::geteuid().as_raw();
        assert!(remove_contents(&opened, 1, owner + 1, None).is_err());
        assert_eq!(opened.metadata().unwrap().mode() & 0o777, 0);
        let moved = root.path().join("moved");
        fs::rename(&dir, &moved).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        remove_contents(&opened, 1, owner, None).unwrap();
        assert_eq!(opened.metadata().unwrap().mode() & 0o777, 0o700);
        assert_eq!(moved.read_dir().unwrap().count(), 0);
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o555);
    }

    #[test]
    fn remove_run_requires_a_private_service_directory() {
        let root = tempfile::tempdir().unwrap();
        let parent = File::open(root.path()).unwrap();
        let dir = root.path().join("run");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).unwrap();
        let owner = process::geteuid().as_raw();
        assert!(remove_run(&parent, c"run", owner).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(remove_run(&parent, c"run", owner + 1).is_err());
        assert!(dir.exists());
        remove_run(&parent, c"run", owner).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn failed_and_stalled_children_cannot_confirm_cleanup() {
        let until = Instant::now() + Duration::from_secs(5);
        wait(Command::new("/usr/bin/true").spawn().unwrap(), until).unwrap();
        assert!(wait(Command::new("/usr/bin/false").spawn().unwrap(), until).is_err());
        let sleep = Command::new("/usr/bin/sleep").arg("30").spawn().unwrap();
        let err = wait(sleep, Instant::now()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        let expired = Instant::now();
        assert!(delegate(File::open("/dev/null").unwrap(), 1, expired).is_err());
    }
}
