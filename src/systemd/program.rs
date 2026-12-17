use crate::supervision::RunId;
use rustix::fs::{Mode, OFlags, openat};
use std::{fs::File, io::Read, path::Path};

pub(super) fn started(pid: u32, group: &str, run: &RunId) -> bool {
    // Open the process directory once so PID reuse cannot mix two processes.
    File::open(format!("/proc/{pid}")).is_ok_and(|process| matches_run(&process, group, run))
}

fn matches_run(process: &File, group: &str, run: &RunId) -> bool {
    let Some(membership) = read(process, "cgroup", 8192) else {
        return false;
    };
    if !membership
        .split(|&b| b == b'\n')
        .any(|line| line.strip_prefix(b"0::") == Some(group.as_bytes()))
    {
        return false;
    }
    // The launcher receives no work variable. Only exec installs the program environment.
    let Some(environment) = read(process, "environ", 65536) else {
        return false;
    };
    environment.split(|&b| b == 0).any(|entry| {
        entry
            .strip_prefix(b"RUSTWARD_WORK_DIRECTORY=")
            .and_then(|path| std::str::from_utf8(path).ok())
            .map(Path::new)
            .is_some_and(|path| {
                crate::runtime::normal_absolute(path)
                    && path.file_name() == Some(run.as_str().as_ref())
            })
    })
}

fn read(process: &File, name: &str, limit: u64) -> Option<Vec<u8>> {
    let fd = openat(
        process,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let mut bytes = Vec::new();
    File::from(fd)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_the_program_environment_in_the_runs_cgroup() {
        let run = RunId::new(&"a".repeat(64)).unwrap();
        let root = tempfile::tempdir().unwrap();
        let process = File::open(root.path()).unwrap();
        let confirmed = || matches_run(&process, "/run.service", &run);
        assert!(!confirmed());
        std::fs::write(root.path().join("cgroup"), "0::/run.service\n").unwrap();
        assert!(!confirmed());
        let marker = format!("RUSTWARD_WORK_DIRECTORY=/work/{}", run.as_str());
        let environment = root.path().join("environ");
        for invalid in [
            "".into(),
            format!("OTHER={marker}"),
            format!("{marker}1"),
            format!("{marker}\0{}", "x".repeat(65536)),
        ] {
            std::fs::write(&environment, invalid).unwrap();
            assert!(!confirmed());
        }
        std::fs::write(&environment, format!("LANG=C\0{marker}\0TZ=UTC\0")).unwrap();
        assert!(confirmed());
        assert!(!matches_run(&process, "/run", &run));
        assert!(!started(u32::MAX, "/run.service", &run));
    }
}
