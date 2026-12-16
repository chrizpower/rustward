use super::{
    Checkout, Diagnostic, Failure, Reason, Reply, Request, Stage, Storage, cleanup, export,
    read_message, write_message,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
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
                ..Request::default()
            };
            write_message(&mut io::stdout().lock(), &prepare(Path::new(root), &req))
                .map_err(Into::into)
        }
        [root, encoded] if internal => {
            let req: Request = encoded
                .to_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .ok_or("Invalid repository request")?;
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
    serve_request(root, execution_uid, socket, Path::new("/proc/self/exe"))
}

fn serve_request(
    root: &Path,
    execution_uid: u32,
    socket: UnixStream,
    binary: &Path,
) -> Result<(), Failure> {
    let uid = rustix::process::geteuid().as_raw();
    crate::runtime::Catalog::open_checkouts(
        &root.join("checkouts"),
        crate::runtime::Protection {
            preparation_uid: uid,
            execution_uid,
        },
    )
    .map_err(|_| Failure::Access)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request: Request = read_message(&socket)?;
    request.execution_uid = execution_uid;
    if !request.valid() {
        return Err(Failure::Access);
    }
    run_worker(socket, root, request, binary)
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
        .arg(serde_json::to_string(&request).map_err(|_| Failure::Access)?)
        .env_clear()
        .stdin(Stdio::from(socket.as_fd().try_clone_to_owned()?))
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .process_group(0)
        .spawn()?;
    let start = Instant::now();
    use rustix::net::{RecvFlags, recv};
    let reply = loop {
        if child.try_wait()?.is_some() {
            break read_message::<Reply>(child.stdout.take().unwrap())
                .unwrap_or(Err(Failure::Fetch));
        }
        let mut buf = [0];
        let stop = match recv(&socket, &mut buf, RecvFlags::PEEK | RecvFlags::DONTWAIT) {
            Ok((0, _)) => true,
            Ok(_) => buf[0] == b'!',
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => false,
            Err(_) => true,
        } || start.elapsed() >= Duration::from_secs(300);
        if !stop {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        child.wait()?;
        break Err(if start.elapsed() >= Duration::from_secs(300) {
            Failure::Timeout
        } else {
            Failure::Cancelled
        });
    };
    write_message(&mut socket, &reply)?;
    Ok(())
}

fn receive_protection(socket: &mut UnixStream, request: &mut Request) -> Result<(), Failure> {
    socket.write_all(b"protect\n")?;
    request.protected.clear();
    match read_message::<Option<usize>>(&*socket)? {
        Some(count) if count <= super::MAX_PROTECTED => {
            for _ in 0..count {
                let mut id = [0; 64];
                socket.read_exact(&mut id)?;
                let id = std::str::from_utf8(&id).map_err(|_| Failure::Access)?;
                if !crate::config::repository::digest(id) {
                    return Err(Failure::Access);
                }
                request.protected.push(id.into());
            }
        }
        None => request.pressure = None,
        _ => return Err(Failure::Access),
    }

    Ok(())
}

fn pin(socket: &mut UnixStream, manifest: &str) -> Result<(), Failure> {
    writeln!(socket, "pin {manifest}")?;
    let mut ack = [0];
    socket.read_exact(&mut ack)?;
    if ack != *b"+" {
        return Err(Failure::Cancelled);
    }

    Ok(())
}

fn fetch_objects(command: &mut Command) -> Result<(), Failure> {
    let fetch_io = |error| Failure::io(Stage::Fetch, Storage::Cache, error);
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(fetch_io)?;
    let mut stderr = child.stderr.take().unwrap();
    let mut prefix = Vec::new();
    (&mut stderr)
        .take(4096)
        .read_to_end(&mut prefix)
        .map_err(fetch_io)?;
    io::copy(&mut stderr, &mut io::sink()).map_err(fetch_io)?;
    if child.wait().map_err(fetch_io)?.success() {
        return Ok(());
    }
    let diagnostic = String::from_utf8_lossy(&prefix);
    let diagnostic = diagnostic
        .lines()
        .filter(|line| !line.trim_start().starts_with("remote:"))
        .collect::<Vec<_>>()
        .join("\n");
    let failure = if diagnostic.contains("Host key verification failed")
        || diagnostic.contains("Permission denied (publickey")
    {
        Failure::Access
    } else if diagnostic.contains("couldn't find remote ref")
        || diagnostic.contains("not found in upstream")
    {
        Failure::MissingBranch
    } else if diagnostic.contains("Disk quota exceeded") {
        Failure::Detail(Diagnostic::new(Stage::Fetch, Reason::Quota))
    } else if diagnostic.contains("No space left on device") {
        Failure::Detail(Diagnostic::new(Stage::Fetch, Reason::NoSpace))
    } else if diagnostic.contains("Read-only file system") {
        Failure::Detail(Diagnostic::new(Stage::Fetch, Reason::ReadOnly))
    } else if diagnostic.contains("Permission denied") {
        Failure::Detail(Diagnostic::new(Stage::Fetch, Reason::Permission))
    } else {
        Failure::Fetch
    };
    Err(failure.at(Stage::Fetch, Storage::Cache))
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, Failure> {
    let mut data = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(Failure::Limit);
    }
    Ok(data)
}

fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    use io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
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
    let service = if req.pressure.is_some() {
        Some(UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?))
    } else {
        None
    };
    refresh(root, req, &source.url, &ssh, service)
}

// The caller supplies the trusted SSH command and a validated source.
fn refresh(
    root: &Path,
    req: &Request,
    url: &str,
    ssh: &str,
    mut service: Option<UnixStream>,
) -> Reply {
    let cache_io = |error| Failure::io(Stage::Cache, Storage::Cache, error);
    let cache = root.join("cache");
    let meta = cache.symlink_metadata().map_err(cache_io)?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(Failure::Access.at(Stage::Cache, Storage::Cache));
    }
    let container = cache.join(&req.policy);
    fs::create_dir_all(&container).map_err(cache_io)?;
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
        .open(container.join("lock"))
        .map_err(cache_io)?;
    lock.lock().map_err(cache_io)?;
    let git = || {
        let mut cmd = command();
        cmd.arg("--git-dir").arg(&dir);
        cmd
    };
    let dirty = container.join("fetch-pending");
    if dirty.try_exists().map_err(cache_io)? && dir.try_exists().map_err(cache_io)? {
        // A killed Git process can leave reference locks. Only the bare cache is rebuildable.
        let retired = tempfile::tempdir_in(&container).map_err(cache_io)?;
        fs::rename(&dir, retired.path().join("git")).map_err(cache_io)?;
        retired.close().map_err(cache_io)?;
    }
    let target = format!("refs/heads/{}", req.branch);
    replace(&dirty, b"").map_err(cache_io)?;
    eprintln!("repository fetch");
    let transfer = if dir.try_exists().map_err(cache_io)? {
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
        let tmp = tempfile::tempdir_in(&container).map_err(cache_io)?;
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
            fs::rename(tmp.path(), &dir).map_err(cache_io)?;
        }
        cloned
    };
    fs::remove_file(dirty).map_err(cache_io)?;
    transfer?;
    // A single-branch clone also accepts a tag. Require the exact branch reference.
    let id = git()
        .args(["show-ref", "--verify", "--hash", &target])
        .output()
        .map_err(|error| Failure::io(Stage::Resolve, Storage::Cache, error))?;
    if !id.status.success() {
        return Err(Failure::MissingBranch.at(Stage::Resolve, Storage::Cache));
    }
    let commit = std::str::from_utf8(&id.stdout)
        .map_err(|_| Failure::Tree.at(Stage::Resolve, Storage::Cache))?
        .trim()
        .to_owned();
    let record = container.join(format!("tree-{commit}"));
    let catalog = root.join("checkouts");
    let checkout_io = |error| Failure::io(Stage::CheckoutCreate, Storage::Checkout, error);
    let directory = File::from(
        rustix::fs::open(
            &catalog,
            rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::RDONLY,
            rustix::fs::Mode::empty(),
        )
        .map_err(|error| checkout_io(error.into()))?,
    );
    directory.lock().map_err(checkout_io)?;
    let mut request = req.clone();
    if let Some(socket) = &mut service {
        receive_protection(socket, &mut request)?;
    } else {
        request.pressure = None;
    }
    let req = &request;
    let selected = match fs::read_to_string(&record) {
        Ok(id) if crate::config::repository::digest(&id) => {
            match catalog.join(&id).symlink_metadata() {
                Ok(meta) if meta.is_dir() => {
                    // Verification compares directory timestamps before and after reading.
                    if req.pressure.is_some() && !req.protected.contains(&id) {
                        let fd = rustix::fs::openat(
                            &directory,
                            id.as_str(),
                            rustix::fs::OFlags::DIRECTORY
                                | rustix::fs::OFlags::NOFOLLOW
                                | rustix::fs::OFlags::RDONLY
                                | rustix::fs::OFlags::CLOEXEC,
                            rustix::fs::Mode::empty(),
                        )
                        .map_err(|error| checkout_io(error.into()))?;
                        File::from(fd)
                            .set_modified(std::time::SystemTime::now())
                            .map_err(checkout_io)?;
                    }
                    Some(id)
                }
                Ok(_) => return Err(Failure::Tree.at(Stage::Verify, Storage::Checkout)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(checkout_io(error)),
            }
        }
        Ok(_) => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(cache_io(error)),
    };
    let (manifest, cleanup) =
        cleanup::prepare(&catalog, &directory, req, selected.as_deref(), || {
            if let Some(id) = &selected {
                return Ok(id.clone());
            }
            let id = export::publish(&git, root, &commit, &req.policy)?;
            replace(&record, id.as_bytes()).map_err(cache_io)?;
            eprintln!("repository published");
            Ok(id)
        })?;
    if let Some(socket) = &mut service {
        pin(socket, &manifest)?;
    }
    let checkout = Checkout {
        pin: None,
        commit,
        manifest,
        cleanup,
    };
    Ok(checkout)
}

pub(super) fn mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(test)]
mod tests;
