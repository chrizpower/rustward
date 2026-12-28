use super::pipe;
use crate::supervision::{CredentialFile, Error, Profile};
use base64::prelude::*;
use std::{
    fs::File,
    io,
    os::fd::AsRawFd,
    os::unix::{
        fs::{FileExt, MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

// systemd v257 src/shared/creds-util.h defines separate scoped IDs for
// host+tpm2 with and without a signed PCR policy.
const SCOPED_HOST_TPM2: [u128; 2] = [
    0xef4ac13679a9480ea7db68897f9f165d,
    0xadbc4ca3efb64201ba881b6f2e4095ea,
];

fn check_envelope(file: &File) -> Result<(), Error> {
    let mut prefix = [0; 24];
    file.read_exact_at(&mut prefix, 0)
        .map_err(|_| Error::Credential)?;
    let bytes = BASE64_STANDARD
        .decode(prefix)
        .map_err(|_| Error::Credential)?;
    if SCOPED_HOST_TPM2
        .iter()
        .any(|id| bytes.starts_with(&id.to_be_bytes()))
    {
        Ok(())
    } else {
        Err(Error::Credential)
    }
}

fn no_access_acl(file: &File) -> bool {
    let size = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            c"system.posix_acl_access".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    size < 0
        && matches!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ENODATA | libc::ENOTSUP)
        )
}

pub(crate) fn source(path: &Path) -> Result<File, Error> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::Credential)?;
    let metadata = file.metadata().map_err(|_| Error::Credential)?;
    if !metadata.is_file()
        || metadata.uid() != 0
        || metadata.nlink() != 1
        || metadata.gid() != rustix::process::getegid().as_raw()
        || metadata.mode() & 0o7777 != 0o640
        || !no_access_acl(&file)
    {
        return Err(Error::Credential);
    }
    check_envelope(&file)?;
    Ok(file)
}

pub(crate) fn command(runtime: &Path, name: &str, source: File) -> Command {
    let mut provider = Command::new(runtime.join("bin/systemd-creds"));
    provider
        .env_clear()
        .args(["--user", "--newline=no", "decrypt"])
        .arg(format!("--name={name}"))
        .args(["-", "-"])
        .stdin(source)
        .stderr(Stdio::null());
    restrict(
        &mut provider,
        rustix::process::getpid().as_raw_nonzero().get(),
    );
    provider
}

pub(crate) fn deliver(
    credential: &CredentialFile,
    profile: &Profile,
    cancelled: impl Fn() -> bool,
) -> Result<pipe::Input, Error> {
    let deadline = Instant::now() + Duration::from_secs(30);
    credential.check_source().map_err(|_| Error::Credential)?;
    let encrypted = source(Path::new(credential.source()))?;
    let provider = command(
        Path::new(profile.runtime_directory()),
        credential.name(),
        encrypted,
    );
    receive(provider, || cancelled() || Instant::now() >= deadline)
}

fn receive(mut provider: Command, stopped: impl Fn() -> bool) -> Result<pipe::Input, Error> {
    let (pending, writer) = pipe::channel().map_err(|_| Error::Credential)?;
    if stopped() {
        return Err(Error::Credential);
    }
    let mut process = provider
        .stdout(writer)
        .spawn()
        .map_err(|_| Error::Credential)?;
    drop(provider);
    while !stopped() {
        match process.try_wait() {
            Ok(Some(status)) => {
                let input = pending.finish(status).map_err(|_| Error::Credential)?;
                return if stopped() {
                    Err(Error::Credential)
                } else {
                    Ok(input)
                };
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    drop(pending);
    let _ = process.kill();
    process.wait().map_err(|_| Error::CleanupPending)?;
    Err(Error::Credential)
}

fn restrict(provider: &mut Command, parent: libc::pid_t) {
    let mut filter = process_filter();
    // After fork, restrict the child with stack data and Linux system calls only.
    unsafe {
        provider.pre_exec(move || install_filter(parent, filter.as_mut()));
    }
}

fn process_filter() -> impl AsMut<[libc::sock_filter]> {
    #[cfg(target_arch = "x86_64")]
    const MACHINE: u16 = libc::EM_X86_64;
    #[cfg(target_arch = "aarch64")]
    const MACHINE: u16 = libc::EM_AARCH64;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    const MACHINE: u16 = 0;
    let instruction = |code: u32, jt, jf, k| libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    let load = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
    let equal = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
    let kill = instruction(libc::BPF_RET, 0, 0, libc::SECCOMP_RET_KILL_PROCESS);
    // Linux audit architecture uses bits 31 and 30 for 64-bit and little-endian.
    // Reject alternate ABIs including x32 before comparing system call numbers.
    [
        instruction(
            load,
            0,
            0,
            std::mem::offset_of!(libc::seccomp_data, arch) as u32,
        ),
        instruction(equal, 1, 0, 0xc0000000 | u32::from(MACHINE)),
        kill,
        instruction(
            load,
            0,
            0,
            std::mem::offset_of!(libc::seccomp_data, nr) as u32,
        ),
        instruction(
            libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K,
            0,
            1,
            0x40000000,
        ),
        kill,
        instruction(equal, 0, 1, libc::SYS_clone as u32),
        kill,
        instruction(equal, 0, 1, libc::SYS_clone3 as u32),
        kill,
        #[cfg(target_arch = "x86_64")]
        instruction(equal, 0, 1, libc::SYS_fork as u32),
        #[cfg(target_arch = "x86_64")]
        kill,
        #[cfg(target_arch = "x86_64")]
        instruction(equal, 0, 1, libc::SYS_vfork as u32),
        #[cfg(target_arch = "x86_64")]
        kill,
        instruction(libc::BPF_RET, 0, 0, libc::SECCOMP_RET_ALLOW),
    ]
}

fn install_filter(parent: libc::pid_t, filter: &mut [libc::sock_filter]) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    // The kernel copies the filter while both the array and program are live.
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
            || libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &program,
                0,
                0,
            ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        if libc::getppid() != parent {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::process::ExitStatusExt,
    };

    #[test]
    fn rejects_missing_unsafe_and_unrecognized_sources() {
        let profile = Profile::for_run(1000, Path::new("/runtime"), Path::new("/work")).unwrap();
        let credential = CredentialFile::new("synthetic-task", "sample").unwrap();
        assert!(matches!(
            deliver(&credential, &profile, || true),
            Err(Error::Credential)
        ));
        assert!(source(Path::new("/dev/null")).is_err());
        assert!(source(Path::new("/usr/bin/true")).is_err());
        assert!(source(Path::new("/proc/self/exe")).is_err());
        let mut file = tempfile::tempfile().unwrap();
        assert!(no_access_acl(&file));
        assert!(check_envelope(&file).is_err());
        file.write_all(&[b'?'; 24]).unwrap();
        assert!(check_envelope(&file).is_err());
    }

    #[test]
    fn accepts_only_user_scoped_host_and_tpm2_without_consuming_input() {
        for (id, allowed) in [
            (0xef4ac13679a9480ea7db68897f9f165du128, true),
            (0xadbc4ca3efb64201ba881b6f2e4095ea, true),
            (0x55b9ed1d38594d43a8319d2ebb332ac6, false),
            (0x93a894094874449090caf2fc93cab553, false),
            (0, false),
        ] {
            let mut file = tempfile::tempfile().unwrap();
            let prefix = BASE64_STANDARD.encode(id.to_be_bytes());
            file.write_all_at(prefix.as_bytes(), 0).unwrap();
            assert_eq!(check_envelope(&file).is_ok(), allowed);
            let mut after = String::new();
            file.read_to_string(&mut after).unwrap();
            assert_eq!(after, prefix);
        }
    }

    #[test]
    fn uses_the_runtime_client_with_the_approved_name_and_stdin() {
        let provider = command(
            Path::new("/runtime"),
            "sample",
            tempfile::tempfile().unwrap(),
        );
        assert_eq!(provider.get_program(), "/runtime/bin/systemd-creds");
        assert_eq!(
            provider.get_args().collect::<Vec<_>>(),
            [
                "--user",
                "--newline=no",
                "decrypt",
                "--name=sample",
                "-",
                "-"
            ]
        );
        assert!(provider.get_envs().next().is_none());
    }

    fn synthetic(program: &str) -> Command {
        let mut child = Command::new("/bin/sh");
        child
            .env_clear()
            .args(["-c", program])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        child
    }

    #[test]
    fn validates_provider_status_and_output_before_handoff() {
        let input = receive(synthetic("printf 1"), || false).unwrap();
        assert_eq!(input.into_reader().read(&mut [0]).unwrap(), 1);
        for script in [
            "exit 0",
            "printf 1; exit 1",
            "kill -9 $$",
            "exec /usr/bin/head -c 4097 /dev/zero",
        ] {
            let deadline = Instant::now() + Duration::from_secs(1);
            assert!(matches!(
                receive(synthetic(script), || Instant::now() >= deadline),
                Err(Error::Credential)
            ));
        }
    }

    #[test]
    fn runs_the_selected_client_with_its_input_descriptor_at_offset_zero() {
        use std::os::unix::fs::PermissionsExt;

        let runtime = tempfile::tempdir().unwrap();
        let bin = runtime.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let client = bin.join("systemd-creds");
        let data = tempfile::tempfile().unwrap();
        let prefix = BASE64_STANDARD.encode(SCOPED_HOST_TPM2[0].to_be_bytes());
        data.write_all_at(prefix.as_bytes(), 0).unwrap();
        check_envelope(&data).unwrap();
        let build = || command(runtime.path(), "sample", data.try_clone().unwrap());
        assert!(matches!(receive(build(), || false), Err(Error::Credential)));
        std::fs::write(
            &client,
            r#"#!/bin/sh
test "$4" = "--name=sample" && test "$5" = "-" && test "$6" = "-" || exit 1
exec /bin/cat
"#,
        )
        .unwrap();
        std::fs::set_permissions(&client, std::fs::Permissions::from_mode(0o755)).unwrap();
        let input = receive(build(), || false).unwrap();
        let mut output = String::new();
        input.into_reader().read_to_string(&mut output).unwrap();
        assert_eq!(output, prefix);
        std::fs::write(&client, "#!/bin/sh\n/bin/true & wait\n").unwrap();
        assert_eq!(build().status().unwrap().signal(), Some(libc::SIGSYS));
    }

    #[test]
    fn filter_sets_parent_death_and_closes_extra_descriptors_on_exec() {
        const MARKER: &str = "RUSTWARD_FILTER_TEST_CHILD";
        if std::env::var_os(MARKER).is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", thread::current().name().unwrap()])
                .env(MARKER, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};
        let inherited = tempfile::tempfile().unwrap();
        fcntl_setfd(&inherited, FdFlags::empty()).unwrap();
        let parent = rustix::process::getppid().unwrap().as_raw_nonzero().get();
        install_filter(parent, process_filter().as_mut()).unwrap();
        assert!(fcntl_getfd(&inherited).unwrap().contains(FdFlags::CLOEXEC));
        let mut signal: libc::c_int = 0;
        unsafe {
            assert_eq!(libc::prctl(libc::PR_GET_PDEATHSIG, &mut signal, 0, 0, 0), 0);
            assert_eq!(libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0), 1);
            assert_eq!(
                libc::prctl(libc::PR_GET_SECCOMP, 0, 0, 0, 0),
                libc::SECCOMP_MODE_FILTER as libc::c_int
            );
        }
        assert_eq!(signal, libc::SIGKILL);
        assert_eq!(
            install_filter(-1, process_filter().as_mut())
                .unwrap_err()
                .raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[test]
    fn rejects_fork_and_stale_parent_before_delivery() {
        let parent = rustix::process::getpid().as_raw_nonzero().get();
        let mut child = synthetic("/bin/true & wait");
        restrict(&mut child, parent);
        assert_eq!(child.status().unwrap().signal(), Some(libc::SIGSYS));
        let mut child = synthetic("exit 0");
        restrict(&mut child, -1);
        assert_eq!(
            child.status().unwrap_err().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[test]
    fn cancellation_and_deadline_discard_partial_output() {
        assert!(matches!(
            receive(synthetic("printf 1"), || true),
            Err(Error::Credential)
        ));
        let deadline = Instant::now() + Duration::from_millis(100);
        let result = receive(synthetic("printf 1; exec /bin/sleep 20"), || {
            Instant::now() >= deadline
        });
        assert!(matches!(result, Err(Error::Credential)));
        assert!(Instant::now() >= deadline);
        assert!(deadline.elapsed() < Duration::from_secs(5));
    }
}
