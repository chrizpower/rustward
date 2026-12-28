use crate::{
    config::RunResources,
    supervision::{RunId, StopMode},
};
use rustix::{
    fs::{AtFlags, Mode, OFlags, fstatfs, mkdirat, openat, unlinkat},
    io::Errno,
    process::{Pid, PidfdFlags, Signal, WaitOptions, pidfd_open, pidfd_send_signal, waitpid},
};
use std::{
    fs::{self, File},
    io::{self, Error, ErrorKind, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    sync::Arc,
};

#[derive(Clone)]
pub(super) struct Root {
    dir: Arc<File>,
    path: String,
    resources: RunResources,
}

#[derive(Clone)]
pub(super) struct Group {
    root: Root,
    name: String,
    dir: Arc<File>,
}

fn directory(parent: &File, name: &str) -> io::Result<File> {
    Ok(openat(
        parent,
        name,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn control(dir: &File, name: &str, flags: OFlags) -> io::Result<File> {
    Ok(openat(
        dir,
        name,
        flags | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn read(dir: &File, name: &str) -> io::Result<String> {
    let mut data = String::new();
    control(dir, name, OFlags::RDONLY)?.read_to_string(&mut data)?;
    Ok(data)
}

fn membership(data: &str) -> io::Result<&str> {
    let path = data
        .strip_suffix('\n')
        .and_then(|s| s.strip_prefix("0::/"))
        .filter(|s| !s.contains('\n') && s.split('/').all(|p| !matches!(p, "" | "." | "..")))
        .ok_or_else(|| Error::other("Expected a service leaf in the unified cgroup hierarchy"))?;
    Ok(path)
}

fn limits(resources: RunResources) -> [(&'static str, String); 4] {
    [
        ("cgroup.max.depth", "0".to_owned()),
        (
            "memory.max",
            resources
                .memory_max_bytes
                .map_or_else(|| "max".into(), |v| v.to_string()),
        ),
        (
            "pids.max",
            resources
                .tasks_max
                .map_or_else(|| "max".into(), |v| v.to_string()),
        ),
        (
            "cpu.max",
            resources.cpu_quota_percent.map_or_else(
                || "max 100000".into(),
                |v| format!("{} 100000", u64::from(v.get()) * 1000),
            ),
        ),
    ]
}

impl Root {
    #[cfg(test)]
    pub(super) fn fixture(path: &std::path::Path) -> Self {
        Self {
            dir: Arc::new(File::open(path).unwrap()),
            path: "delegated".into(),
            resources: RunResources::default(),
        }
    }

    pub(super) fn open(resources: RunResources) -> io::Result<Self> {
        let data = fs::read_to_string("/proc/self/cgroup")?;
        let root = Self::discover(File::open("/sys/fs/cgroup")?, &data, resources)?;
        let probe = root.new_group(&format!("rustward-probe-{}", std::process::id()))?;
        let result = probe.probe();
        probe.remove()?;
        result?;
        Ok(root)
    }

    fn discover(mut dir: File, data: &str, resources: RunResources) -> io::Result<Self> {
        let leaf = membership(data)?;
        let (parent, name) = leaf.rsplit_once('/').unwrap_or(("", leaf));
        for part in parent.split('/').filter(|s| !s.is_empty()) {
            dir = directory(&dir, part)?;
        }
        if fstatfs(&dir)?.f_type != libc::CGROUP2_SUPER_MAGIC {
            return Err(Error::other("Expected a cgroup v2 mount"));
        }
        Self::delegated(dir, parent, name, resources)
    }

    fn delegated(dir: File, parent: &str, name: &str, resources: RunResources) -> io::Result<Self> {
        let pid = std::process::id().to_string();
        if RunId::new(name).is_ok()
            || !read(&directory(&dir, name)?, "cgroup.procs")?
                .lines()
                .any(|p| p == pid)
        {
            return Err(Error::other("The service cgroup does not match the mount"));
        }
        let enabled = read(&dir, "cgroup.subtree_control")?;
        if !["cpu", "memory", "pids"]
            .iter()
            .all(|required| enabled.split_whitespace().any(|s| s == *required))
        {
            return Err(Error::other(
                "Enable cpu, memory and pids for the delegated cgroup",
            ));
        }
        Ok(Self {
            dir: Arc::new(dir),
            path: parent.into(),
            resources,
        })
    }

    pub(super) fn create(&self, run: &RunId) -> io::Result<Group> {
        self.new_group(run.as_str())
    }

    pub(super) fn load(&self, run: &RunId) -> io::Result<Group> {
        self.group(run.as_str())
    }

    fn group(&self, name: &str) -> io::Result<Group> {
        Ok(Group {
            root: self.clone(),
            name: name.into(),
            dir: Arc::new(directory(&self.dir, name)?),
        })
    }

    fn new_group(&self, name: &str) -> io::Result<Group> {
        mkdirat(&self.dir, name, Mode::RWXU)?;
        let group = self.group(name)?;
        if let Err(err) = group.configure() {
            group.remove()?;
            return Err(err);
        }
        Ok(group)
    }
}

impl Group {
    fn configure(&self) -> io::Result<()> {
        for (name, value) in limits(self.root.resources) {
            control(&self.dir, name, OFlags::WRONLY)?.write_all(value.as_bytes())?;
            if read(&self.dir, name)?.trim_end() != value {
                return Err(Error::other(format!(
                    "Unexpected {name} after applying the run limit"
                )));
            }
        }
        Ok(())
    }

    pub(super) fn path(&self) -> String {
        let mut path = String::from("/");
        if !self.root.path.is_empty() {
            path.push_str(&self.root.path);
            path.push('/');
        }
        path.push_str(&self.name);
        path
    }

    pub(super) fn stamp(&self) -> io::Result<String> {
        let meta = self.dir.metadata()?;
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", self.dir.as_raw_fd()))?;
        let mount = info
            .lines()
            .find_map(|l| l.strip_prefix("mnt_id:"))
            .ok_or_else(|| Error::other("Missing cgroup mount ID"))?
            .trim()
            .parse::<u64>()
            .map_err(Error::other)?;
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        let cgroup = fs::metadata("/proc/self/ns/cgroup")?;
        let mounts = fs::metadata("/proc/self/ns/mnt")?;
        Ok(format!(
            "{} {} {} {} {} {}",
            boot.trim(),
            cgroup.ino(),
            mounts.ino(),
            mount,
            meta.dev(),
            meta.ino()
        ))
    }

    pub(super) fn target(&self) -> io::Result<File> {
        control(&self.dir, "cgroup.procs", OFlags::WRONLY)
    }

    pub(super) fn empty(&self) -> io::Result<bool> {
        for line in read(&self.dir, "cgroup.events")?.lines() {
            match line {
                "populated 0" => return Ok(true),
                "populated 1" => return Ok(false),
                _ => {}
            }
        }
        Err(Error::other("Missing cgroup population evidence"))
    }

    pub(super) fn stop(&self, mode: StopMode) -> io::Result<()> {
        match mode {
            StopMode::Force => control(&self.dir, "cgroup.kill", OFlags::WRONLY)?.write_all(b"1"),
            StopMode::Graceful => {
                let path = self.path();
                for member in read(&self.dir, "cgroup.procs")?.lines() {
                    let id = member.parse::<i32>().map_err(Error::other)?;
                    if id <= 1 || id as u32 == std::process::id() {
                        return Err(Error::other("Unexpected run member"));
                    }
                    let pid = Pid::from_raw(id).ok_or_else(|| Error::other("Invalid run PID"))?;
                    terminate(pid, &path)?;
                }
                Ok(())
            }
        }
    }

    pub(super) fn remove(&self) -> io::Result<()> {
        let current = directory(&self.root.dir, &self.name)?.metadata()?;
        let held = self.dir.metadata()?;
        if current.dev() != held.dev() || current.ino() != held.ino() || !self.empty()? {
            return Err(Error::other("The run cgroup changed or is still populated"));
        }
        Ok(unlinkat(&self.root.dir, &self.name, AtFlags::REMOVEDIR)?)
    }

    fn probe(&self) -> io::Result<()> {
        let mut target = self.target()?;
        let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        // The child must use only async-signal-safe operations until it exits.
        let raw = unsafe { libc::fork() };
        if raw < 0 {
            return Err(Error::last_os_error());
        }
        if raw == 0 {
            let mut byte = 0u8;
            unsafe {
                libc::close(writer.as_raw_fd());
                libc::read(reader.as_raw_fd(), (&raw mut byte).cast(), 1);
                libc::_exit(1);
            }
        }
        let result = (|| {
            target.write_all(raw.to_string().as_bytes())?;
            if self.empty()? {
                return Err(Error::other("The probe did not join the cgroup"));
            }
            self.stop(StopMode::Force)
        })();
        release_probe(reader, writer);
        let status =
            rustix::io::retry_on_intr(|| waitpid(Pid::from_raw(raw), WaitOptions::empty()))?;
        result?;
        if status.and_then(|(_, s)| s.terminating_signal()) != Some(libc::SIGKILL) {
            return Err(Error::other("The cgroup did not stop the probe"));
        }
        Ok(())
    }
}

fn release_probe(_reader: OwnedFd, writer: OwnedFd) {
    // A concurrent fork can keep a writer open. Keep the reader until the write ends to avoid SIGPIPE.
    let _ = File::from(writer).write_all(&[1]);
}

fn terminate(pid: Pid, path: &str) -> io::Result<()> {
    let fd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(Errno::SRCH) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    // A PID from cgroup.procs can be reused before pidfd_open.
    let data = match fs::read_to_string(format!("/proc/{}/cgroup", pid.as_raw_nonzero())) {
        Ok(data) => data,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if data != format!("0::{path}\n") {
        return Ok(());
    }
    match pidfd_send_signal(fd, Signal::TERM) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::{NonZeroU32, NonZeroU64};

    #[test]
    fn requires_a_single_absolute_leaf_without_parent_traversal() {
        assert_eq!(
            membership("0::/delegated/controller\n").unwrap(),
            "delegated/controller"
        );
        assert_eq!(membership("0::/controller\n").unwrap(), "controller");
        for bad in [
            "0::/\n",
            "0::/../../controller\n",
            "0::/./controller\n",
            "1::/leaf\n",
            "0::/a\n0::/b\n",
            "0::/a//b\n",
            "0::/a",
        ] {
            assert!(membership(bad).is_err());
        }
    }

    #[test]
    fn requires_the_service_leaf_and_all_three_controllers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let open =
            |name| Root::delegated(File::open(dir).unwrap(), "", name, RunResources::default());
        let leaf = dir.join("service");
        fs::create_dir(&leaf).unwrap();
        let procs = leaf.join("cgroup.procs");
        let enabled = dir.join("cgroup.subtree_control");
        fs::write(&procs, "0\n").unwrap();
        fs::write(&enabled, "cpu memory pids\n").unwrap();
        assert!(open("service").is_err());
        fs::write(&procs, std::process::id().to_string()).unwrap();
        let root = open("service").unwrap();
        let run = RunId::new(&"b".repeat(64)).unwrap();
        assert!(root.create(&RunId::new(&"c".repeat(64)).unwrap()).is_err());
        fs::create_dir(dir.join(run.as_str())).unwrap();
        fs::write(
            dir.join(run.as_str()).join("cgroup.procs"),
            std::process::id().to_string(),
        )
        .unwrap();
        assert!(open(run.as_str()).is_err());
        for partial in [
            "cpu memory",
            "memory pids",
            "cpu pids",
            "cpu memory not-pids",
        ] {
            fs::write(&enabled, partial).unwrap();
            assert!(open("service").is_err());
        }
    }

    #[test]
    fn refuses_untrusted_cgroup_mounts_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("nested/parent/service")).unwrap();
        std::os::unix::fs::symlink("nested/parent", temp.path().join("alias")).unwrap();
        let discover = |data| {
            Root::discover(
                File::open(temp.path()).unwrap(),
                data,
                RunResources::default(),
            )
            .err()
            .unwrap()
        };
        assert_eq!(
            discover("0::/nested/parent/service\n").to_string(),
            "Expected a cgroup v2 mount"
        );
        assert!(matches!(
            discover("0::/alias/service\n").raw_os_error(),
            Some(libc::ENOTDIR | libc::ELOOP)
        ));
    }

    #[test]
    fn probe_can_exit_while_another_child_holds_a_writer() {
        let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::NONBLOCK).unwrap();
        let mut child = File::from(reader.try_clone().unwrap());
        let inherited = writer.try_clone().unwrap();
        release_probe(reader, writer);
        let mut byte = [0];
        child.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [1]);
        drop(inherited);
    }

    #[test]
    fn probe_requires_join_and_kill_evidence_and_never_follows_control_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Root::fixture(tmp.path());
        let leaf = tmp.path().join("probe");
        fs::create_dir(&leaf).unwrap();
        let group = root.group("probe").unwrap();
        assert_eq!(group.probe().unwrap_err().kind(), ErrorKind::NotFound);
        let members = leaf.join("cgroup.procs");
        let events = leaf.join("cgroup.events");
        let kill = leaf.join("cgroup.kill");
        File::create(&members).unwrap();
        fs::write(&events, "populated 0\n").unwrap();
        assert_eq!(
            group.probe().unwrap_err().to_string(),
            "The probe did not join the cgroup"
        );
        assert_eq!(
            group.remove().unwrap_err().raw_os_error(),
            Some(libc::ENOTEMPTY)
        );
        fs::write(&events, "populated 1\n").unwrap();
        let other = tmp.path().join("other");
        fs::write(&other, "unchanged").unwrap();
        std::os::unix::fs::symlink(&other, &kill).unwrap();
        assert_eq!(group.probe().unwrap_err().raw_os_error(), Some(libc::ELOOP));
        assert_eq!(fs::read_to_string(&other).unwrap(), "unchanged");
        fs::remove_file(&kill).unwrap();
        File::create(&kill).unwrap();
        assert_eq!(
            group.probe().unwrap_err().to_string(),
            "The cgroup did not stop the probe"
        );
        assert_eq!(fs::read_to_string(&kill).unwrap(), "1");
    }

    #[test]
    fn translates_optional_limits_without_overflow() {
        let defaults = limits(RunResources::default());
        assert_eq!(defaults[1].1, "max");
        assert_eq!(defaults[2].1, "max");
        assert_eq!(defaults[3].1, "max 100000");
        let settings = limits(RunResources {
            memory_max_bytes: NonZeroU64::new(1048576),
            tasks_max: NonZeroU32::new(16),
            cpu_quota_percent: NonZeroU32::new(u32::MAX),
        });
        assert_eq!(settings[1].1, "1048576");
        assert_eq!(settings[2].1, "16");
        assert_eq!(settings[3].1, "4294967295000 100000");
    }

    #[test]
    fn sends_term_only_after_verifying_membership() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("3")
            .spawn()
            .unwrap();
        let pid = Pid::from_raw(child.id() as i32).unwrap();
        terminate(pid, "/unrelated-test-group").unwrap();
        assert!(child.try_wait().unwrap().is_none());
        let data = fs::read_to_string(format!("/proc/{}/cgroup", child.id())).unwrap();
        let path = data.trim_end().strip_prefix("0::").unwrap();
        terminate(pid, path).unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    }

    #[test]
    fn refuses_unconfirmed_cleanup_and_a_replaced_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = Root::fixture(temp.path());
        let run = RunId::new(&"a".repeat(64)).unwrap();
        let leaf = temp.path().join(run.as_str());
        assert!(root.load(&run).is_err());
        fs::create_dir(&leaf).unwrap();
        assert!(root.create(&run).is_err());
        let group = root.load(&run).unwrap();
        assert_eq!(group.path(), format!("/delegated/{}", run.as_str()));
        for (name, _) in limits(root.resources) {
            File::create(leaf.join(name)).unwrap();
        }
        group.configure().unwrap();
        fs::write(leaf.join("cpu.max"), "max 100000 extra").unwrap();
        assert!(group.configure().is_err());
        let events = leaf.join("cgroup.events");
        fs::write(&events, "frozen 0\n").unwrap();
        assert!(group.empty().is_err());
        fs::write(&events, "populated 1\n").unwrap();
        assert!(group.remove().is_err());
        let members = leaf.join("cgroup.procs");
        fs::write(&members, "1\n").unwrap();
        assert!(group.stop(StopMode::Graceful).is_err());
        fs::write(&members, "2147483647\n").unwrap();
        group.stop(StopMode::Graceful).unwrap();
        File::create(leaf.join("cgroup.kill")).unwrap();
        assert!(group.probe().is_err());
        fs::write(&events, "populated 0\n").unwrap();
        assert!(group.empty().unwrap());
        fs::rename(&leaf, temp.path().join("old")).unwrap();
        fs::create_dir(&leaf).unwrap();
        let replacement = root.load(&run).unwrap();
        assert_ne!(group.stamp().unwrap(), replacement.stamp().unwrap());
        assert!(group.remove().is_err());
        assert!(leaf.exists());
    }
}
