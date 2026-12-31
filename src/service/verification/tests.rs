use super::*;
use crate::{
    admission::{Store, schema},
    controller::tests::{Fixture, started},
    dispatch::Limits,
    installation,
};
use std::os::unix::fs::{DirBuilderExt, symlink};

fn until(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(1));
    }
}

fn safety(path: &Path) -> Safety {
    Safety::default().prepared(installation::lock(path).unwrap())
}

#[test]
fn durable_results_schedule_the_next_check_and_preserve_failures() {
    let mut f = Fixture::new();
    let (_, id) = f.admit();
    let path = &f.path;
    let root = path.parent().unwrap();
    let mut store = Store::open(path).unwrap();
    store.cancel_queued(&id).unwrap();
    assert!(status(path).unwrap()["started_ms"].is_null());
    assert!(!root.join(REPORT).exists());
    let mut report = Report::default();
    let stop = Arc::default();
    let gate = safety(path);
    report.run(path, &gate, &stop).unwrap();
    let first = status(path).unwrap();
    assert!(first["last_success_ms"].is_number(), "{first}");
    assert_eq!(first["checked_runs"], 1);
    assert_eq!(first["stage"], "output");
    assert_eq!(first["error"], serde_json::Value::Null);
    assert!(!root.join(SNAPSHOT).exists());
    let end = report.finished_ms.unwrap();
    assert_eq!(report.delay(end, INTERVAL), INTERVAL);
    assert_eq!(report.delay(end - 1, INTERVAL), Duration::ZERO);
    assert_eq!(
        report.delay(end + 86_399_999, INTERVAL),
        Duration::from_millis(1)
    );
    assert_eq!(report.delay(end + 86_400_000, INTERVAL), Duration::ZERO);

    let db = schema::writer(path).unwrap();
    db.execute_batch("BEGIN EXCLUSIVE").unwrap();
    report.run(path, &gate, &stop).unwrap();
    assert_eq!(report.error, Some(Failure::Busy));
    assert_eq!(report.delay(report.finished_ms.unwrap(), INTERVAL), RETRY);
    db.execute_batch("ROLLBACK").unwrap();
    assert!(!gate.failed());

    let args: String = db
        .query_row("SELECT arguments FROM runs", [], |r| r.get(0))
        .unwrap();
    db.execute("UPDATE runs SET arguments='{}'", []).unwrap();
    report.run(path, &gate, &stop).unwrap();
    assert!(gate.failed());
    assert!(requires_check(path).unwrap());
    let failed = status(path).unwrap();
    assert_eq!(failed["last_failure_stage"], "records");
    assert_eq!(failed["last_success_ms"], first["last_success_ms"]);
    assert!(failed["last_failure_ms"].is_number());
    db.execute("UPDATE runs SET arguments=?1", [args]).unwrap();
    drop(gate);
    let worker = start(path, safety(path)).unwrap();
    until(|| !requires_check(path).unwrap());
    let recovered = status(path).unwrap();
    assert_eq!(recovered["last_failure_ms"], failed["last_failure_ms"]);
    assert_eq!(recovered["finished_ms"], recovered["last_success_ms"]);
    assert!(matches!(installation::lock(path), Err(Error::OwnerBusy)));
    drop(worker);
    installation::lock(path).unwrap();
}

#[test]
fn restart_retries_interrupted_work_and_rejects_unsafe_files() {
    const CHILD: &str = "RUSTWARD_TEST_VERIFY_INTERRUPTION";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = Path::new(&path);
        let mut report = Report {
            started_ms: Some(utc_ms().unwrap()),
            ..Report::default()
        };
        scan::verify(path, &safety(path), &Arc::default(), |stage, _| {
            report.stage = Some(stage);
            report.save(path.parent().unwrap())?;
            if stage == Stage::Records {
                std::process::exit(64);
            }
            Ok(())
        })
        .unwrap();
        panic!("The check did not reach the records");
    }
    let f = Fixture::new();
    let path = &f.path;
    let root = path.parent().unwrap();
    let mut report = Report::default();
    let stop = Arc::new(AtomicBool::new(true));
    let gate = safety(path);
    report.run(path, &gate, &stop).unwrap();
    assert_eq!(report.error, Some(Failure::Interrupted));
    assert!(report.last_success_ms.is_none());
    assert_eq!(report.delay(utc_ms().unwrap(), INTERVAL), Duration::ZERO);
    drop(gate);
    let before = fs::read(path).unwrap();
    let exit = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "service::verification::tests::restart_retries_interrupted_work_and_rejects_unsafe_files",
        ])
        .env(CHILD, path)
        .status()
        .unwrap();
    assert_eq!(exit.code(), Some(64));
    assert_eq!(fs::read(path).unwrap(), before);
    let report = Report::read(path).unwrap();
    assert_eq!(report.stage, Some(Stage::Records));
    assert!(report.finished_ms.is_none());
    assert!(root.join(SNAPSHOT).exists());
    let gate = safety(path);
    for name in [PENDING, JOURNAL] {
        create(&root.join(name)).unwrap();
    }
    let worker = start(path, gate.clone()).unwrap();
    until(|| status(path).unwrap()["last_success_ms"].is_number());
    drop(worker);
    assert!(!gate.failed());
    for name in [PENDING, JOURNAL, SNAPSHOT] {
        assert!(!root.join(name).exists());
    }
    symlink(path, root.join(SNAPSHOT)).unwrap();
    let worker = start(path, gate.clone()).unwrap();
    until(|| gate.failed());
    drop(worker);
    assert!(root.join(SNAPSHOT).is_symlink());
    assert!(Store::open(path).is_ok());
    fs::remove_file(root.join(REPORT)).unwrap();
    symlink(path, root.join(REPORT)).unwrap();
    assert!(status(path).is_err());
    fs::remove_file(root.join(REPORT)).unwrap();
    create(&root.join(REPORT)).unwrap().set_len(4097).unwrap();
    assert!(requires_check(path).is_err());
}

#[test]
fn retention_can_commit_between_snapshot_and_output_check() {
    for action in ["expire", "reclaim", "busy", "missing", "present"] {
        let mut f = Fixture::new();
        let (_, id) = f.admit();
        let path = &f.path;
        let db = schema::writer(path).unwrap();
        db.execute_batch(
            "UPDATE runs SET dispatched=1,phase='completed',result='success',completed_at=1;
            INSERT INTO launches(run_id,start_state,cleanup_confirmed,log_bytes)
            SELECT run_id,'accepted',1,17 FROM runs;",
        )
        .unwrap();
        let output = path.with_file_name("output");
        let dir = output.join(&id);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        create(&dir.join("stdout.log"))
            .unwrap()
            .set_len(17)
            .unwrap();
        let gate = safety(path);
        let result = scan::verify(path, &gate, &Arc::default(), |stage, _| {
            if stage == Stage::Output && action != "present" {
                let root = File::open(&output)?;
                if action == "expire" {
                    let mut store = Store::open(path).unwrap();
                    assert_eq!(
                        store
                            .expire(2, |run| crate::capture::remove_output(&root, run)
                                .map_err(|_| Error::Storage))
                            .unwrap(),
                        1
                    );
                } else {
                    if action == "busy" {
                        db.execute_batch("BEGIN IMMEDIATE").unwrap();
                    }
                    crate::capture::remove_output(
                        &root,
                        &crate::supervision::RunId::new(&id).unwrap(),
                    )?;
                    if action == "reclaim" {
                        db.execute("UPDATE launches SET log_bytes=0", []).unwrap();
                    }
                }
            }
            Ok(())
        });
        let expected = match action {
            "busy" => Err(Failure::Busy),
            "missing" => Err(Failure::Storage),
            _ => Ok(()),
        };
        assert_eq!(result, expected, "{action}");
    }
}

#[test]
fn changed_history_stops_active_work_without_another_database_write() {
    let mut f = Fixture::new();
    let (_, old) = f.admit();
    Store::open(&f.path).unwrap().cancel_queued(&old).unwrap();
    let (_, active) = f.admit();
    f.safety = safety(&f.path);
    let mut controller = f.controller(Limits::default());
    controller.set_paused(false).unwrap();
    controller.start_next().unwrap();
    started(&mut controller, &f);
    let writer = schema::writer(&f.path).unwrap();
    writer
        .execute(
            "UPDATE admissions SET fingerprint=zeroblob(32) WHERE run_id=?1",
            [old],
        )
        .unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let begin = Instant::now();
    let worker = start(&f.path, f.safety.clone()).unwrap();
    until(|| f.stopped(&active));
    eprintln!(
        "verification start to emergency stop call {:?}",
        begin.elapsed()
    );
    assert!(controller.failed());
    assert!(controller.local_cleanup_pending());
    drop(worker);
    assert!(requires_check(&f.path).unwrap());
    assert_eq!(status(&f.path).unwrap()["last_failure_stage"], "records");
    f.ended(&active);
    until(|| !controller.local_cleanup_pending());
}

fn seed(f: &mut Fixture, count: u32) {
    let (_, id) = f.admit();
    Store::open(&f.path).unwrap().cancel_queued(&id).unwrap();
    let db = schema::writer(&f.path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    db.execute(
        "WITH RECURSIVE copies(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM copies WHERE i+1<?1)
         INSERT INTO runs(run_id,task_id,task_label,task_revision,config_revision,
            submitted_inputs,arguments,runtime_id,phase,result,admitted_at,completed_at)
         SELECT printf('%064x',i),task_id,task_label,task_revision,config_revision,
            submitted_inputs,arguments,runtime_id,phase,result,admitted_at,completed_at
            FROM copies CROSS JOIN runs WHERE run_id=?2",
        rusqlite::params![count, id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO admissions(request_key,fingerprint,run_id)
         SELECT printf('01%0192x',sequence),fingerprint,runs.run_id FROM runs
         CROSS JOIN admissions WHERE admissions.run_id=?1 AND runs.run_id!=?1",
        [id],
    )
    .unwrap();
    db.execute_batch("COMMIT").unwrap();
}

#[test]
fn service_can_admit_while_the_worker_checks_history() {
    use crate::service::{Request, Service};
    let count = std::env::var("RUSTWARD_VERIFICATION_RUNS")
        .map(|value| value.parse::<u32>().unwrap())
        .unwrap_or(512);
    let mut f = Fixture::new();
    seed(&mut f, count);
    let path = &f.path;
    f.safety = safety(path);
    let config = crate::config::load("examples/rustward.toml").unwrap();
    let mut service = Service::new(
        config,
        "runtime-1".into(),
        Store::open_with_safety(path, f.safety.clone()).unwrap(),
        f.controller(Limits::default()),
        f.safety.clone(),
    )
    .unwrap();
    let bytes = path.metadata().unwrap().len();
    let begin = Instant::now();
    let worker = start(path, f.safety.clone()).unwrap();
    if bytes > scan::MAX_BYTES {
        until(|| Report::read(path).unwrap().finished_ms.is_some());
        drop(worker);
        let report = Report::read(path).unwrap();
        assert_eq!(report.error, Some(Failure::Capacity));
        assert!(report.last_success_ms.is_none());
        assert!(!path.with_file_name(SNAPSHOT).exists());
        assert!(service.handle(Request::IssueKey).is_ok());
        eprintln!(
            "history={count} db_bytes={bytes} deferred={:?}",
            begin.elapsed()
        );
        return;
    }
    until(|| {
        let report = Report::read(path).unwrap();
        assert_eq!(report.error, None);
        matches!(report.stage, Some(Stage::Records | Stage::Output))
    });
    let ready = begin.elapsed();
    let scratch = path
        .with_file_name(SNAPSHOT)
        .metadata()
        .map(|m| m.len())
        .unwrap_or(0);
    let mut latency = Vec::new();
    let mut concurrent = 0;
    for _ in 0..50 {
        let key = service.handle(Request::IssueKey).unwrap()["key"]
            .as_str()
            .unwrap()
            .to_owned();
        let submit = Request::Submit {
            key,
            task_id: "synthetic-report".into(),
            inputs: std::collections::BTreeMap::from([("name".to_owned(), "sample".into())]),
        };
        let start = Instant::now();
        let response = service.handle(submit).unwrap();
        latency.push(start.elapsed());
        assert_eq!(response["status"], "admitted");
        if Report::read(path).unwrap().finished_ms.is_none() {
            concurrent += 1;
        }
    }
    until(|| Report::read(path).unwrap().finished_ms.is_some());
    drop(worker);
    let report = Report::read(path).unwrap();
    assert_eq!(report.error, None);
    assert_eq!(report.checked_runs, u64::from(count));
    assert!(!f.safety.failed());
    assert!(!path.with_file_name(SNAPSHOT).exists());
    latency.sort();
    eprintln!(
        "history={count} db_bytes={bytes} scratch_db_bytes={scratch} records_started={ready:?} elapsed_ms={} concurrent_admissions={concurrent}/50 p95={:?} max={:?}",
        report.finished_ms.unwrap() - report.started_ms.unwrap(),
        latency[47],
        latency[49]
    );
    if count >= 10_000 {
        assert!(concurrent > 0);
        let pending = Report {
            finished_ms: None,
            ..report
        };
        pending.save(path.parent().unwrap()).unwrap();
        let worker = start(path, f.safety.clone()).unwrap();
        until(|| Report::read(path).unwrap().stage == Some(Stage::Records));
        let cancel = Instant::now();
        drop(worker);
        eprintln!("interruption={:?}", cancel.elapsed());
        let interrupted = Report::read(path).unwrap();
        assert_eq!(interrupted.error, Some(Failure::Interrupted));
        assert_eq!(interrupted.last_success_ms, pending.last_success_ms);
        assert!(!f.safety.failed());
    }
}

#[test]
fn the_next_check_detects_new_unexpected_output() {
    let f = Fixture::new();
    let gate = safety(&f.path);
    let interval = Duration::from_millis(50);
    let worker = schedule(&f.path, gate.clone(), interval).unwrap();
    until(|| Report::read(&f.path).unwrap().last_success_ms.is_some());
    let output = f.path.with_file_name("output").join("b".repeat(64));
    fs::DirBuilder::new().mode(0o700).create(&output).unwrap();
    until(|| gate.failed());
    drop(worker);
    let report = Report::read(&f.path).unwrap();
    assert_eq!(report.last_failure_stage, Some(Stage::Output));
    let delay = report.started_ms.unwrap() - report.last_success_ms.unwrap();
    eprintln!(
        "compressed interval={} ms, observed={} ms",
        interval.as_millis(),
        delay
    );
    assert!(delay >= interval.as_millis() as i64);
}

#[test]
fn growing_output_and_new_launches_are_valid_during_the_scan() {
    let mut f = Fixture::new();
    let (_, active) = f.admit();
    let (_, second) = f.admit();
    let path = &f.path;
    let db = schema::writer(path).unwrap();
    let launch = |id: &str| {
        db.execute(
            "UPDATE runs SET dispatched=1,phase='running' WHERE run_id=?1",
            [id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO launches(run_id,start_state,log_bytes) VALUES(?1,'accepted',1)",
            [id],
        )
        .unwrap();
        let dir = path.with_file_name("output").join(id);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        create(&dir.join("stdout.log")).unwrap()
    };
    let output = launch(&active);
    let gate = safety(path);
    scan::verify(path, &gate, &Arc::default(), |stage, _| {
        if stage == Stage::Output {
            output.set_len(1)?;
            launch(&second);
        }
        Ok(())
    })
    .unwrap();
    cleanup(path.parent().unwrap()).unwrap();
    output.set_len(2).unwrap();
    let mut report = Report::default();
    report.run(path, &gate, &Arc::default()).unwrap();
    assert_eq!(report.last_failure_stage, Some(Stage::Output));
    assert!(gate.failed());
}

#[test]
fn a_status_reader_can_finish_after_atomic_replacement() {
    let f = Fixture::new();
    let root = f.path.parent().unwrap();
    let path = root.join(REPORT);
    let mut report = Report {
        checked_runs: 3,
        ..Report::default()
    };
    report.save(root).unwrap();
    let reader = File::open(&path).unwrap();
    report.checked_runs = 6;
    report.save(root).unwrap();
    assert_eq!(reader.metadata().unwrap().nlink(), 0);
    assert_eq!(Report::read_file(reader).unwrap().checked_runs, 3);
    assert_eq!(Report::read(&f.path).unwrap().checked_runs, 6);
    fs::hard_link(path, root.join("other")).unwrap();
    assert!(Report::read(&f.path).is_err());
}
