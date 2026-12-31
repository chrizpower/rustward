mod denials;
mod handoff;
mod python;
use super::*;
use crate::runtime::{self, Catalog, WorkRoot, host};
use sha2::{Digest, Sha256};
fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}
pub(crate) struct Native {
    _outer: tempfile::TempDir,
    pub(crate) roots: Roots,
    path: PathBuf,
    pub(crate) id: String,
    source: String,
    db: PathBuf,
}
impl Native {
    pub(crate) fn new(host_ref: bool) -> Self {
        Self::with_client(host_ref, false)
    }
    fn with_client(host_ref: bool, client: bool) -> Self {
        let base = std::env::var_os("RUSTWARD_TEST_FIXTURE_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let outer = tempfile::Builder::new()
            .prefix(".runtime-fixture-controller-")
            .tempdir_in(base)
            .unwrap();
        mode(outer.path(), 0o755);
        let uid = rustix::process::geteuid().as_raw();
        let policy = runtime::Protection {
            preparation_uid: uid,
            execution_uid: uid + 1,
        };
        for (path, bits) in [
            ("runtimes", 0o755),
            ("hosts", 0o755),
            ("work", 0o700),
            ("logs", 0o700),
        ] {
            fs::create_dir(outer.path().join(path)).unwrap();
            mode(&outer.path().join(path), bits);
        }
        let host_source = format!(
            "version=1\nlauncher='/usr/bin/env'\n[files.'/usr/bin/env']\nsha256='{}'\nexecutable=true\n",
            hex::encode(Sha256::digest(fs::read("/usr/bin/env").unwrap()))
        );
        let host_id = host::manifest_id(&host_source).unwrap();
        let host_path = outer.path().join("hosts").join(format!("{host_id}.toml"));
        fs::write(&host_path, host_source).unwrap();
        mode(&host_path, 0o644);
        let mut source = format!(
            "version=1\ndirectories=['bin']\n[files.'bin/task']\nsha256='{}'\nexecutable=true\n",
            hex::encode(Sha256::digest(b"synthetic"))
        );
        if client {
            source.push_str(&format!(
                "[files.'bin/systemd-creds']\nsha256='{}'\nexecutable=true\n",
                hex::encode(Sha256::digest(b"synthetic"))
            ));
        }
        if host_ref {
            source = format!("host='{host_id}'\n{source}");
        }
        let id = runtime::manifest_id(&source).unwrap();
        let path = outer.path().join("runtimes").join(&id);
        fs::create_dir(&path).unwrap();
        mode(&path, 0o755);
        fs::create_dir(path.join("bin")).unwrap();
        mode(&path.join("bin"), 0o755);
        fs::write(path.join("bin/task"), b"synthetic").unwrap();
        mode(&path.join("bin/task"), 0o755);
        if client {
            fs::copy(path.join("bin/task"), path.join("bin/systemd-creds")).unwrap();
        }
        fs::write(path.join("runtime.toml"), &source).unwrap();
        mode(&path.join("runtime.toml"), 0o644);
        let roots = Roots {
            runtimes: Catalog::open(
                outer.path().join("runtimes"),
                policy,
                runtime::Limits::default(),
            )
            .unwrap(),
            hosts: host::Catalog::open(
                outer.path().join("hosts"),
                policy,
                runtime::Limits::default(),
            )
            .unwrap(),
            work: WorkRoot::open(outer.path().join("work")).unwrap(),
            logs: WorkRoot::open(outer.path().join("logs")).unwrap(),
        };
        let state = outer.path().join("state");
        fs::create_dir(&state).unwrap();
        mode(&state, 0o700);
        let db = state.join("state.db");
        Store::initialize(&db).unwrap();
        Self {
            _outer: outer,
            roots,
            path,
            id,
            source,
            db,
        }
    }
    fn permit(&self) -> (Session, dispatch::Permit) {
        self.task_permit(None)
    }
    fn task_permit(&self, repo: Option<&str>) -> (Session, dispatch::Permit) {
        self.claim(
            repo,
            crate::config::SupervisorKind::Systemd,
            Safety::default(),
        )
    }
    fn claim(
        &self,
        repo: Option<&str>,
        owner: crate::config::SupervisorKind,
        safety: Safety,
    ) -> (Session, dispatch::Permit) {
        let config_root = self._outer.path().join("config");
        fs::create_dir(&config_root).unwrap();
        fs::create_dir(config_root.join("tasks")).unwrap();
        fs::create_dir(config_root.join("schedules")).unwrap();
        fs::write(
            config_root.join("rustward.toml"),
            "version=2\n[storage]\nstate_directory='state'\n",
        )
        .unwrap();
        fs::write(
            config_root.join("tasks/task.toml"),
            format!(
                "label='Synthetic'\narguments=[]\ninputs=[]\nexecutable='{}'\nworking_directory='{}'\n",
                self.path.join("bin/task").display(),
                self.path.display()
            ),
        )
        .unwrap();
        if let Some(source) = repo {
            fs::write(config_root.join("rustward.toml"),format!("version=2\n[storage]\nstate_directory='state'\n[repository_sources]\nops='{source}'\n")).unwrap();
            fs::write(config_root.join("tasks/task.toml"),format!("label='Git task'\narguments=[]\ninputs=[]\nexecutable='{}'\n[repository]\nsource='ops'\nbranch='main'\ndirectory='plays'\n",self.path.join("bin/task").display())).unwrap();
        }
        let config = crate::config::load(config_root.join("rustward.toml")).unwrap();
        let mut store = Store::open(&self.db).unwrap();
        let key = store.issue_key().unwrap();
        store
            .admit(&key, &config, "task", &BTreeMap::new(), &self.id)
            .unwrap();
        let mut session = Session::open_for(&self.db, Limits::default(), safety, owner).unwrap();
        session.set_paused(false).unwrap();
        let dispatch::Claim::Ready(permit) = session.claim_next().unwrap() else {
            panic!()
        };
        (session, permit)
    }
}
#[test]
fn native_preparation_verifies_host_creates_private_roots_and_preserves_command() {
    let n = Native::new(true);
    let (_session, permit) = n.permit();
    let registry = Registry::new(Safety::default());
    registry.insert(
        permit.launch().run_id.clone(),
        None,
        false,
        false,
        Duration::from_secs(30),
    );
    let mut prepared = n.roots.prepare(permit, 31, &registry);
    assert!(prepared.failure.is_none());
    assert_eq!(
        prepared.permit.launch().working_directory,
        n.path.to_str().unwrap()
    );
    assert_eq!(
        prepared.profile.as_ref().unwrap().environment()["HOME"],
        prepared.work.as_ref().unwrap().path().to_str().unwrap()
    );
    assert_eq!(
        n.roots.runtimes.verify(&n.id).unwrap().host_id(),
        Some(
            host::manifest_id(
                &fs::read_to_string(
                    n.roots
                        .hosts
                        .path()
                        .read_dir()
                        .unwrap()
                        .next()
                        .unwrap()
                        .unwrap()
                        .path()
                )
                .unwrap()
            )
            .unwrap()
            .as_str()
        )
    );
    drop(prepared.writers.take());
    let report = prepared.capture.take().unwrap().finish().unwrap();
    assert_eq!(report.retained_bytes(), 0);
    assert!(
        n.roots
            .recover(&prepared.permit.launch().run_id, 31)
            .is_ok()
    );
    assert!(!n.roots.binding(0));
    assert!(!n.roots.binding(n.roots.runtimes.execution_uid()));
    assert!(matches!(
        Controller::open(
            &n.db,
            n.roots.clone(),
            Limits::default(),
            Fake::default(),
            Safety::default()
        ),
        Err(crate::controller::Error::Context)
    ));
}
#[test]
fn native_preparation_refuses_missing_host_changed_runtime_and_capture_collision() {
    for change in 0..4 {
        let n = Native::new(change != 0);
        let (_session, permit) = n.permit();
        let registry = Registry::new(Safety::default());
        match change {
            1 => fs::write(n.path.join("bin/task"), b"changed").unwrap(),
            2 => {
                fs::create_dir(n.roots.logs.path().join(permit.launch().run_id.as_str())).unwrap();
            }
            3 => fs::write(
                n.path.join("runtime.toml"),
                n.source.replace("executable=true", "executable=false"),
            )
            .unwrap(),
            _ => {}
        }
        let prepared = n.roots.prepare(permit, 31, &registry);
        assert!(prepared.failure.is_some());
        assert!(prepared.capture.is_none());
    }
}

#[test]
fn replaced_private_output_root_is_rejected_in_setup_and_recovery() {
    let n = Native::new(true);
    let (_session, permit) = n.permit();
    let id = permit.launch().run_id.clone();
    let registry = Registry::new(Safety::default());
    fs::rename(n.roots.logs.path(), n._outer.path().join("old-logs")).unwrap();
    fs::create_dir(n.roots.logs.path()).unwrap();
    mode(n.roots.logs.path(), 0o700);
    let prepared = n.roots.prepare(permit, 31, &registry);
    assert!(matches!(
        prepared.failure,
        Some(Failure::Runtime(dispatch::LaunchFailure::WorkDirectory))
    ));
    assert!(prepared.capture.is_none());
    assert!(n.roots.recover(&id, 31).is_err());
}

#[test]
fn removal_checks_the_pinned_root_and_retries_absent_output() {
    let fixture = Native::new(true);
    let id = RunId::new(&"a".repeat(64)).unwrap();
    let (capture, writers) = Capture::create(
        fixture.roots.logs.path(),
        &id,
        capture::Options { retained_bytes: 16 },
    )
    .unwrap();
    drop(writers);
    drop(capture);
    let work = fixture.roots.work.create(&id).unwrap();
    let nested = work.path().join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("output"), "synthetic").unwrap();
    std::os::unix::fs::symlink(&fixture.path, nested.join("linked-runtime")).unwrap();
    fixture.roots.remove_expired_files(&id).unwrap();
    assert!(!work.path().exists());
    assert!(fixture.path.join("bin/task").is_file());
    fixture.roots.remove_expired_files(&id).unwrap();
    std::os::unix::fs::symlink(&fixture.path, work.path()).unwrap();
    assert_eq!(
        fixture.roots.remove_expired_files(&id),
        Err(admission::Error::Storage)
    );
    fs::remove_file(work.path()).unwrap();
    let output_root = fixture.roots.logs.path();
    fs::rename(output_root, output_root.with_extension("old")).unwrap();
    fs::create_dir(output_root).unwrap();
    mode(output_root, 0o700);
    assert_eq!(
        fixture.roots.remove_expired_files(&id),
        Err(admission::Error::Storage)
    );
}

#[test]
fn dispatch_records_the_verified_tree_or_the_preparation_failure() {
    use std::{
        io::{BufRead, BufReader, Read},
        os::unix::net::UnixListener,
    };
    for scenario in [
        "ok", "fetch", "storage", "changed", "invalid", "missing", "unbound",
    ] {
        let success = scenario == "ok";
        let n = Native::new(true);
        let policy = "a".repeat(64);
        let commit = "b".repeat(40);
        let (mut session, permit) = n.task_permit(Some(&policy));
        let id = permit.launch().run_id.as_str().to_owned();
        let repo = n._outer.path().join("task-repositories");
        let catalog = repo.join("checkouts");
        fs::create_dir_all(&catalog).unwrap();
        let selection = format!("{policy}\n{commit}\n");
        let filename = if scenario == "unbound" {
            "other"
        } else {
            "selection"
        };
        let manifest = format!(
            "version=1\ndirectories=['tree','tree/plays']\n[files.{filename}]\nsha256='{}'\n",
            hex::encode(Sha256::digest(&selection))
        );
        let digest = runtime::manifest_id(&manifest).unwrap();
        let tree = catalog.join(&digest);
        let cwd = tree.join("tree/plays");
        fs::create_dir_all(&cwd).unwrap();
        fs::write(tree.join(filename), selection).unwrap();
        fs::write(tree.join("runtime.toml"), manifest).unwrap();
        for path in [&repo, &catalog, &tree, &tree.join("tree"), &cwd] {
            mode(path, 0o755);
        }
        let policy_uids = runtime::Protection {
            preparation_uid: n.roots.runtimes.preparation_uid(),
            execution_uid: n.roots.runtimes.execution_uid(),
        };
        assert!(Catalog::open_checkouts(&catalog, policy_uids).is_err());
        mode(&repo, 0o750);
        if rustix::process::geteuid().is_root() {
            let owner = rustix::process::Uid::from_raw(65534);
            for path in [
                &repo,
                &catalog,
                &tree,
                &tree.join("tree"),
                &cwd,
                &tree.join(filename),
                &tree.join("runtime.toml"),
            ] {
                rustix::fs::chown(path, Some(owner), None).unwrap();
            }
        }
        if scenario == "missing" {
            fs::remove_dir_all(&catalog).unwrap();
            let prep = n
                .roots
                .prepare(permit, 31, &Registry::new(Safety::default()));
            let Some(Failure::Runtime(error)) = prep.failure else {
                panic!()
            };
            session.fail_before_start(prep.permit, error).unwrap();
            let record = session.record(&id).unwrap().unwrap();
            assert_eq!(
                record.repository_diagnostic.unwrap().stage,
                crate::repository::Stage::Verify
            );
            continue;
        }
        if scenario == "invalid" {
            fs::remove_file(tree.join("runtime.toml")).unwrap();
        }
        let listener = UnixListener::bind(repo.join("prepare.sock")).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(req["policy"], policy);
                assert_eq!(req["branch"], "main");
                let reply = if matches!(scenario,"ok"|"changed"|"invalid"|"unbound") {
                    writeln!(stream, "protect").unwrap();
                    let mut count = String::new();
                    BufReader::new(&stream).read_line(&mut count).unwrap();
                    assert_eq!(count, "0\n");
                    writeln!(stream, "pin {digest}").unwrap();
                    let mut ack = [0];
                    stream.read_exact(&mut ack).unwrap();
                    assert_eq!(&ack, b"+");
                    let reported=if scenario=="changed" {"c".repeat(40)} else {commit.clone()};
                    serde_json::json!({"Ok":{"manifest":digest,"commit":reported}})
                } else if scenario=="storage" {
                    serde_json::json!({"Err":{"detail":{"stage":"checkout_write","reason":"no_space","errno":"ENOSPC","storage":"checkout","retried":false,"cleanup":"no_eligible"}}})
                } else {
                    serde_json::json!({"Err":"fetch"})
                };
                writeln!(stream, "{reply}").unwrap();
            });
            let prep = n
                .roots
                .prepare(permit, 31, &Registry::new(Safety::default()));
            if success {
                assert!(prep.failure.is_none());
                assert_eq!(
                    std::path::Path::new(&prep.permit.launch().working_directory),
                    cwd
                );
                let protection = prep.permit.repository.as_ref().unwrap().protection.clone();
                assert_eq!(
                    protection.protected().unwrap(),
                    std::slice::from_ref(&digest)
                );
                let mut fake = Fake::default();
                fake.0.lock().unwrap().uid = Some(prep.profile.as_ref().unwrap().execution_uid());
                let registry = Registry::new(Safety::default());
                let mut bound = Bound {
                    inner: &mut fake,
                    profile: prep.profile.as_ref().unwrap(),
                    registry: &registry,
                };
                session
                    .start(
                        prep.permit,
                        &mut bound,
                        prep.writers.as_ref().unwrap().output(),
                    )
                    .unwrap();
                assert_eq!(
                    session.record(&id).unwrap().unwrap().repository_commit,
                    Some(commit.clone())
                );
                assert_eq!(
                    protection.protected().unwrap(),
                    std::slice::from_ref(&digest)
                );
                let holds = crate::admission::maintenance::repository_references(&n.db).unwrap();
                assert_eq!(holds.manifests, vec![digest.clone()]);
                assert_eq!(holds.policies, vec![policy.clone()]);
            } else {
                let Some(Failure::Runtime(error)) = prep.failure else {
                    panic!()
                };
                session.fail_before_start(prep.permit, error).unwrap();
                let record = session.record(&id).unwrap().unwrap();
                assert_eq!(record.start_state, "rejected");
                assert!(record.launch_failure.is_none());
                let diagnostic = record.repository_diagnostic.unwrap();
                match scenario {
                    "storage" => {
                        assert_eq!(record.repository_failure.as_deref(), Some("storage"));
                        assert_eq!(diagnostic.errno.unwrap().name(), "ENOSPC");
                        assert_eq!(diagnostic.stage.name(), "checkout_write");
                        assert_eq!(diagnostic.cleanup.unwrap().name(), "no_eligible");
                    }
                    "fetch" => assert_eq!(record.repository_failure.as_deref(), Some("fetch")),
                    _ => assert_eq!(diagnostic.stage.name(), "verify"),
                }
            }
        });
    }
}
