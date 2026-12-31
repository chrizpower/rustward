use super::*;
use crate::{
    config::SupervisorKind::{self, Native, Systemd},
    controller::tests::{Fake, native::Native as Prepared},
};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;

const DIRECTIONS: [(SupervisorKind, SupervisorKind); 2] = [(Systemd, Native), (Native, Systemd)];
const TASKS: [&str; 3] = ["file", "ordinary", "pipe"];

fn publish(path: &Path, bytes: impl AsRef<[u8]>, mode: u32) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn program(root: &Path, host: &str) -> String {
    fs::create_dir_all(root.join("bin")).unwrap();
    for path in [root.to_owned(), root.join("bin")] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut manifest = format!("version=1\nhost='{host}'\ndirectories=['bin']\n");
    for name in ["task", "systemd-creds"] {
        publish(&root.join("bin").join(name), name, 0o755);
        manifest.push_str(&format!(
            "[files.'bin/{name}']\nsha256='{}'\nexecutable=true\n",
            hex::encode(Sha256::digest(name))
        ));
    }
    publish(&root.join("runtime.toml"), &manifest, 0o644);
    runtime::manifest_id(&manifest).unwrap()
}

struct Case {
    prepared: Prepared,
    root: PathBuf,
    runtime: String,
    python: String,
}

impl Case {
    fn new(owner: SupervisorKind) -> Self {
        let prepared = Prepared::new(true);
        let roots = &prepared.roots;
        let root = roots.work.path().parent().unwrap().to_owned();
        let selected = roots.runtimes.verify(&prepared.id).unwrap();
        let legacy = selected.host_id().unwrap();
        let host = if owner == Native {
            let source = "version=2\n[files]";
            let id = runtime::host::manifest_id(source).unwrap();
            publish(
                &roots.hosts.path().join(format!("{id}.toml")),
                source,
                0o644,
            );
            id
        } else {
            legacy.to_owned()
        };
        let staging = root.join("pending");
        let runtime = program(&staging, &host);
        let directory = roots.runtimes.path().join(&runtime);
        fs::rename(staging, &directory).unwrap();
        let catalog = root.join("python-environments/tools");
        let python = "a".repeat(64);
        let selection = program(&catalog.join(&python), &host);
        for path in [&catalog, catalog.parent().unwrap()] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        publish(&catalog.join(format!("ready-{python}")), selection, 0o644);
        publish(&catalog.join("active"), &python, 0o644);
        fs::create_dir(root.join("tasks")).unwrap();
        fs::create_dir(root.join("schedules")).unwrap();
        for task in TASKS {
            let executable = directory.join("bin/task");
            let fields = match task {
                "ordinary" => "executable='task'\npython_environment='tools'".into(),
                _ => format!(
                    "executable='{}'\ncredential.name='sample'\ncredential.delivery='{}'",
                    executable.display(),
                    if task == "pipe" { "stdin" } else { "file" }
                ),
            };
            fs::write(root.join(format!("tasks/{task}.toml")),format!(
                "label='{task}'\n{fields}\nworking_directory='{}'\narguments=[{{literal='{task}'}}]\ninputs=[]\n",
                directory.display()
            )).unwrap();
        }
        Self {
            prepared,
            root,
            runtime,
            python,
        }
    }

    fn database(&self) -> Connection {
        Connection::open(self.root.join("state/state.db")).unwrap()
    }

    fn service(&self, owner: SupervisorKind, fake: &Fake) -> Result<Service<Fake>, String> {
        self.service_with_web(owner, fake, None)
    }

    fn service_with_web(
        &self,
        owner: SupervisorKind,
        fake: &Fake,
        web: Option<web::Options>,
    ) -> Result<Service<Fake>, String> {
        let config = self.root.join("rustward.toml");
        fs::write(
            &config,
            format!(
                "version=2\n[execution]\nsupervisor='{}'\n[storage]\nstate_directory='state'\n",
                owner.name()
            ),
        )
        .unwrap();
        self.open_with_config(owner, fake, web, config)
    }

    fn open_with_config(
        &self,
        owner: SupervisorKind,
        fake: &Fake,
        web: Option<web::Options>,
        config: PathBuf,
    ) -> Result<Service<Fake>, String> {
        let uid = geteuid().as_raw();
        let options = Options {
            config,
            name: "switch".into(),
            runtime_catalog: self.root.join("runtimes"),
            host_catalog: self.root.join("hosts"),
            work_directory: self.root.join("work"),
            runtime_id: self.runtime.clone(),
            preparation_uid: uid,
            web,
        };
        let protection = runtime::Protection {
            preparation_uid: uid,
            execution_uid: uid + 1,
        };
        open(
            options,
            protection,
            |_, settings| Ok(settings.execution.supervisor),
            |path, roots, limits, selected, safety| {
                assert_eq!(selected, owner);
                fake.controller_for(path, roots, limits, safety, selected)
            },
        )
        .map(|(service, _)| service)
    }

    fn install_launcher(&self) {
        let roots = &self.prepared.roots;
        let runtime = roots.runtimes.verify(&self.prepared.id).unwrap();
        let host = runtime.host_id().unwrap();
        fs::copy(
            roots.hosts.path().join(format!("{host}.toml")),
            roots.hosts.path().join("systemd.toml"),
        )
        .unwrap();
    }
}

fn manual(service: &mut Service<Fake>, task: &str) -> (String, String) {
    let key = ok(service.request(Request::IssueKey))["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = ok(service.request(Request::Submit {
        key: key.clone(),
        task_id: task.into(),
        inputs: BTreeMap::new(),
    }))["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    (key, id)
}

fn history(service: &mut Service<Fake>, schedule: &str) -> Value {
    ok(service.request(Request::ScheduleHistory {
        schedule_id: schedule.into(),
        after_due_ms: None,
        after_gap_id: None,
    }))
}

fn wait(service: &mut Service<Fake>, id: &str, phase: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        service.step().unwrap();
        let state = ok(service.request(Request::Status { run_id: id.into() }));
        if state["phase"] == phase {
            return state;
        }
        assert!(
            state["phase"] != "Completed" && Instant::now() < deadline,
            "expected {phase}, got {state}"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn rows(db: &Connection) -> Vec<Vec<rusqlite::types::Value>> {
    let mut statement = db.prepare("SELECT * FROM runs ORDER BY sequence").unwrap();
    let columns = statement.column_count();
    statement
        .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn switch_preserves_history_fifo_and_scheduled_occurrences() {
    for (before, after) in DIRECTIONS {
        let case = Case::new(before);
        let first = Fake::default();
        let mut service = case.service(before, &first).unwrap();
        let (_, completed) = manual(&mut service, "ordinary");
        ok(service.request(Request::Resume));
        wait(&mut service, &completed, "Running");
        first.finish(&completed);
        assert_eq!(
            wait(&mut service, &completed, "Completed")["result"],
            "Success"
        );
        let original = service.controller.record(&completed).unwrap().unwrap();
        assert_eq!(original.supervisor, before);
        ok(service.request(Request::Pause));
        for schedule in TASKS.into_iter().chain(["paused"]) {
            let task = if schedule == "paused" {
                "ordinary"
            } else {
                schedule
            };
            fs::write(
                case.root.join(format!("schedules/{schedule}.toml")),
                format!("task='{task}'\ncron='* * * * *'\n"),
            )
            .unwrap();
        }
        ok(service.request(Request::Reload));
        ok(service.request(Request::SchedulePause {
            schedule_id: Some("paused".into()),
        }));
        let manual_runs = TASKS.map(|task| manual(&mut service, task));
        let minute = history(&mut service, "file")["checkpoint_ms"]
            .as_i64()
            .unwrap();
        service
            .evaluate_schedules_at(minute + 60_000, Instant::now())
            .unwrap();
        let scheduled = TASKS.map(|task| {
            history(&mut service, task)["occurrences"][0]["run_id"]
                .as_str()
                .unwrap()
                .to_owned()
        });
        assert_eq!(
            history(&mut service, "paused")["occurrences"][0]["decision"],
            "paused"
        );
        ok(service.request(Request::SchedulePause { schedule_id: None }));
        let db = case.database();
        let saved = rows(&db);
        assert_eq!(saved.len(), 7);
        let schedules = TASKS
            .into_iter()
            .chain(["paused"])
            .map(|id| (id, history(&mut service, id)))
            .collect::<Vec<_>>();
        ok(service.request(Request::Shutdown));
        assert!(service.step().unwrap());
        drop(service);
        assert_eq!(first.starts().len(), 1);
        if after == Systemd {
            case.install_launcher()
        }
        let second = Fake::default();
        let mut service = case.service(after, &second).unwrap();
        assert!(service.paused);
        assert_eq!(rows(&db), saved);
        assert_eq!(
            service.controller.record(&completed).unwrap().unwrap(),
            original
        );
        for (id, saved) in schedules {
            let current = history(&mut service, id);
            for field in [
                "paused",
                "active",
                "global_paused",
                "occurrences",
                "checkpoint_ms",
            ] {
                assert_eq!(current[field], saved[field]);
            }
        }
        ok(service.request(Request::ScheduleResume { schedule_id: None }));
        let expected = manual_runs
            .iter()
            .map(|(_, id)| id)
            .chain(scheduled.iter())
            .collect::<Vec<_>>();
        for id in &expected {
            assert!(service.controller.record(id).unwrap().is_none());
        }
        for ((key, id), task) in manual_runs.iter().zip(TASKS) {
            let retry = ok(service.request(Request::Submit {
                key: key.clone(),
                task_id: task.into(),
                inputs: BTreeMap::new(),
            }));
            assert_eq!(retry["run_id"], *id);
            assert_eq!(retry["status"], "already_admitted");
        }
        ok(service.request(Request::Resume));
        for (index, id) in expected.iter().enumerate() {
            wait(&mut service, id, "Running");
            let starts = second.starts();
            assert_eq!(starts.len(), index + 1);
            let (launch, profile, pipe) = &starts[index];
            let task = TASKS[index % TASKS.len()];
            assert_eq!(launch.run_id.as_str(), id.as_str());
            assert_eq!(launch.arguments, [task]);
            assert_eq!(*pipe, task == "pipe");
            assert_eq!(
                launch.credential_file.as_ref().map(|c| c.name()),
                (task == "file").then_some("sample")
            );
            assert_eq!(profile.launcher().is_empty(), after == Native);
            assert_eq!(
                Path::new(profile.runtime_directory()),
                case.root.join("runtimes").join(&case.runtime)
            );
            let record = service.controller.record(id).unwrap().unwrap();
            assert_eq!(record.supervisor, after);
            assert_eq!(
                record.python_environment_version.as_ref(),
                (task == "ordinary").then_some(&case.python)
            );
            second.finish(id);
            assert_eq!(wait(&mut service, id, "Completed")["result"], "Success");
        }
        assert_eq!(second.starts().len(), 6);
        assert_eq!(rows(&db).len(), 7);
        ok(service.request(Request::Pause));
        let restart = minute + 240_000;
        service
            .store
            .activate_schedules(&service.config, restart)
            .unwrap();
        assert_eq!(rows(&db).len(), 7);
        for id in TASKS {
            let schedule = history(&mut service, id);
            let gap = schedule["gaps"].as_array().unwrap().last().unwrap();
            assert_eq!(gap["reason"], "activation");
            assert_eq!(gap["missed_count"], 3);
        }
        service
            .store
            .evaluate_schedules(&service.config, &case.runtime, restart + 60_000, false)
            .unwrap();
        assert_eq!(rows(&db).len(), 10);
        for id in TASKS {
            let schedule = history(&mut service, id);
            assert_eq!(schedule["occurrences"][1]["decision"], "admitted");
            assert_eq!(schedule["occurrences"][1]["due_ms"], restart + 60_000);
        }
        assert_eq!(
            history(&mut service, "paused")["occurrences"][1]["decision"],
            "paused"
        );
    }
}

#[test]
fn switch_refuses_unfinished_work_before_mutation_and_allows_original_recovery() {
    for (before, after) in DIRECTIONS {
        let case = Case::new(before);
        let first = Fake::default();
        let mut service = case.service(before, &first).unwrap();
        let (_, id) = manual(&mut service, "ordinary");
        let (_, queued) = manual(&mut service, "pipe");
        ok(service.request(Request::Resume));
        wait(&mut service, &id, "Running");
        drop(service);
        let db = case.database();
        let version = || {
            db.pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let initial = version();
        let other = Fake::default();
        let error = case.service(after, &other).err().unwrap();
        assert!(
            error.contains(&format!("Restart with supervisor {}", before.name())),
            "{error}"
        );
        assert_eq!(version(), initial);
        assert!(other.starts().is_empty());
        first.finish(&id);
        let mut service = case.service(before, &first).unwrap();
        assert!(service.paused);
        ok(service.request(Request::Resume));
        assert_eq!(
            wait(&mut service, &id, "Completed")["result"],
            "Interruption"
        );
        assert_eq!(service.block, Some(Block::ReviewRequired));
        assert_eq!(first.starts().len(), 1);
        drop(service);
        if after == Systemd {
            case.install_launcher()
        }
        let mut service = case.service(after, &other).unwrap();
        assert!(service.paused);
        ok(service.request(Request::Resume));
        service.step().unwrap();
        assert_eq!(service.block, Some(Block::ReviewRequired));
        assert_eq!(
            ok(service.request(Request::Status { run_id: queued }))["phase"],
            "Queued"
        );
        assert!(other.starts().is_empty());
    }
}

#[test]
fn switch_recovers_an_uncommitted_dispatch_before_checking_ownership() {
    const CHILD: &str = "RUSTWARD_TEST_UNCOMMITTED_DISPATCH";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "PRAGMA cache_size=2;
             BEGIN IMMEDIATE;
             UPDATE runs SET phase='launching',dispatched=1;
             INSERT INTO launches(run_id,start_state,log_bytes,supervisor)
             SELECT run_id,'intent',0,'systemd' FROM runs;
             CREATE TABLE pressure AS SELECT zeroblob(1048576) AS payload;",
        )
        .unwrap();
        std::process::exit(23);
    }
    let case = Case::new(Systemd);
    let mut service = case.service(Systemd, &Fake::default()).unwrap();
    let (_, id) = manual(&mut service, "pipe");
    drop(service);
    let database = case.root.join("state/state.db");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "service::tests::switch::switch_recovers_an_uncommitted_dispatch_before_checking_ownership"])
        .env(CHILD, &database)
        .status()
        .unwrap();
    assert_eq!(child.code(), Some(23));
    let read_only =
        Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let error = read_only
        .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
        .unwrap_err();
    assert_eq!(
        error.sqlite_error().unwrap().extended_code.get(),
        rusqlite::ffi::SQLITE_READONLY_ROLLBACK
    );
    drop(read_only);
    let mut service = case.service(Native, &Fake::default()).unwrap();
    assert!(service.controller.record(&id).unwrap().is_none());
    assert_eq!(
        ok(service.request(Request::Status { run_id: id }))["phase"],
        "Queued"
    );
}

#[test]
fn restore_of_queued_pipe_cannot_repeat_delivery_after_switch() {
    let case = Case::new(Systemd);
    let mut service = case.service(Systemd, &Fake::default()).unwrap();
    let (_, id) = manual(&mut service, "pipe");
    ok(service.request(Request::Shutdown));
    assert!(service.step().unwrap());
    drop(service);
    let backup = case.root.join("work/backup");
    let restored = case.root.join("work/restored");
    let config = case.root.join("rustward.toml");
    let command = |args: &[&std::ffi::OsStr]| state_command(args.iter().map(OsString::from));
    command(&["backup".as_ref(), config.as_os_str(), backup.as_os_str()]).unwrap();
    let second = Fake::default();
    let mut service = case.service(Native, &second).unwrap();
    ok(service.request(Request::Resume));
    wait(&mut service, &id, "Running");
    assert!(second.starts()[0].2);
    second.finish(&id);
    assert_eq!(wait(&mut service, &id, "Completed")["result"], "Success");
    drop(service);
    command(&["restore".as_ref(), backup.as_os_str(), restored.as_os_str()]).unwrap();
    let decide = |decision: &str| {
        command(&[
            "decide".as_ref(),
            restored.as_os_str(),
            id.as_ref(),
            decision.as_ref(),
            "Reviewed".as_ref(),
        ])
    };
    let release = || command(&["release".as_ref(), restored.as_os_str()]);
    assert!(decide("keep").unwrap_err().contains("One-time delivery"));
    assert!(release().unwrap_err().contains("state reviews"));
    decide("cancel").unwrap();
    release().unwrap();
    assert!(
        decide("keep")
            .unwrap_err()
            .contains("not awaiting restore review")
    );
    let mut session =
        crate::dispatch::Session::open(restored.join("state.db"), Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    assert!(matches!(
        session.claim_next().unwrap(),
        crate::dispatch::Claim::Blocked(Block::Empty)
    ));
}

mod lifecycle;
mod recovery;
mod reload;
mod shared_credentials;
