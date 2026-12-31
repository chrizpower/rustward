use super::*;

#[test]
fn transport_failures_return_only_the_reason() {
    for (line, reason) in [
        ("Host key verification failed", Reason::Access),
        ("Permission denied (publickey).", Reason::Access),
        ("No space left on device", Reason::NoSpace),
        ("remote: No space left on device", Reason::Fetch),
        ("Disk quota exceeded", Reason::Quota),
        ("Permission denied", Reason::Permission),
        ("Read-only file system", Reason::ReadOnly),
        ("couldn't find remote ref main", Reason::MissingBranch),
        ("connection refused", Reason::Fetch),
    ] {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo \"$1\" >&2; exit 1", "sh", line]);
        assert_eq!(
            fetch_objects(&mut command).unwrap_err().diagnostic().reason,
            reason
        );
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
                    ..Request::default()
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
        ..Request::default()
    };
    fs::write(root.join("sources").join(&req.policy), source).unwrap();
    let fetch = || refresh(root, &req, url, transport.to_str().unwrap(), None);
    let first = fetch().unwrap();
    assert_eq!(first.commit, git(&["rev-parse", "HEAD"]));
    assert_eq!(fetch().unwrap().manifest, first.manifest);
    let path = root.join("checkouts").join(&first.manifest);
    let epoch = std::time::SystemTime::UNIX_EPOCH;
    for held in [true, false] {
        File::open(&path).unwrap().set_modified(epoch).unwrap();
        let (mut client, server) = UnixStream::pair().unwrap();
        let pressure = Some(super::super::Pressure { high: 100, low: 99 });
        let request = Request {
            pressure,
            ..req.clone()
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                use std::io::BufRead;
                let mut line = String::new();
                io::BufReader::new(&client).read_line(&mut line).unwrap();
                assert_eq!(line, "protect\n");
                assert!(
                    File::open(root.join("checkouts"))
                        .unwrap()
                        .try_lock()
                        .is_err()
                );
                writeln!(client, "{}", usize::from(held)).unwrap();
                if held {
                    client.write_all(first.manifest.as_bytes()).unwrap();
                }
                line.clear();
                io::BufReader::new(&client).read_line(&mut line).unwrap();
                assert_eq!(line, format!("pin {}\n", first.manifest));
                assert!(
                    File::open(root.join("checkouts"))
                        .unwrap()
                        .try_lock()
                        .is_err()
                );
                client.write_all(b"+").unwrap();
            });
            assert_eq!(
                refresh(
                    root,
                    &request,
                    url,
                    transport.to_str().unwrap(),
                    Some(server)
                )
                .unwrap()
                .manifest,
                first.manifest
            );
        });
        assert_eq!(path.metadata().unwrap().modified().unwrap() == epoch, held);
    }
    let record = root
        .join("cache")
        .join(&req.policy)
        .join(format!("tree-{}", first.commit));
    let tree = root.join("checkouts").join(&first.manifest);
    fs::remove_dir_all(&tree).unwrap();
    fs::write(&tree, b"unexpected").unwrap();
    assert_eq!(fetch().unwrap_err().diagnostic().stage, Stage::Verify);
    fs::remove_file(&tree).unwrap();
    assert_eq!(fetch().unwrap().manifest, first.manifest);
    fs::write(&record, b"invalid").unwrap();
    assert_eq!(fetch().unwrap().manifest, first.manifest);
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    assert_eq!(fetch().unwrap_err().diagnostic().stage, Stage::Cache);
    fs::remove_dir(&record).unwrap();
    mode(&root.join("cache"), 0o755).unwrap();
    assert_eq!(fetch().unwrap_err().diagnostic().stage, Stage::Cache);
    mode(&root.join("cache"), 0o700).unwrap();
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
    assert_eq!(
        fetch().unwrap_err().diagnostic().reason,
        Reason::MissingBranch
    );
    git(&["tag", "main", &first.commit]);
    let tag_only = Request {
        policy: "c".repeat(64),
        branch: "main".into(),
        ..Request::default()
    };
    assert_eq!(
        refresh(root, &tag_only, url, transport.to_str().unwrap(), None)
            .unwrap_err()
            .diagnostic()
            .reason,
        Reason::MissingBranch
    );
    git(&["tag", "-d", "main"]);
    git(&["branch", "main", &first.commit]);
    assert_eq!(fetch().unwrap().commit, first.commit);
    git(&["checkout", "main"]);
    std::os::unix::fs::symlink("site.yml", remote.join("plays/link")).unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "link"]);
    assert_eq!(fetch().unwrap_err().diagnostic().reason, Reason::Tree);
    git(&["rm", "plays/link"]);
    fs::write(
        remote.join("pointer"),
        "version https://git-lfs.github.com/spec/v1\n",
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "pointer"]);
    assert_eq!(fetch().unwrap_err().diagnostic().reason, Reason::Tree);
    git(&["rm", "pointer"]);
    git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{},sub", first.commit),
    ]);
    git(&["commit", "-m", "submodule"]);
    assert_eq!(fetch().unwrap_err().diagnostic().reason, Reason::Tree);
    git(&["rm", "--cached", "sub"]);
    File::create(remote.join("large"))
        .unwrap()
        .set_len(32 * 1024 * 1024 + 1)
        .unwrap();
    git(&["add", "large"]);
    git(&["commit", "-m", "oversized"]);
    assert_eq!(fetch().unwrap_err().diagnostic().reason, Reason::Limit);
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

#[test]
fn handoff_protects_every_reader_and_rejects_an_unpinned_reply() {
    use crate::{
        admission::Store,
        repository::{Protection, request},
        safety::Safety,
        telemetry::Telemetry,
    };
    use std::os::unix::net::UnixListener;
    let temp = crate::installation::tests::private_directory();
    let db = temp.path().join("state");
    let telemetry = Telemetry::start(|_| Ok(())).unwrap();
    let protection = Protection::new(db.clone(), Safety::observed(telemetry.clone()));
    let listener = UnixListener::bind(temp.path().join("prepare.sock")).unwrap();
    let uid = rustix::process::geteuid().as_raw();
    let fetch = || {
        request(
            temp.path(),
            uid,
            &"c".repeat(64),
            "main",
            Some(&protection),
            || false,
        )
    };
    let id = "a".repeat(64);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for attempt in 0..4 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut req: Request = read_message(&socket).unwrap();
                receive_protection(&mut socket, &mut req).unwrap();
                assert_eq!(req.pressure.is_none(), attempt == 0);
                assert_eq!(req.protected.len(), usize::from(attempt == 2));
                if attempt == 2 {
                    assert_eq!(req.protected[0], id);
                }
                if attempt == 0 {
                    let mut d = Failure::io(
                        Stage::CheckoutWrite,
                        Storage::Checkout,
                        rustix::io::Errno::NOSPC.into(),
                    )
                    .diagnostic();
                    d.cleanup = Some(super::super::Cleanup::Failed);
                    write_message(&mut socket, &Reply::Err(Failure::Detail(d))).unwrap();
                    continue;
                }
                if attempt != 3 {
                    pin(&mut socket, &id).unwrap();
                }
                write_message(
                    &mut socket,
                    &Reply::Ok(Checkout {
                        manifest: id.clone(),
                        commit: "b".repeat(40),
                        cleanup: None,
                        pin: None,
                    }),
                )
                .unwrap();
            }
        });
        assert_eq!(fetch().unwrap_err().name(), "storage");
        assert!(
            telemetry
                .scrape()
                .contains("rustward_repository_cleanup_total{result=\"failed\"} 1")
        );
        let _store = Store::initialize(&db).unwrap();
        let first = fetch().unwrap();
        let shared = first.clone();
        drop(first);
        let second = fetch().unwrap();
        drop(shared);
        assert_eq!(protection.protected().unwrap(), vec![id.clone()]);
        drop(second);
        assert_eq!(fetch().unwrap_err(), Failure::Tree);
    });
}

#[test]
fn invalid_protection_never_permits_removal() {
    for body in ["4097\n".into(), format!("1\n{}", "z".repeat(64))] {
        let (mut service, mut worker) = UnixStream::pair().unwrap();
        service.write_all(body.as_bytes()).unwrap();
        assert_eq!(
            receive_protection(&mut worker, &mut Request::default()),
            Err(Failure::Access)
        );
    }
    let (mut service, mut worker) = UnixStream::pair().unwrap();
    service.write_all(b"!").unwrap();
    assert_eq!(pin(&mut worker, &"a".repeat(64)), Err(Failure::Cancelled));
}

#[test]
fn checked_socket_rejects_invalid_pressure_before_spawning() {
    let base = std::env::var_os("RUSTWARD_TEST_FIXTURE_ROOT")
        .unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let dir = tempfile::tempdir_in(base).unwrap();
    let root = dir.path();
    mode(root, 0o750).unwrap();
    fs::create_dir(root.join("checkouts")).unwrap();
    mode(&root.join("checkouts"), 0o755).unwrap();
    let program = root.join("worker");
    fs::write(&program, "#!/bin/sh\nprintf '%s\\n' '{\"Err\":\"tree\"}'\n").unwrap();
    mode(&program, 0o700).unwrap();
    let uid = rustix::process::geteuid().as_raw() + 1;
    for high in [50, 80, 101] {
        let (mut client, server) = UnixStream::pair().unwrap();
        let req = Request {
            policy: "a".repeat(64),
            branch: "main".into(),
            pressure: Some(super::super::Pressure { high, low: 60 }),
            ..Request::default()
        };
        write_message(&mut client, &req).unwrap();
        let result = serve_request(root, uid, server, &program);
        if high == 80 {
            result.unwrap();
            assert_eq!(
                read_message::<Reply>(&client).unwrap().unwrap_err(),
                Failure::Tree
            );
        } else {
            assert_eq!(result, Err(Failure::Access));
        }
    }
}
