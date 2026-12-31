use super::*;

fn share(case: &Case, task: &str) -> String {
    let path = case.root.join(format!("tasks/{task}.toml"));
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{text}\ncredential.scope='shared'\n")).unwrap();
    text
}

fn policy(config: &Path, settings: &str, tasks: &str) {
    fs::write(
        config,
        format!("{settings}\n[credentials.sample]\ntasks=[{tasks}]\n"),
    )
    .unwrap();
}

fn check_file(service: &mut Service<Fake>, fake: &Fake, id: &str, directory: &str) {
    wait(service, id, "Running");
    let starts = fake.starts();
    let (launch, _, pipe) = starts.last().unwrap();
    assert_eq!(launch.run_id.as_str(), id);
    assert!(!pipe);
    assert_eq!(
        launch.credential_file.as_ref().unwrap().source(),
        format!("/etc/rustward/credentials/{directory}/sample.cred")
    );
    fake.finish(id);
    assert_eq!(wait(service, id, "Completed")["result"], "Success");
}

fn check_denial(case: &Case, service: &mut Service<Fake>, id: &str) {
    assert_eq!(wait(service, id, "Completed")["result"], "Failure");
    assert!(!case.root.join("work").join(id).exists());
    let record = service.controller.record(id).unwrap().unwrap();
    assert_eq!(record.start_state, "rejected");
    assert!(record.cleanup_confirmed && !record.review_required);
    assert!(record.identity.is_none());
}

#[test]
fn dispatch_uses_the_admitted_scope_and_current_access_list() {
    for owner in [Native, Systemd] {
        let case = Case::new(owner);
        let fake = Fake::default();
        let mut service = case.service(owner, &fake).unwrap();
        let config = case.root.join("rustward.toml");
        let settings = fs::read_to_string(&config).unwrap();
        let private = manual(&mut service, "file").1;
        share(&case, "file");
        share(&case, "pipe");
        policy(&config, &settings, "'file', 'pipe'");
        ok(service.request(Request::Reload));
        let file = manual(&mut service, "file").1;
        let revoked = manual(&mut service, "pipe").1;
        policy(&config, &settings, "'file'");
        ok(service.request(Request::Reload));
        let unlisted = manual(&mut service, "pipe").1;
        ok(service.request(Request::Resume));
        check_file(&mut service, &fake, &private, "file");
        check_file(&mut service, &fake, &file, ".shared");
        for id in [revoked, unlisted] {
            check_denial(&case, &mut service, &id);
        }
        fs::write(config, settings).unwrap();
        ok(service.request(Request::Reload));
        let missing = manual(&mut service, "file").1;
        check_denial(&case, &mut service, &missing);
        assert_eq!(fake.starts().len(), 2);
    }
}

#[test]
fn restart_applies_new_grants_to_queued_manual_and_scheduled_runs() {
    for owner in [Native, Systemd] {
        let case = Case::new(owner);
        let fake = Fake::default();
        let private = share(&case, "file");
        share(&case, "pipe");
        fs::write(
            case.root.join("schedules/daily.toml"),
            "task='file'\ncron='* * * * *'\n",
        )
        .unwrap();
        let mut service = case.service(owner, &fake).unwrap();
        let config = case.root.join("rustward.toml");
        let settings = fs::read_to_string(&config).unwrap();
        policy(&config, &settings, "'pipe'");
        ok(service.request(Request::Reload));
        let file = manual(&mut service, "file").1;
        let revoked = manual(&mut service, "pipe").1;
        let minute = history(&mut service, "daily")["checkpoint_ms"]
            .as_i64()
            .unwrap();
        service
            .evaluate_schedules_at(minute + 60_000, Instant::now())
            .unwrap();
        let scheduled = history(&mut service, "daily")["occurrences"][0]["run_id"]
            .as_str()
            .unwrap()
            .to_owned();
        ok(service.request(Request::SchedulePause { schedule_id: None }));
        ok(service.request(Request::Shutdown));
        assert!(service.step().unwrap());
        drop(service);

        fs::write(case.root.join("tasks/file.toml"), private).unwrap();
        policy(&config, &settings, "'file'");
        let mut service = case.open_with_config(owner, &fake, None, config).unwrap();
        let current = manual(&mut service, "file").1;
        ok(service.request(Request::Resume));
        check_file(&mut service, &fake, &file, ".shared");
        check_denial(&case, &mut service, &revoked);
        check_file(&mut service, &fake, &scheduled, ".shared");
        check_file(&mut service, &fake, &current, "file");
        assert_eq!(fake.starts().len(), 3);
    }
}

#[test]
fn restore_checks_current_grants_for_kept_runs_and_refuses_one_time_delivery() {
    for owner in [Native, Systemd] {
        let case = Case::new(owner);
        let fake = Fake::default();
        let file = share(&case, "file");
        let pipe = share(&case, "pipe");
        let mut service = case.service(owner, &fake).unwrap();
        let config = case.root.join("rustward.toml");
        let settings = fs::read_to_string(&config).unwrap();
        policy(&config, &settings, "'file', 'pipe'");
        ok(service.request(Request::Reload));
        let denied = manual(&mut service, "file").1;
        let once = manual(&mut service, "pipe").1;
        let path = case.root.join("tasks/pipe.toml");
        fs::write(&path, pipe.replace("'stdin'", "'file'")).unwrap();
        share(&case, "pipe");
        ok(service.request(Request::Reload));
        let permitted = manual(&mut service, "pipe").1;
        ok(service.request(Request::Shutdown));
        assert!(service.step().unwrap());
        drop(service);

        let backup = case.root.join("logs/backup");
        let restored = case.root.join("logs/restored");
        let command = |args: &[&std::ffi::OsStr]| state_command(args.iter().map(OsString::from));
        command(&["backup".as_ref(), config.as_os_str(), backup.as_os_str()]).unwrap();
        command(&["restore".as_ref(), backup.as_os_str(), restored.as_os_str()]).unwrap();
        let decide = |id: &str, decision: &str| {
            command(&[
                "decide".as_ref(),
                restored.as_os_str(),
                id.as_ref(),
                decision.as_ref(),
                "Reviewed".as_ref(),
            ])
        };
        decide(&denied, "keep").unwrap();
        decide(&permitted, "keep").unwrap();
        assert!(
            decide(&once, "keep")
                .unwrap_err()
                .contains("One-time delivery")
        );
        decide(&once, "cancel").unwrap();
        command(&["release".as_ref(), restored.as_os_str()]).unwrap();

        fs::write(case.root.join("tasks/file.toml"), file).unwrap();
        fs::write(path, pipe).unwrap();
        let settings =
            settings.replace("state_directory='state'", "state_directory='logs/restored'");
        policy(&config, &settings, "'pipe'");
        let mut service = case.open_with_config(owner, &fake, None, config).unwrap();
        assert!(service.paused);
        ok(service.request(Request::Resume));
        check_denial(&case, &mut service, &denied);
        check_file(&mut service, &fake, &permitted, ".shared");
        assert_eq!(
            wait(&mut service, &once, "Completed")["result"],
            "Cancellation"
        );
        assert_eq!(fake.starts().len(), 1);
    }
}

#[test]
fn dispatch_without_an_access_list_rejects_shared_work_before_runtime_preparation() {
    use crate::dispatch::{Claim, PrepareError, Session};
    use crate::supervision::{Output, StartOutcome};
    use std::os::fd::AsFd;

    let case = Case::new(Systemd);
    share(&case, "file");
    let mut fake = Fake::default();
    let mut service = case.service(Systemd, &fake).unwrap();
    let denied = manual(&mut service, "file").1;
    let next = manual(&mut service, "file").1;
    drop(service);

    let mut session = Session::open(case.root.join("state/state.db"), Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    let Claim::Ready(permit) = session.claim_next().unwrap() else {
        panic!()
    };
    let roots = &case.prepared.roots;
    let result = session.prepare_runtime(permit, &roots.runtimes, &roots.work);
    assert!(!roots.work.path().join(&denied).exists());
    assert!(matches!(
        result,
        Err(PrepareError::State(admission::Error::InvalidTransition))
    ));
    let record = session.record(&denied).unwrap().unwrap();
    assert_eq!(record.start_state, "rejected");
    assert!(record.cleanup_confirmed && record.identity.is_none());
    session.finish(&denied, 0).unwrap();
    let Claim::Ready(permit) = session.claim_next().unwrap() else {
        panic!()
    };
    assert_eq!(permit.launch().run_id.as_str(), next);
    let sink = tempfile::tempfile().unwrap();
    let output = Output {
        stdout: sink.as_fd(),
        stderr: sink.as_fd(),
    };
    assert_eq!(
        session.start(permit, &mut fake, output),
        Ok(StartOutcome::Rejected)
    );
    assert!(fake.starts().is_empty());
    session.finish(&next, 0).unwrap();
}
