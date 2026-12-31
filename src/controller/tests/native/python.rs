use super::*;
use std::{
    io::{BufRead, BufReader, Read},
    os::unix::net::UnixListener,
};

fn repository(root: &Path, policy: &str) -> (UnixListener, Vec<(String, String, PathBuf)>) {
    let repo = root.join("task-repositories");
    let catalog = repo.join("checkouts");
    fs::create_dir_all(&catalog).unwrap();
    mode(&repo, 0o750);
    mode(&catalog, 0o755);
    let mut paths = vec![repo.clone(), catalog.clone()];
    let mut checkouts = Vec::new();
    for digit in ["a", "b", "c", "d"] {
        let commit = digit.repeat(40);
        let selection = format!("{policy}\n{commit}\n");
        let manifest = format!(
            "version=1\ndirectories=['tree']\n[files.selection]\nsha256='{}'\n",
            hex::encode(Sha256::digest(&selection))
        );
        let id = runtime::manifest_id(&manifest).unwrap();
        let version = catalog.join(&id);
        let tree = version.join("tree");
        fs::create_dir_all(&tree).unwrap();
        for path in [&version, &tree] {
            mode(path, 0o755);
        }
        fs::write(version.join("selection"), selection).unwrap();
        fs::write(version.join("runtime.toml"), manifest).unwrap();
        paths.extend([
            version.join("selection"),
            version.join("runtime.toml"),
            version,
            tree.clone(),
        ]);
        checkouts.push((commit, id, tree));
    }
    if rustix::process::geteuid().is_root() {
        let owner = rustix::process::Uid::from_raw(65534);
        for path in paths {
            rustix::fs::chown(path, Some(owner), None).unwrap();
        }
    }
    (
        UnixListener::bind(repo.join("prepare.sock")).unwrap(),
        checkouts,
    )
}

#[test]
fn dispatch_pins_the_shared_environment_across_activation_and_restart() {
    let native = Native::new(true);
    let root = native._outer.path();
    let catalog = root.join("python-environments/shared-tools");
    fs::create_dir_all(&catalog).unwrap();
    mode(catalog.parent().unwrap(), 0o755);
    mode(&catalog, 0o755);
    let base = native.roots.runtimes.verify(&native.id).unwrap();
    let host = base.host_id().unwrap();
    let first = "1".repeat(64);
    let second = "2".repeat(64);
    for version in [&first, &second] {
        let path = catalog.join(version);
        fs::create_dir_all(path.join("bin")).unwrap();
        let program = path.join("bin/shared-tool");
        fs::write(&program, version).unwrap();
        mode(&path, 0o755);
        mode(&path.join("bin"), 0o755);
        mode(&program, 0o755);
        let manifest = format!(
            "version=1\nhost='{host}'\ndirectories=['bin']\n[files.'bin/shared-tool']\nsha256='{}'\nexecutable=true\n",
            hex::encode(Sha256::digest(version))
        );
        fs::write(path.join("runtime.toml"), &manifest).unwrap();
        mode(&path.join("runtime.toml"), 0o644);
        let ready = catalog.join(format!("ready-{version}"));
        fs::write(&ready, runtime::manifest_id(&manifest).unwrap()).unwrap();
        mode(&ready, 0o644);
    }
    let activate = |version: &str| {
        let pending = catalog.join("pending");
        fs::write(&pending, version).unwrap();
        mode(&pending, 0o644);
        fs::rename(pending, catalog.join("active")).unwrap();
    };

    let policy = "e".repeat(64);
    let (listener, checkouts) = repository(root, &policy);
    let replies = checkouts.clone();
    let expected_policy = policy.clone();
    let server = std::thread::spawn(move || {
        for (commit, manifest, _) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["policy"], expected_policy);
            assert_eq!(request["branch"], "main");
            writeln!(stream, "pin {manifest}").unwrap();
            let mut ack = [0];
            stream.read_exact(&mut ack).unwrap();
            assert_eq!(&ack, b"+");
            let reply = serde_json::json!({"Ok":{"manifest":manifest,"commit":commit}});
            writeln!(stream, "{reply}").unwrap();
        }
    });

    fs::create_dir(root.join("tasks")).unwrap();
    fs::create_dir(root.join("schedules")).unwrap();
    let config_path = root.join("rustward.toml");
    fs::write(
        &config_path,
        format!(
            "version=2\n[storage]\nstate_directory='state'\n[repository_sources]\nops='{policy}'\n"
        ),
    )
    .unwrap();
    for task in ["first", "second"] {
        fs::write(root.join(format!("tasks/{task}.toml")), format!(
            "label='{task}'\nexecutable='shared-tool'\npython_environment='shared-tools'\narguments=[{{literal='{task} task'}}]\ninputs=[]\n[repository]\nsource='ops'\nbranch='main'\n",
        )).unwrap();
    }
    let config = crate::config::load(&config_path).unwrap();
    let mut store = Store::open(&native.db).unwrap();
    let mut admit = |task| {
        let key = store.issue_key().unwrap();
        let Admission::Admitted { run_id } = store
            .admit(&key, &config, task, &BTreeMap::new(), &native.id)
            .unwrap()
        else {
            panic!()
        };
        run_id
    };
    let checks = [
        admit("first"),
        admit("second"),
        admit("first"),
        admit("second"),
    ];

    let fake = Fake::default();
    fake.0.lock().unwrap().uid = Some(native.roots.runtimes.execution_uid());
    let open = || {
        let safety = Safety::default();
        let session =
            Session::open_with_safety(&native.db, Limits::default(), safety.clone()).unwrap();
        let mut controller = Controller::from_parts(
            session,
            fake.clone(),
            Arc::new(native.roots.clone()),
            safety,
        )
        .unwrap();
        controller.set_paused(false).unwrap();
        controller
    };
    let check = |controller: &mut Controller<Fake>, index: usize, version: &str| {
        let id = &checks[index];
        assert_eq!(
            controller
                .record(id)
                .unwrap()
                .unwrap()
                .python_environment_version
                .as_deref(),
            Some(version)
        );
        until(|| {
            controller.tick(Instant::now()).unwrap();
            fake.0.lock().unwrap().launches.len() > index
        });
        let (commit, _, tree) = &checkouts[index];
        assert_eq!(
            controller
                .record(id)
                .unwrap()
                .unwrap()
                .repository_commit
                .as_ref(),
            Some(commit)
        );
        let state = fake.0.lock().unwrap();
        assert_eq!(Path::new(&state.launches[index].working_directory), tree);
        let path = catalog.join(version);
        assert_eq!(
            Path::new(&state.launches[index].executable),
            path.join("bin/shared-tool")
        );
        assert_eq!(
            state.launches[index].arguments,
            [if index.is_multiple_of(2) {
                "first task"
            } else {
                "second task"
            }]
        );
        assert_eq!(
            state.profiles[index].environment()["VIRTUAL_ENV"],
            path.to_str().unwrap()
        );
    };
    let finish = |controller: &mut Controller<Fake>, index: usize| {
        let id = &checks[index];
        fake.0
            .lock()
            .unwrap()
            .observations
            .insert(id.clone(), known(true));
        completed(controller, id);
        assert_eq!(
            controller.run_state(id).unwrap().unwrap().result,
            Some(RunResult::Success)
        );
    };

    activate(&first);
    let mut controller = open();
    assert!(matches!(
        controller.start_next().unwrap(),
        Start::Preparing(_)
    ));
    check(&mut controller, 0, &first);
    finish(&mut controller, 0);

    assert!(matches!(
        controller.start_next().unwrap(),
        Start::Preparing(_)
    ));
    activate(&second);
    check(&mut controller, 1, &first);
    finish(&mut controller, 1);
    drop(controller);

    let mut restarted = open();
    assert_eq!(
        restarted
            .record(&checks[1])
            .unwrap()
            .unwrap()
            .python_environment_version,
        Some(first.clone())
    );
    assert!(matches!(
        restarted.start_next().unwrap(),
        Start::Preparing(_)
    ));
    check(&mut restarted, 2, &second);
    finish(&mut restarted, 2);
    activate(&first);
    assert!(matches!(
        restarted.start_next().unwrap(),
        Start::Preparing(_)
    ));
    check(&mut restarted, 3, &first);
    finish(&mut restarted, 3);
    server.join().unwrap();
}
