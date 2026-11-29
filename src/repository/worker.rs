use super::{Checkout, Failure, Reply, Request, export, read_message, write_message};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::AsFd,
        unix::{
            fs::{MetadataExt, PermissionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    url: String,
    identity: String,
    known_hosts: String,
}

pub fn command(
    args: impl Iterator<Item = std::ffi::OsString>,
    internal: bool,
) -> Result<(), String> {
    let args: Vec<_> = args.collect();
    let result = match args.as_slice() {
        [root, uid] if !internal => uid
            .to_str()
            .and_then(|s| s.parse().ok())
            .ok_or(Failure::Access)
            .and_then(|uid| serve(Path::new(root), uid)),
        [root, policy, branch] if internal => {
            let req = Request {
                policy: policy.to_str().unwrap_or("").into(),
                branch: branch.to_str().unwrap_or("").into(),
            };
            write_message(&mut io::stdout().lock(), &prepare(Path::new(root), &req))
                .map_err(Into::into)
        }
        _ => Err(Failure::Access),
    };
    result.map_err(|e| format!("Repository preparation: {}", e.name()))
}

// systemd supplies one connected Unix socket on standard input for each instance.
fn serve(root: &Path, execution_uid: u32) -> Result<(), Failure> {
    let uid = rustix::process::geteuid().as_raw();
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    if uid == 0
        || execution_uid == uid
        || rustix::net::sockopt::socket_peercred(&socket)
            .map_err(|_| Failure::Access)?
            .uid
            .as_raw()
            != execution_uid
    {
        return Err(Failure::Access);
    }
    crate::runtime::Catalog::open_checkouts(
        &root.join("checkouts"),
        crate::runtime::Protection {
            preparation_uid: uid,
            execution_uid,
        },
    )
    .map_err(|_| Failure::Access)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let request: Request = read_message(&socket)?;
    if !request.valid() {
        return Err(Failure::Access);
    }
    run_worker(socket, root, request, Path::new("/proc/self/exe"))
}

fn run_worker(
    mut socket: UnixStream,
    root: &Path,
    request: Request,
    binary: &Path,
) -> Result<(), Failure> {
    let mut child = Command::new(binary)
        .arg("repository-export")
        .arg(root)
        .args([request.policy, request.branch])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .process_group(0)
        .spawn()?;
    let start = Instant::now();
    socket.set_read_timeout(Some(Duration::from_millis(50)))?;
    let reply = loop {
        if child.try_wait()?.is_some() {
            break read_message::<Reply>(child.stdout.take().unwrap())
                .unwrap_or(Err(Failure::Fetch));
        }
        let mut buf = [0];
        let stop = match socket.read(&mut buf) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                start.elapsed() >= Duration::from_secs(300)
            }
            _ => true,
        };
        if stop {
            if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            child.wait()?;
            break Err(if start.elapsed() >= Duration::from_secs(300) {
                Failure::Timeout
            } else {
                Failure::Cancelled
            });
        }
    };
    write_message(&mut socket, &reply)?;
    Ok(())
}

fn fetch_objects(command: &mut Command) -> Result<(), Failure> {
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stderr = child.stderr.take().unwrap();
    let mut prefix = Vec::new();
    (&mut stderr).take(4096).read_to_end(&mut prefix)?;
    io::copy(&mut stderr, &mut io::sink())?;
    if child.wait()?.success() {
        return Ok(());
    }
    let diagnostic = String::from_utf8_lossy(&prefix);
    let failure = if diagnostic.contains("Host key verification failed")
        || diagnostic.contains("Permission denied (publickey")
    {
        Failure::Access
    } else if diagnostic.contains("couldn't find remote ref")
        || diagnostic.contains("not found in upstream")
    {
        Failure::MissingBranch
    } else if diagnostic.contains("Disk quota exceeded")
        || diagnostic.contains("No space left on device")
    {
        Failure::Limit
    } else {
        Failure::Fetch
    };
    Err(failure)
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, Failure> {
    let mut data = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(Failure::Limit);
    }
    Ok(data)
}

fn replace(path: &Path, data: &[u8]) -> Result<(), Failure> {
    use io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|_| Failure::Storage)?;
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

fn prepare(root: &Path, req: &Request) -> Reply {
    if !req.valid() || !root.is_absolute() {
        return Err(Failure::Access);
    }
    let bytes =
        read_limited(&root.join("sources").join(&req.policy), 4096).map_err(|_| Failure::Access)?;
    if hex::encode(Sha256::digest(&bytes)) != req.policy {
        return Err(Failure::Access);
    }
    let source: Source = toml::from_str(std::str::from_utf8(&bytes).map_err(|_| Failure::Access)?)
        .map_err(|_| Failure::Access)?;
    if !source.url.starts_with("ssh://")
        || !source.url.is_ascii()
        || source
            .url
            .bytes()
            .any(|b| !b.is_ascii_alphanumeric() && !b"@./:_-".contains(&b))
        || ![&source.identity, &source.known_hosts]
            .iter()
            .all(|n| crate::config::valid_credential_name(n))
    {
        return Err(Failure::Access);
    }
    let credentials = root.join("credentials");
    let meta = credentials
        .symlink_metadata()
        .map_err(|_| Failure::Access)?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(Failure::Access);
    }
    for name in [&source.identity, &source.known_hosts] {
        if !credentials
            .join(name)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
        {
            return Err(Failure::Access);
        }
    }
    let quote = |name: &str| -> Result<String, Failure> {
        let p = root.join("credentials").join(name);
        Ok(format!(
            "'{}'",
            p.to_str().ok_or(Failure::Access)?.replace('\'', "'\\''")
        ))
    };
    let ssh = format!(
        "/usr/bin/ssh -F /dev/null -oBatchMode=yes -oIdentitiesOnly=yes -oIdentityAgent=none -oStrictHostKeyChecking=yes -oGlobalKnownHostsFile=/dev/null -oUserKnownHostsFile={} -i {}",
        quote(&source.known_hosts)?,
        quote(&source.identity)?
    );
    refresh(root, req, &source.url, &ssh)
}

// The caller supplies the trusted SSH command and a validated source.
fn refresh(root: &Path, req: &Request, url: &str, ssh: &str) -> Reply {
    let cache = root.join("cache");
    let meta = cache.symlink_metadata()?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(Failure::Access);
    }
    let container = cache.join(&req.policy);
    fs::create_dir_all(&container)?;
    let dir = container.join("git");
    let command = || {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/nonexistent")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "ssh")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_VARIANT", "ssh")
            .env("GIT_SSH_COMMAND", ssh)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        cmd
    };
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(container.join("lock"))?;
    lock.lock()?;
    let git = || {
        let mut cmd = command();
        cmd.arg("--git-dir").arg(&dir);
        cmd
    };
    let dirty = container.join("fetch-pending");
    if dirty.exists() && dir.exists() {
        // A killed Git process can leave reference locks. Only the bare cache is rebuildable.
        let retired = tempfile::tempdir_in(&container)?;
        fs::rename(&dir, retired.path().join("git"))?;
        retired.close()?;
    }
    let target = format!("refs/heads/{}", req.branch);
    replace(&dirty, b"")?;
    eprintln!("repository fetch");
    let transfer = if dir.exists() {
        fetch_objects(git().args([
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
            "--",
            url,
            &format!("+{target}:{target}"),
        ]))
    } else {
        let tmp = tempfile::tempdir_in(&container)?;
        let cloned = fetch_objects(
            command()
                .args([
                    "clone",
                    "--bare",
                    "--single-branch",
                    "--no-tags",
                    "--no-local",
                    "--template=",
                    "--branch",
                    &req.branch,
                    "--",
                    url,
                ])
                .arg(tmp.path()),
        );
        if cloned.is_ok() {
            fs::rename(tmp.path(), &dir)?;
        }
        cloned
    };
    fs::remove_file(dirty)?;
    transfer?;
    // A single-branch clone also accepts a tag. Require the exact branch reference.
    let id = git()
        .args(["show-ref", "--verify", "--hash", &target])
        .output()?;
    if !id.status.success() {
        return Err(Failure::MissingBranch);
    }
    let commit = std::str::from_utf8(&id.stdout)
        .map_err(|_| Failure::Tree)?
        .trim()
        .to_owned();
    let record = container.join(format!("tree-{commit}"));
    let manifest = match fs::read_to_string(&record) {
        Ok(id)
            if crate::config::repository::digest(&id)
                && root.join("checkouts").join(&id).is_dir() =>
        {
            id
        }
        _ => {
            let id = export::publish(&git, root, &commit, &req.policy)?;
            replace(&record, id.as_bytes())?;
            eprintln!("repository published");
            id
        }
    };
    let checkout = Checkout { commit, manifest };
    Ok(checkout)
}

pub(super) fn mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_failures_return_only_the_reason() {
        for (line, reason) in [
            ("Host key verification failed", Failure::Access),
            ("Permission denied (publickey).", Failure::Access),
            ("No space left on device", Failure::Limit),
            ("couldn't find remote ref main", Failure::MissingBranch),
            ("connection refused", Failure::Fetch),
        ] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "echo \"$1\" >&2; exit 1", "sh", line]);
            assert_eq!(fetch_objects(&mut command).unwrap_err(), reason);
        }
    }

    #[test]
    fn worker_reports_completion_and_reaps_a_cancelled_child() {
        for cancel in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let program = temp.path().join("worker");
            fs::write(
                &program,
                if cancel {
                    "#!/bin/sh\nexec /bin/sleep 30\n"
                } else {
                    "#!/bin/sh\nprintf '%s\\n' '{\"Err\":\"tree\"}'\n"
                },
            )
            .unwrap();
            mode(&program, 0o700).unwrap();
            let (mut client, server) = UnixStream::pair().unwrap();
            let work = std::thread::spawn(move || {
                run_worker(
                    server,
                    temp.path(),
                    Request {
                        policy: "a".repeat(64),
                        branch: "main".into(),
                    },
                    &program,
                )
            });
            if cancel {
                std::io::Write::write_all(&mut client, b"!").unwrap();
            }
            assert_eq!(
                read_message::<Reply>(&client).unwrap().unwrap_err(),
                if cancel {
                    Failure::Cancelled
                } else {
                    Failure::Tree
                }
            );
            work.join().unwrap().unwrap();
        }
    }

    #[test]
    fn fetch_shares_objects_and_pins_exact_trees_across_branch_replacement() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for name in ["cache", "checkouts", "remote", "sources"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        mode(&root.join("cache"), 0o700).unwrap();
        let remote = root.join("remote");
        let git = |args: &[&str]| {
            let out = Command::new("/usr/bin/git")
                .current_dir(&remote)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-b", "main"]);
        fs::create_dir(remote.join("plays")).unwrap();
        fs::write(remote.join("plays/site.yml"), "first").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "first"]);
        let transport = root.join("transport");
        fs::write(
            &transport,
            format!(
                "#!/bin/sh\nexec /usr/bin/git-upload-pack '{}'\n",
                remote.display()
            ),
        )
        .unwrap();
        mode(&transport, 0o700).unwrap();
        let url = "ssh://git@127.0.0.1:1/remote";
        let source = format!("url='{url}'\nidentity='key'\nknown_hosts='hosts'\n");
        let req = Request {
            policy: hex::encode(Sha256::digest(&source)),
            branch: "main".into(),
        };
        fs::write(root.join("sources").join(&req.policy), source).unwrap();
        let fetch = || refresh(root, &req, url, transport.to_str().unwrap());
        let first = fetch().unwrap();
        assert_eq!(first.commit, git(&["rev-parse", "HEAD"]));
        assert_eq!(fetch().unwrap().manifest, first.manifest);
        git(&["checkout", "--orphan", "replacement"]);
        fs::write(remote.join("plays/site.yml"), "second").unwrap();
        git(&["commit", "-am", "replacement"]);
        git(&["branch", "-f", "main", "HEAD"]);
        let second = fetch().unwrap();
        assert_ne!(first.commit, second.commit);
        let cache = root.join("cache").join(&req.policy);
        fs::write(cache.join("fetch-pending"), "").unwrap();
        assert_eq!(fetch().unwrap().commit, second.commit);
        for (p, text) in [(&first, "first"), (&second, "second")] {
            assert_eq!(
                fs::read_to_string(
                    root.join("checkouts")
                        .join(&p.manifest)
                        .join("tree/plays/site.yml")
                )
                .unwrap(),
                text
            );
        }
        git(&["branch", "-D", "main"]);
        assert_eq!(fetch().unwrap_err(), Failure::MissingBranch);
        git(&["tag", "main", &first.commit]);
        let tag_only = Request {
            policy: "c".repeat(64),
            branch: "main".into(),
        };
        assert_eq!(
            refresh(root, &tag_only, url, transport.to_str().unwrap()).unwrap_err(),
            Failure::MissingBranch
        );
        git(&["tag", "-d", "main"]);
        git(&["branch", "main", &first.commit]);
        assert_eq!(fetch().unwrap().commit, first.commit);
        git(&["checkout", "main"]);
        std::os::unix::fs::symlink("site.yml", remote.join("plays/link")).unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "link"]);
        assert_eq!(fetch().unwrap_err(), Failure::Tree);
        git(&["rm", "plays/link"]);
        fs::write(
            remote.join("pointer"),
            "version https://git-lfs.github.com/spec/v1\n",
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "pointer"]);
        assert_eq!(fetch().unwrap_err(), Failure::Tree);
        git(&["rm", "pointer"]);
        git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},sub", first.commit),
        ]);
        git(&["commit", "-m", "submodule"]);
        assert_eq!(fetch().unwrap_err(), Failure::Tree);
        git(&["rm", "--cached", "sub"]);
        File::create(remote.join("large"))
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        git(&["add", "large"]);
        git(&["commit", "-m", "oversized"]);
        assert_eq!(fetch().unwrap_err(), Failure::Limit);
        assert_eq!(fs::read_dir(root.join("cache")).unwrap().count(), 2);
        let published = fs::read_dir(root.join("checkouts"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| crate::config::repository::digest(&entry.file_name().to_string_lossy()))
            .count();
        assert_eq!(published, 2);
        let credentials = root.join("credentials");
        fs::create_dir(&credentials).unwrap();
        mode(&credentials, 0o700).unwrap();
        for name in ["hosts", "key"] {
            fs::write(credentials.join(name), "").unwrap();
        }
        assert!(prepare(root, &req).is_err());
        fs::write(root.join("sources").join(&req.policy), "changed").unwrap();
        assert_eq!(prepare(root, &req).unwrap_err(), Failure::Access);
    }
}
