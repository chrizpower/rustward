use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::{
    ffi::{CStr, CString},
    fs::{self, File, OpenOptions},
    io::{self, Error, ErrorKind, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::Path,
};

fn check(n: i32) -> io::Result<()> {
    if n < 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(ErrorKind::PermissionDenied.into())
    }
}

fn open(path: &Path, directory: bool) -> io::Result<File> {
    let flags = OFlags::RDONLY
        | OFlags::CLOEXEC
        | OFlags::NONBLOCK
        | if directory {
            OFlags::DIRECTORY
        } else {
            OFlags::empty()
        };
    Ok(openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)?.into())
}

fn identity() -> io::Result<(File, u32)> {
    let id = Path::new("/run/rustward/workload-id");
    for ancestor in id.ancestors().skip(1) {
        let m = open(ancestor, true)?.metadata()?;
        require(m.uid() == 0 && m.mode() & 0o022 == 0)?;
    }
    let service = rustix::process::geteuid().as_raw();
    let id = read_workload_id(open(id, false)?, 0, service)?;
    let ns = open(Path::new("/run/rustward/workload"), false)?;
    verify_namespace(&ns, service)?;
    Ok((ns, id))
}

fn read_workload_id(file: File, owner: u32, service: u32) -> io::Result<u32> {
    let m = file.metadata()?;
    require(m.is_file() && m.uid() == owner && m.mode() & 0o022 == 0 && m.len() <= 11)?;
    let mut data = String::new();
    file.take(12).read_to_string(&mut data)?;
    let id = data.trim_end().parse::<u32>().map_err(Error::other)?;
    require(id != 0 && id != service && id != u32::MAX && service != 0)?;
    Ok(id)
}

fn verify_namespace(ns: &File, service: u32) -> io::Result<()> {
    let mut owner = u32::MAX;
    unsafe {
        check(libc::ioctl(
            ns.as_raw_fd(),
            libc::NS_GET_OWNER_UID,
            &mut owner,
        ))?;
        require(owner == service)?;
        let parent = libc::ioctl(ns.as_raw_fd(), libc::NS_GET_PARENT);
        check(parent)?;
        let handle = File::from_raw_fd(parent);
        require(handle.metadata()?.ino() == fs::metadata("/proc/self/ns/user")?.ino())?;
    }
    Ok(())
}

pub(crate) fn preflight() -> io::Result<()> {
    identity()?;
    require_landlock()
}

fn require_landlock() -> io::Result<()> {
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0usize,
            1,
        )
    };
    require(abi >= 6)
}

fn switch(ns: &File, id: u32) -> io::Result<()> {
    unsafe {
        check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0))?;
        check(libc::setns(ns.as_raw_fd(), libc::CLONE_NEWUSER))?;
    }
    for name in ["/proc/self/uid_map", "/proc/self/gid_map"] {
        let map = std::fs::read_to_string(name)?;
        verify_map(&map, id)?;
    }
    Ok(())
}

fn verify_map(map: &str, id: u32) -> io::Result<()> {
    let n = id.to_string();
    require(map.split_whitespace().eq([&n[..], &n[..], "1"]))
}

fn set_ids(id: u32) -> io::Result<()> {
    unsafe {
        check(libc::setgroups(0, std::ptr::null()))?;
        check(libc::setresgid(id, id, id))?;
        check(libc::setresuid(id, id, id))?;
    }
    Ok(())
}

pub(super) fn drop_caps() -> io::Result<()> {
    let header = [0x20080522u32, 0];
    let data = [0u32; 6];
    check(unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), data.as_ptr()) as i32 })
}

fn private_dir(path: &Path) -> io::Result<File> {
    let dir = open(path, true)?;
    let m = dir.metadata()?;
    require(m.uid() == rustix::process::geteuid().as_raw() && m.mode() & 0o7777 == 0o700)?;
    Ok(dir)
}

fn acl(id: u32) -> Vec<u8> {
    let mut data = 2_u32.to_le_bytes().to_vec();
    for (tag, perm, user) in [
        (1u16, 7u16, u32::MAX),
        (2, 7, id),
        (4, 0, u32::MAX),
        (16, 7, u32::MAX),
        (32, 0, u32::MAX),
    ] {
        data.extend(tag.to_le_bytes());
        data.extend(perm.to_le_bytes());
        data.extend(user.to_le_bytes());
    }
    data
}

const ACL: &CStr = c"system.posix_acl_access";

fn grant(dir: &File, id: u32) -> io::Result<()> {
    let data = acl(id);
    let mut actual = vec![0u8; data.len()];
    unsafe {
        check(libc::fsetxattr(
            dir.as_raw_fd(),
            ACL.as_ptr(),
            data.as_ptr().cast(),
            data.len(),
            libc::XATTR_CREATE,
        ))?;
        let n = libc::fgetxattr(
            dir.as_raw_fd(),
            ACL.as_ptr(),
            actual.as_mut_ptr().cast(),
            actual.len(),
        );
        require(n == data.len() as isize && data == actual)
    }
}

pub(crate) fn workload_uid() -> io::Result<u32> {
    Ok(identity()?.1)
}

pub(crate) fn switch_user() -> io::Result<()> {
    let (ns, id) = identity()?;
    switch(&ns, id)?;
    set_ids(id)?;
    drop_caps()
}

pub(crate) fn revoke(work: &Path) -> io::Result<()> {
    let dir = match open(work, true) {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let m = dir.metadata()?;
    require(m.uid() == rustix::process::geteuid().as_raw())?;
    unsafe {
        check(libc::fchmod(dir.as_raw_fd(), 0o700))?;
        match check(libc::fremovexattr(dir.as_raw_fd(), ACL.as_ptr())) {
            Err(e) if e.raw_os_error() == Some(libc::ENODATA) => Ok(()),
            other => other,
        }
    }
}

type Mount<'a> =
    dyn FnMut(&CStr, &Path, Option<&CStr>, libc::c_ulong, Option<&CStr>) -> io::Result<()> + 'a;

fn mount(
    source: &CStr,
    target: &Path,
    kind: Option<&CStr>,
    flags: libc::c_ulong,
    opts: Option<&CStr>,
) -> io::Result<()> {
    let path = CString::new(target.as_os_str().as_bytes())?;
    check(unsafe {
        libc::mount(
            source.as_ptr(),
            path.as_ptr(),
            kind.map_or(std::ptr::null(), CStr::as_ptr),
            flags,
            opts.map_or(std::ptr::null(), CStr::as_ptr).cast(),
        )
    })
}

fn overlay(mount: &mut Mount<'_>, target: &Path) -> io::Result<()> {
    mount(
        c"tmpfs",
        target,
        Some(c"tmpfs"),
        libc::MS_NODEV | libc::MS_NOSUID,
        Some(c"mode=0700"),
    )
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .filter(|p| p.is_absolute() && p.parent().is_some())
        .ok_or_else(|| ErrorKind::InvalidInput.into())
}

fn source(path: &Path) -> io::Result<File> {
    private_dir(parent(path)?)?;
    private_dir(parent(parent(path)?)?)?;
    let file = open(path, false)?;
    let m = file.metadata()?;
    require(
        m.is_file()
            && m.uid() == rustix::process::geteuid().as_raw()
            && m.mode() & 0o7777 == 0o400
            && m.nlink() == 1
            && rustix::fs::fstatfs(&file)?.f_type == libc::TMPFS_MAGIC,
    )?;
    Ok(file)
}

fn deliver(mount: &mut Mount<'_>, path: &Path, source: File) -> io::Result<()> {
    let dir = parent(path)?;
    overlay(mount, parent(dir)?)?;
    fs::create_dir(dir)?;
    copy_credential(path, source)
}

fn copy_credential(path: &Path, source: File) -> io::Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(path)?;
    require(rustix::fs::fstatfs(&file)?.f_type == libc::TMPFS_MAGIC)?;
    let mut remaining = source.metadata()?.len();
    while remaining > 0 {
        let bytes = unsafe {
            libc::sendfile(
                file.as_raw_fd(),
                source.as_raw_fd(),
                std::ptr::null_mut(),
                remaining as usize,
            )
        };
        if bytes < 0 {
            return Err(Error::last_os_error());
        }
        if bytes == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        remaining -= bytes as u64;
    }
    Ok(())
}

pub(super) fn enter(work: &Path, credential: Option<&Path>) -> io::Result<()> {
    let (ns, id) = identity()?;
    let root = parent(work)?;
    private_dir(root)?;
    let dir = private_dir(work)?;
    let file = credential.map(source).transpose()?;
    grant(&dir, id)?;
    switch(&ns, id)?;
    unsafe {
        check(libc::unshare(
            libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWIPC,
        ))?;
    }
    let bind = private_mounts(
        &mut mount,
        work,
        &dir,
        Path::new("/etc/rustward/credentials"),
    )?;
    set_ids(id)?;
    mount_run(&mut mount, work, bind, credential.zip(file))
}

fn private_mounts(
    mount: &mut Mount<'_>,
    work: &Path,
    dir: &File,
    sources: &Path,
) -> io::Result<File> {
    mount(
        c"none",
        Path::new("/"),
        None,
        libc::MS_REC | libc::MS_PRIVATE,
        None,
    )?;
    let bind = bind_source(work, dir)?;
    if sources.try_exists()? {
        require(fs::symlink_metadata(sources)?.is_dir())?;
        mount(
            c"tmpfs",
            sources,
            Some(c"tmpfs"),
            libc::MS_RDONLY | libc::MS_NODEV | libc::MS_NOSUID | libc::MS_NOEXEC,
            Some(c"mode=0000"),
        )?;
    }
    Ok(bind)
}

// A bind source descriptor must refer to the new mount namespace.
fn bind_source(work: &Path, dir: &File) -> io::Result<File> {
    let bind = open(work, true)?;
    let a = dir.metadata()?;
    let b = bind.metadata()?;
    require(a.dev() == b.dev() && a.ino() == b.ino())?;
    Ok(bind)
}

fn mount_run(
    mount: &mut Mount<'_>,
    work: &Path,
    bind: File,
    credential: Option<(&Path, File)>,
) -> io::Result<()> {
    for path in [Path::new("/tmp"), Path::new("/dev/shm"), parent(work)?] {
        overlay(mount, path)?;
    }
    fs::create_dir(work)?;
    let source = CString::new(format!("/proc/self/fd/{}", bind.as_raw_fd()))?;
    mount(&source, work, None, libc::MS_BIND | libc::MS_REC, None)?;
    if let Some((path, fd)) = credential {
        deliver(mount, path, fd)?
    }
    if Path::new("/dev/mqueue").try_exists()? {
        mount(
            c"mqueue",
            Path::new("/dev/mqueue"),
            Some(c"mqueue"),
            libc::MS_NOEXEC | libc::MS_NODEV | libc::MS_NOSUID,
            None,
        )?;
    }
    Ok(())
}

pub(super) fn init(work: &Path) -> io::Result<()> {
    require(std::process::id() == 1)?;
    mount(
        c"proc",
        Path::new("/proc"),
        Some(c"proc"),
        libc::MS_NODEV | libc::MS_NOSUID | libc::MS_NOEXEC | libc::MS_RDONLY,
        None,
    )?;
    drop_caps()?;
    check(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) })?;
    restrict(work)
}

#[repr(C, packed)]
struct Rule {
    access: u64,
    fd: i32,
}

fn restrict(work: &Path) -> io::Result<()> {
    const WRITE: u64 = (1 << 1) | (1 << 14);
    const MASK: u64 = WRITE | (((1 << 14) - 1) & !15);
    const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1;
    const SCOPE_SIGNAL: u64 = 2;
    let ruleset = [MASK, 0, SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL];
    let fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            ruleset.as_ptr(),
            24usize,
            0,
        ) as i32
    };
    check(fd)?;
    let rules = unsafe { File::from_raw_fd(fd) };
    for (path, access) in [
        (work, MASK),
        (Path::new("/tmp"), MASK),
        (Path::new("/dev/shm"), MASK),
        (Path::new("/dev/null"), WRITE),
    ] {
        let parent = File::open(path)?;
        let rule = Rule {
            access,
            fd: parent.as_raw_fd(),
        };
        check(unsafe {
            libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), 1, &rule, 0) as i32
        })?;
    }
    check(unsafe { libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0) as i32 })
}

#[cfg(test)]
mod checks;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn validates_the_user_namespace_owner_and_parent() {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        let uid = rustix::process::geteuid().as_raw();
        let mut child = match Command::new("unshare")
            .args([
                "--user",
                "--map-current-user",
                "/bin/sh",
                "-c",
                "echo ready; read -r release",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(e) if e.kind() == ErrorKind::NotFound => return,
            Err(e) => panic!("{e}"),
        };
        let mut ready = String::new();
        let n = io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        if n == 0 {
            assert!(!child.wait().unwrap().success());
            eprintln!("Cannot create an unprivileged user namespace on this host");
            return;
        }
        eprintln!(
            "threads {}",
            fs::read_dir("/proc/self/task").unwrap().count()
        );
        assert_eq!(ready, "ready\n");
        let ns = File::open(format!("/proc/{}/ns/user", child.id())).unwrap();
        child.stdin.take().unwrap().write_all(b"release\n").unwrap();
        assert!(child.wait().unwrap().success());
        verify_namespace(&ns, uid).unwrap();
        assert!(verify_namespace(&ns, uid + 1).is_err());
        assert!(verify_namespace(&File::open("/proc/self/ns/mnt").unwrap(), uid).is_err());
    }

    #[test]
    fn private_mounts_hide_siblings_and_restrict_writes() {
        use std::process::Command;
        const CHILD: &str = "RUSTWARD_TEST_ISOLATED_MOUNTS";
        if let Some(path) = std::env::var_os(CHILD) {
            assert_eq!(std::process::id(), 1);
            let work = Path::new(&path);
            let bind = open(work, true).unwrap();
            let source = File::open(work.join("sample")).unwrap();
            let path = Path::new("/dev/shm/run/credential");
            mount_run(&mut mount, work, bind, Some((path, source))).unwrap();
            check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }).unwrap();
            init(work).unwrap();
            assert_eq!(fs::read_dir("/tmp").unwrap().count(), 1);
            assert_eq!(fs::read(path).unwrap(), b"test");
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o400);
            assert_eq!(fs::read_link("/proc/self").unwrap(), Path::new("1"));
            assert!(OpenOptions::new().write(true).open("/dev/zero").is_err());
            fs::write(work.join("output"), b"ok").unwrap();
            return;
        }
        let options = [
            "--user",
            "--map-current-user",
            "--keep-caps",
            "--mount",
            "--ipc",
            "--pid",
            "--fork",
        ];
        let available = Command::new("unshare")
            .args(options)
            .args(["--mount-proc", "true"])
            .status();
        if !available.is_ok_and(|s| s.success()) {
            eprintln!("Cannot create unprivileged namespaces on this host");
            return;
        }
        let work = tempfile::tempdir_in("/tmp").unwrap();
        fs::write(work.path().join("sample"), b"test").unwrap();
        let status = Command::new("unshare")
            .args(options)
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::private_mounts_hide_siblings_and_restrict_writes"
                )
                .split_once("::")
                .unwrap()
                .1,
                "--nocapture",
            ])
            .env(CHILD, work.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(fs::read(work.path().join("output")).unwrap(), b"ok");
    }

    #[test]
    fn requires_one_matching_mapping() {
        verify_map("  1234  1234  1\n", 1234).unwrap();
        for bad in [
            "0 1234 1",
            "1234 0 1",
            "1234 1234 2",
            "1234 1234 1\n5678 5678 1",
            "",
        ] {
            assert!(verify_map(bad, 1234).is_err());
        }
    }

    #[test]
    fn revokes_only_the_selected_directory_and_handles_repeated_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        revoke(&work).unwrap();
        fs::create_dir(&work).unwrap();
        fs::set_permissions(&work, fs::Permissions::from_mode(0o700)).unwrap();
        let dir = private_dir(&work).unwrap();
        let uid = rustix::process::geteuid().as_raw();
        bind_source(&work, &dir).unwrap();
        assert!(bind_source(tmp.path(), &dir).is_err());
        grant(&dir, uid + 1).unwrap();
        assert!(private_dir(&work).is_err());
        let alias = tmp.path().join("alias");
        symlink(&work, &alias).unwrap();
        assert!(revoke(&alias).is_err());
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o770);
        revoke(&work).unwrap();
        revoke(&work).unwrap();
        private_dir(&work).unwrap();
        grant(&dir, uid + 1).unwrap();
        revoke(&work).unwrap();
    }

    #[test]
    fn named_file_copy_requires_a_private_source_and_a_new_target() {
        let tmp = tempfile::tempdir_in("/dev/shm").unwrap();
        let dir = tmp.path().join("run");
        fs::create_dir(&dir).unwrap();
        for d in [tmp.path(), &dir] {
            fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let path = dir.join("test");
        let copy = dir.join("copy");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(b"fixture").unwrap();
        assert!(source(&path).is_err());
        file.set_permissions(fs::Permissions::from_mode(0o400))
            .unwrap();
        copy_credential(&copy, source(&path).unwrap()).unwrap();
        assert_eq!(fs::read(&copy).unwrap(), b"fixture");
        assert_eq!(fs::metadata(&copy).unwrap().mode() & 0o777, 0o400);
        assert!(copy_credential(&copy, source(&path).unwrap()).is_err());
        fs::hard_link(&path, dir.join("other")).unwrap();
        assert!(source(&path).is_err());
        assert!(source(Path::new("/file")).is_err());
    }
}
