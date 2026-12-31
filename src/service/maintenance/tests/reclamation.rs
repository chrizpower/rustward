use super::*;
use crate::{
    controller::tests::{Fake, native::Native},
    service::{self, Service, lifecycle, verification},
};
use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};

const ROOT: &str = "RUSTWARD_TEST_RECLAMATION";
const SCENARIO: &str = "RUSTWARD_TEST_CLEANUP_CASE";
const STAGE: &str = "RUSTWARD_TEST_INTERRUPT_CLEANUP";
const DAY_MS: i64 = 86_400_000;
const LIMITS: Limits = Limits {
    active_runs: 1,
    log_bytes_per_run: 36,
    retained_log_bytes: 54,
};

fn claim(root: &Path, stage: &str) -> (String, usize) {
    let mut session = Session::open(root.join("state/state.db"), LIMITS).unwrap();
    session.set_paused(false).unwrap();
    let output = WorkRoot::open(root.join("state/output")).unwrap();
    let directory = output.checked_directory().unwrap();
    let mut removed = 0;
    let claim = session
        .claim_with_reclamation(
            &config::Credentials::default(),
            |id| {
                removed += 1;
                if stage == "authorized" {
                    std::process::exit(53);
                }
                if stage == "between_streams" && removed == 2 {
                    fs::remove_file(output.path().join(id.as_str()).join("stdout.log")).unwrap();
                    std::process::exit(53);
                }
                crate::capture::remove_output(directory, id).map_err(|_| Error::Storage)?;
                if stage == "removed" && removed == 2 {
                    std::process::exit(53);
                }
                Ok(())
            },
            |_| unreachable!(),
        )
        .unwrap();
    let Claim::Ready(permit) = claim else {
        panic!("The first queued run must fit");
    };
    (permit.launch().run_id.as_str().to_owned(), removed)
}

fn interrupt(root: &Path, stage: &str) -> ! {
    let path = root.join("state/state.db");
    match stage {
        "recovered_files" | "recovery_committed" => {
            let _owner = installation::lock(&path).unwrap();
            let config = config::load(root.join("rustward.toml")).unwrap();
            lifecycle::preflight(config.service(), true)
                .unwrap()
                .apply(&path)
                .unwrap();
        }
        "expiry_committed" | "expiry_removed" => {
            let owner = installation::lock(&path).unwrap();
            let safety = crate::safety::Safety::default().prepared(owner);
            let mut store = Store::open_for_owner(&path, safety).unwrap();
            let output = WorkRoot::open(root.join("state/output")).unwrap();
            let directory = output.checked_directory().unwrap();
            let mut count = 0;
            let cutoff = crate::admission::utc_ms().unwrap() - 30 * DAY_MS;
            store
                .expire(cutoff, |id| {
                    crate::capture::remove_output(directory, id).map_err(|_| Error::Storage)?;
                    count += 1;
                    if stage == "expiry_removed" && count == 2 {
                        std::process::exit(53);
                    }
                    Ok(())
                })
                .unwrap();
        }
        _ => {
            claim(root, stage);
        }
    }
    panic!("Cleanup did not stop at {stage}");
}

struct Case {
    fixture: Fixture,
    path: PathBuf,
    config: PathBuf,
    completed: [String; 3],
    queued: [String; 2],
}

impl Case {
    fn new() -> Self {
        Self::with_age(1)
    }

    fn with_age(days: i64) -> Self {
        let fixture = Fixture::new();
        let path = fixture.path("state/state.db");
        let config = fixture.path("rustward.toml");
        let completed = [days, days, 0].map(|age| fixture.completed(age).0);
        let mut store = Store::open(&path).unwrap();
        let queued = std::array::from_fn(|_| fixture.queue(&mut store).1);
        Self {
            fixture,
            path,
            config,
            completed,
            queued,
        }
    }

    fn crash(&self, stage: &str) {
        let hook = match stage {
            "expiry_committed" | "recovery_committed" => "committed",
            _ => stage,
        };
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "service::maintenance::tests::reclamation::interrupted_reclamation_blocks_backup_until_retry"])
            .env(ROOT, self.fixture.root.path())
            .env(SCENARIO, stage)
            .env(STAGE, hook)
            .spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(53), "{stage}");
                return;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("Cleanup did not reach {stage}");
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn output(&self, index: usize) -> PathBuf {
        self.fixture
            .path("state/output")
            .join(&self.completed[index])
    }

    fn check_output(&self, index: usize) {
        let output = self.output(index);
        assert_eq!(
            fs::read(output.join("stdout.log")).unwrap(),
            b"synthetic output\n"
        );
        assert_eq!(fs::read(output.join("stderr.log")).unwrap(), b"x");
    }

    fn check_state(&self, charge: Option<i64>) {
        let db = Connection::open(&self.path).unwrap();
        let mut query = db.prepare(
            "SELECT run_id,phase,log_bytes FROM runs LEFT JOIN launches USING(run_id) ORDER BY sequence"
        ).unwrap();
        let rows = query
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut expected = Vec::new();
        if charge.is_some() {
            for id in &self.completed[..2] {
                expected.push((id.clone(), "completed".to_owned(), charge));
            }
        }
        expected.push((self.completed[2].clone(), "completed".to_owned(), Some(18)));
        for id in &self.queued {
            expected.push((id.clone(), "queued".to_owned(), None));
        }
        assert_eq!(rows, expected);
        self.check_output(2);
    }

    fn check_interrupted(&self) {
        self.check_state(Some(18));
        assert!(!self.output(0).exists());
        assert!(!self.output(1).join("stdout.log").exists());
        assert_eq!(fs::read(self.output(1).join("stderr.log")).unwrap(), b"x");
        let target = self.fixture.path("after");
        let error = backup(&self.config, &target).unwrap_err();
        assert!(error.contains("retained output"), "{error}");
        assert!(!target.exists());
        let error = run(&["verify".as_ref(), self.config.as_os_str()]).unwrap_err();
        assert!(error.contains("retained output"), "{error}");
        self.check_state(Some(18));
    }

    fn open(&self, runtime: &Native, fake: &Fake) -> Result<Service<Fake>, String> {
        let uid = rustix::process::geteuid().as_raw();
        service::open(
            service::Options {
                config: self.config.clone(),
                name: "reclamation".into(),
                runtime_catalog: runtime.roots.runtimes.path().to_owned(),
                host_catalog: runtime.roots.hosts.path().to_owned(),
                work_directory: runtime.roots.work.path().to_owned(),
                runtime_id: runtime.id.clone(),
                preparation_uid: uid,
                web: None,
            },
            crate::runtime::Protection {
                preparation_uid: uid,
                execution_uid: uid + 1,
            },
            |_, settings| Ok(settings.execution.supervisor),
            |path, roots, limits, supervisor, safety| {
                fake.controller_for(path, roots, limits, safety, supervisor)
            },
        )
        .map(|(service, _)| service)
    }

    fn periodic(&self, service: &Service<Fake>) -> serde_json::Value {
        let _worker = verification::start(&self.path, service.safety.clone()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let report = verification::status(&self.path).unwrap();
            if !report["finished_ms"].is_null() {
                return report;
            }
            assert!(
                Instant::now() < deadline,
                "Verification did not finish. {report}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn prepare(&self) {
        let _owner = installation::lock(&self.path).unwrap();
        lifecycle::preflight(self.fixture.config.service(), true)
            .unwrap()
            .apply(&self.path)
            .unwrap();
        assert!(!maintenance::cleanup::pending(&self.path).unwrap());
    }
}

#[test]
fn interrupted_reclamation_blocks_backup_until_retry() {
    if let Some(root) = std::env::var_os(ROOT) {
        interrupt(Path::new(&root), &std::env::var(SCENARIO).unwrap());
    }
    let case = Case::new();
    backup(&case.config, &case.fixture.path("before")).unwrap();
    case.crash("between_streams");
    case.check_interrupted();

    let runtime = Native::new(true);
    let fake = Fake::default();
    for restart in 0..2 {
        let mut service = case.open(&runtime, &fake).unwrap();
        assert!(service.paused);
        if restart == 0 {
            let report = case.periodic(&service);
            assert_eq!(report["checked_runs"], 5);
            assert_eq!(report["requires_check"], false);
            assert!(report["error"].is_null());
            assert!(report["last_success_ms"].is_number());
        }
        assert!(!service.safety.failed());
        assert!(!service.step().unwrap());
        assert!(service.paused);
        assert!(fake.starts().is_empty());
        case.check_state(Some(0));
        assert!(!case.output(0).exists());
        assert!(!case.output(1).exists());
    }
    run(&["verify".as_ref(), case.config.as_os_str()]).unwrap();
    let target = case.fixture.path("after");
    backup(&case.config, &target).unwrap();
    restore(&target, &case.fixture.path("held")).unwrap();
    let (first, removed) = claim(case.fixture.root.path(), "retry");
    assert_eq!(first, case.queued[0]);
    assert_eq!(removed, 0);
}

#[test]
fn missing_output_without_authorization_still_blocks_restart() {
    let case = Case::new();
    fs::remove_dir_all(case.output(0)).unwrap();
    fs::remove_file(case.output(1).join("stdout.log")).unwrap();
    case.check_interrupted();

    let runtime = Native::new(true);
    let fake = Fake::default();
    let mut service = case.open(&runtime, &fake).unwrap();
    assert!(service.paused);
    let report = case.periodic(&service);
    assert_eq!(report["error"], "storage");
    assert_eq!(report["last_failure_stage"], "output");
    assert_eq!(report["requires_check"], true);
    assert!(service.safety.failed());
    assert!(service.step().is_err());
    drop(service);
    let Err(failure) = case.open(&runtime, &fake) else {
        panic!("Unexpected output loss must block startup");
    };
    assert!(failure.contains("OutputUnavailable"), "{failure}");
    assert!(fake.starts().is_empty());
    case.check_interrupted();
}

#[test]
fn direct_retry_reclaims_only_the_interrupted_batch() {
    let case = Case::new();
    case.crash("between_streams");
    case.check_interrupted();
    let (first, removed) = claim(case.fixture.root.path(), "retry");
    assert_eq!(first, case.queued[0]);
    assert_eq!(removed, 2);
    assert!(!case.output(1).exists());
    case.check_output(2);
    backup(&case.config, &case.fixture.path("after")).unwrap();
}

#[test]
fn committed_dispatch_keeps_its_reservation_and_requires_review() {
    let case = Case::new();
    case.crash("committed");
    assert!(maintenance::cleanup::pending(&case.path).unwrap());
    case.prepare();
    case.prepare();
    let mut session = Session::open(&case.path, LIMITS).unwrap();
    for id in &case.completed[..2] {
        assert_eq!(session.record(id).unwrap().unwrap().log_bytes, 0);
    }
    case.check_output(2);
    let launch = session.record(&case.queued[0]).unwrap().unwrap();
    assert_eq!(launch.log_bytes, LIMITS.log_bytes_per_run);
    assert!(launch.review_required);
    assert_eq!(
        session.run_state(&case.queued[1]).unwrap().unwrap().phase,
        RunPhase::Queued
    );
    assert!(matches!(
        session.claim_next().unwrap(),
        Claim::Blocked(Block::ReviewRequired)
    ));
}

#[test]
fn only_published_authorization_permits_removal() {
    let case = Case::new();
    case.crash("before_authorization");
    case.prepare();
    case.check_state(Some(18));
    case.check_output(0);
    case.check_output(1);

    for stage in ["authorized", "removed", "between_streams"] {
        let case = Case::new();
        case.crash(stage);
        case.check_state(Some(18));
        if stage == "authorized" {
            case.check_output(0);
            case.check_output(1);
        }
        case.crash("recovered_files");
        case.check_state(Some(18));
        assert!(!case.output(0).exists());
        assert!(!case.output(1).exists());
        case.crash("recovery_committed");
        case.check_state(Some(0));
        assert!(maintenance::cleanup::pending(&case.path).unwrap());
        case.prepare();
        case.check_state(Some(0));
        case.prepare();
        case.check_state(Some(0));
    }
}

#[test]
fn interrupted_expiry_preserves_history_until_the_expiry_commit() {
    for stage in ["expiry_removed", "expiry_committed"] {
        let case = Case::with_age(31);
        case.crash(stage);
        let committed = stage == "expiry_committed";
        case.check_state((!committed).then_some(18));
        case.prepare();
        case.check_state((!committed).then_some(0));
        case.prepare();
        case.check_state((!committed).then_some(0));
        run(&["verify".as_ref(), case.config.as_os_str()]).unwrap();
        backup(&case.config, &case.fixture.path("after")).unwrap();
    }
}
