use super::*;
use crate::admission::schema::with_synthetic_steps;
use crate::service::lifecycle::command;

fn retry(service: &mut Service<Fake>, key: &str, id: &str, expected: &str) {
    let response = ok(service.request(Request::Submit {
        key: key.into(),
        task_id: "ordinary".into(),
        inputs: BTreeMap::new(),
    }));
    assert_eq!(response["status"], expected);
    assert_eq!(response["run_id"], id);
}

fn identity(case: &Case) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    case.database()
        .query_row(
            "SELECT identity,generation,secret FROM installation CROSS JOIN issuer",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

#[test]
fn planned_restart_or_explicit_upgrade_preserves_keys_pauses_and_execution() {
    for automatic in [true, false] {
        let case = Case::new(Systemd);
        fs::write(
            case.root.join("schedules/report.toml"),
            "task='ordinary'\ncron='* * * * *'\n",
        )
        .unwrap();
        let first = Fake::default();
        let mut service = case.service(Systemd, &first).unwrap();
        let (expired_key, expired) = manual(&mut service, "ordinary");
        service.store.cancel_queued(&expired).unwrap();
        assert_eq!(service.store.expire(i64::MAX, |_| Ok(())).unwrap(), 1);
        let (key, id) = manual(&mut service, "ordinary");
        let unused = ok(service.request(Request::IssueKey))["key"]
            .as_str()
            .unwrap()
            .to_owned();
        let minute = history(&mut service, "report")["checkpoint_ms"]
            .as_i64()
            .unwrap();
        service
            .evaluate_schedules_at(minute + 60_000, Instant::now())
            .unwrap();
        let scheduled = history(&mut service, "report")["occurrences"][0]["run_id"]
            .as_str()
            .unwrap()
            .to_owned();
        ok(service.request(Request::SchedulePause { schedule_id: None }));
        ok(service.request(Request::Shutdown));
        assert!(service.step().unwrap());
        drop(service);
        let saved = identity(&case);
        let path = case.root.join("state/state.db");
        let config = case.root.join("rustward.toml");
        let before = fs::read(&path).unwrap();
        let fake = Fake::default();
        with_synthetic_steps(2, || {
            assert!(Store::open(&path).is_err());
            command("status", &config).unwrap();
            command("verify", &config).unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
            if !automatic {
                fs::write(
                    &config,
                    format!(
                        "{}automatic_upgrade=false\n",
                        fs::read_to_string(&config).unwrap()
                    ),
                )
                .unwrap();
                let refusal = case
                    .open_with_config(Systemd, &fake, None, config.clone())
                    .err()
                    .unwrap();
                assert!(refusal.contains("rustward state upgrade"), "{refusal}");
                assert_eq!(fs::read(&path).unwrap(), before);
                assert!(
                    fs::read_dir(case.root.join("state/recovery"))
                        .unwrap()
                        .next()
                        .is_none()
                );
                command("upgrade", &config).unwrap();
            }
            let mut service = case
                .open_with_config(Systemd, &fake, None, config.clone())
                .unwrap();
            assert!(service.paused && fake.starts().is_empty());
            assert_eq!(identity(&case), saved);
            assert!(command("upgrade", &config).is_err());
            assert!(command("verify", &config).is_err());
            command("status", &config).unwrap();
            retry(&mut service, &key, &id, "already_admitted");
            retry(&mut service, &expired_key, &expired, "history_removed");
            assert_eq!(
                history(&mut service, "report")["occurrences"][0]["run_id"],
                scheduled
            );
            let new = ok(service.request(Request::Submit {
                key: unused.clone(),
                task_id: "ordinary".into(),
                inputs: BTreeMap::new(),
            }))["run_id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(
                case.database()
                    .query_row("SELECT sequence FROM runs WHERE run_id=?1", [&new], |r| r
                        .get::<_, i64>(
                        0
                    ))
                    .unwrap(),
                4
            );
            drop(service);
            let mut service = case.service(Systemd, &fake).unwrap();
            retry(&mut service, &unused, &new, "already_admitted");
            ok(service.request(Request::Resume));
            wait(&mut service, &id, "Running");
            ok(service.request(Request::Pause));
            assert_eq!(fake.starts()[0].0.arguments, ["ordinary"]);
            fake.finish(&id);
            assert_eq!(wait(&mut service, &id, "Completed")["result"], "Success");
            drop(service);
            let mut service = case.service(Systemd, &fake).unwrap();
            assert_eq!(
                ok(service.request(Request::Status { run_id: id.clone() }))["result"],
                "Success"
            );
            retry(&mut service, &unused, &new, "already_admitted");
            assert_eq!(identity(&case), saved);
            assert!(
                fs::read_dir(case.root.join("state/recovery"))
                    .unwrap()
                    .next()
                    .is_none()
            );
        });
        assert!(Store::open(&path).is_err());
    }
}

#[test]
fn incomplete_live_work_requires_the_previous_release_before_upgrade() {
    let case = Case::new(Systemd);
    let fake = Fake::default();
    let mut service = case.service(Systemd, &fake).unwrap();
    let (_, id) = manual(&mut service, "ordinary");
    ok(service.request(Request::Resume));
    wait(&mut service, &id, "Running");
    drop(service);
    let path = case.root.join("state/state.db");
    let before = fs::read(&path).unwrap();
    with_synthetic_steps(2, || {
        let error = case.service(Systemd, &Fake::default()).err().unwrap();
        assert!(error.contains("previous release"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
    });
}

#[test]
fn a_verified_target_after_a_lost_commit_reply_is_never_replaced() {
    let case = Case::new(Systemd);
    let mut service = case.service(Systemd, &Fake::default()).unwrap();
    let (key, id) = manual(&mut service, "ordinary");
    drop(service);
    let path = case.root.join("state/state.db");
    let identity = crate::installation::identity(&path).unwrap();
    with_synthetic_steps(2, || {
        let owner = crate::installation::lock(&path).unwrap();
        super::super::super::maintenance::recovery::ensure(&path, &identity, 1).unwrap();
        admission::schema::upgrade(&path, &identity, 1).unwrap();
        drop(owner);
        let mut service = case.service(Systemd, &Fake::default()).unwrap();
        retry(&mut service, &key, &id, "already_admitted");
        assert!(
            fs::read_dir(case.root.join("state/recovery"))
                .unwrap()
                .next()
                .is_none()
        );
    });
}

#[test]
fn failed_host_checks_leave_the_previous_format_usable() {
    let case = Case::new(Systemd);
    let mut service = case.service(Systemd, &Fake::default()).unwrap();
    let (key, id) = manual(&mut service, "ordinary");
    drop(service);
    let catalog = case.root.join("runtimes");
    let saved = case.root.join("unavailable");
    fs::rename(&catalog, &saved).unwrap();
    let path = case.root.join("state/state.db");
    let before = fs::read(&path).unwrap();
    with_synthetic_steps(2, || {
        let error = case.service(Systemd, &Fake::default()).err().unwrap();
        assert!(error.starts_with("runtime catalog:"), "{error}");
        assert_eq!(fs::read(path).unwrap(), before);
    });
    fs::rename(saved, catalog).unwrap();
    let mut service = case.service(Systemd, &Fake::default()).unwrap();
    retry(&mut service, &key, &id, "already_admitted");
}
