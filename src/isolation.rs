use rustix::fs::{Mode, OFlags, openat};
use std::fs::File;
pub(crate) mod namespace;
use std::{
    io::{self, Read, Write},
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Command, ExitStatus},
};

extern "C" fn keep_monitor_alive(_: libc::c_int) {}

fn catch_term() -> io::Result<()> {
    if unsafe {
        libc::signal(
            libc::SIGTERM,
            keep_monitor_alive as *const () as libc::sighandler_t,
        )
    } == libc::SIG_ERR
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn wait_any() -> io::Result<(u32, ExitStatus)> {
    let mut status = 0;
    loop {
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid > 0 {
            return Ok((pid as u32, ExitStatus::from_raw(status)));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn reap(command: Command, work: &Path, report: std::io::PipeWriter) -> io::Result<()> {
    namespace::init(work)?;
    supervise_program(command, report)
}

fn supervise_program(mut command: Command, mut report: std::io::PipeWriter) -> io::Result<()> {
    let mut child = command.spawn()?;
    drop(command);
    unsafe {
        libc::close(0);
    }
    let exit = if let Some(exit) = child.try_wait()? {
        exit
    } else {
        report.write_all(&[1])?;
        loop {
            let (pid, status) = wait_any()?;
            if pid == child.id() {
                break status;
            }
        }
    };
    report.write_all(&[0])?;
    report.write_all(&exit.into_raw().to_ne_bytes())?;
    drop(report);
    while wait_any().is_ok() {}
    Ok(())
}

fn receive(mut report: std::io::PipeReader) -> io::Result<ExitStatus> {
    let mut message = [0];
    report.read_exact(&mut message)?;
    if message == [1] {
        if unsafe { libc::prctl(libc::PR_SET_NAME, c"rw/program".as_ptr(), 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        report.read_exact(&mut message)?;
    }
    if message != [0] {
        return Err(io::Error::other("Invalid program exit report"));
    }
    let mut status = [0; 4];
    report.read_exact(&mut status)?;
    Ok(ExitStatus::from_raw(i32::from_ne_bytes(status)))
}

pub(crate) fn run(
    command: Command,
    work: &Path,
    credential: Option<&Path>,
) -> io::Result<std::convert::Infallible> {
    let (reader, writer) = std::io::pipe()?;
    namespace::enter(work, credential)?;
    catch_term()?;
    // This launcher is single-threaded. Only its first child can become PID 1.
    let init = unsafe { libc::fork() };
    if init < 0 {
        return Err(io::Error::last_os_error());
    }
    if init == 0 {
        drop(reader);
        let result = reap(command, work, writer);
        unsafe {
            libc::_exit(if result.is_ok() { 0 } else { 126 });
        }
    }
    drop(writer);
    drop(command);
    unsafe {
        libc::close(0);
    }
    finish_monitor(reader)
}

fn finish_monitor(reader: std::io::PipeReader) -> io::Result<std::convert::Infallible> {
    namespace::drop_caps()?;
    let exit = receive(reader)?;
    if let Some(signal) = exit.signal() {
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
        return Err(io::Error::other("Could not reproduce the program signal"));
    }
    std::process::exit(exit.code().unwrap_or(126))
}

pub(crate) fn confirmed(pid: u32, group: &str) -> bool {
    File::open(format!("/proc/{pid}")).is_ok_and(|process| {
        read(&process, "comm", 64).as_deref() == Some(b"rw/program\n")
            && read(&process, "cgroup", 8192)
                .is_some_and(|data| data == format!("0::{group}\n").as_bytes())
    })
}
pub(crate) fn read(process: &File, name: &str, limit: u64) -> Option<Vec<u8>> {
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

pub(crate) fn probe(roots: &mut crate::controller::Roots) -> io::Result<()> {
    probe_user(
        roots,
        namespace::workload_uid()?,
        Command::new("/proc/self/exe"),
    )
}

fn probe_user(
    roots: &mut crate::controller::Roots,
    uid: u32,
    mut command: Command,
) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let runtime = &mut roots.runtimes;
    let publisher = runtime.path().with_file_name("task-repositories");
    if publisher.try_exists()? && publisher.symlink_metadata()?.uid() == uid {
        return Err(io::Error::other(
            "Workload account owns the repository catalog",
        ));
    }
    if uid == runtime.preparation_uid()
        || uid == rustix::process::getegid().as_raw()
        || rustix::process::getgroups()?
            .iter()
            .any(|group| group.as_raw() == uid)
        || uid == runtime.path().metadata()?.gid()
    {
        return Err(io::Error::other(
            "Workload account overlaps a protected account",
        ));
    }
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Cannot generate probe ID"))?;
    let id = crate::supervision::RunId::new(&hex::encode(bytes))
        .map_err(|_| io::Error::other("Invalid probe ID"))?;
    let work = roots
        .work
        .create(&id)
        .map_err(|_| io::Error::other("Cannot create probe directory"))?;
    let status = command
        .arg("check-isolation")
        .arg(work.path())
        .env_clear()
        .stdin(std::process::Stdio::null())
        .status();
    namespace::revoke(work.path())?;
    std::fs::remove_dir(work.path())?;
    if !status?.success() {
        return Err(io::Error::other("Cannot isolate a workload"));
    }
    runtime.workload_uid = Some(uid);
    Ok(())
}

fn check_writes(paths: [&Path; 3]) -> io::Result<()> {
    for path in paths {
        let file = path.join(".rustward-check");
        File::create_new(&file)?;
        std::fs::remove_file(&file)?;
    }
    File::options().write(true).open("/dev/null")?;
    Ok(())
}

pub(crate) fn check(work: &Path) -> io::Result<()> {
    namespace::enter(work, None)?;
    // Only a child of the single-threaded probe can mount proc for its PID namespace.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        0 => {
            namespace::init(work)?;
            check_writes([work, Path::new("/tmp"), Path::new("/dev/shm")])
        }
        _ if wait_any()?.1.success() => Ok(()),
        _ => Err(io::Error::other("Cannot prepare writable paths")),
    }
}

#[cfg(test)]
mod tests;
