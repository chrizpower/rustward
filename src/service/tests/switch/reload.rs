use super::*;
use std::sync::{Barrier, mpsc};

fn selection(config: &config::Config) -> (String, [u8; 32], [u8; 32]) {
    let (label, _, task, all) = config.admission_snapshot("ordinary");
    (label.to_string(), *task, *all)
}

#[test]
fn rejected_reloads_keep_definitions_revisions_access_and_schedule_history() {
    let case = Case::new(Systemd);
    let source = case.root.join("tasks/ordinary.toml");
    let original = fs::read_to_string(&source).unwrap();
    fs::write(
        &source,
        format!("{original}\n[credential]\nname='vault'\nscope='shared'\ndelivery='file'"),
    )
    .unwrap();
    fs::write(
        case.root.join("schedules/daily.toml"),
        "task='ordinary'\ncron='* * * * *'",
    )
    .unwrap();
    let mut service = case.service(Systemd, &Fake::default()).unwrap();
    let path = case.root.join("rustward.toml");
    let settings = fs::read_to_string(&path).unwrap();
    let before = selection(&service.config);
    let permitted =
        |config: &config::Config| config.service().credentials.permits("vault", "ordinary");
    assert!(!permitted(&service.config));
    fs::write(
        &path,
        format!("{settings}\n[credentials.vault]\ntasks=['ordinary']"),
    )
    .unwrap();
    ok(service.request(Request::Reload));
    assert!(permitted(&service.config));
    assert_eq!(selection(&service.config), before);
    let minute = history(&mut service, "daily")["checkpoint_ms"]
        .as_i64()
        .unwrap();
    service
        .evaluate_schedules_at(minute + 60_000, Instant::now())
        .unwrap();
    let prior = history(&mut service, "daily");
    assert_eq!(prior["occurrences"][0]["decision"], "admitted");
    fs::remove_file(case.root.join("schedules/daily.toml")).unwrap();
    let edited = original.replace("'ordinary'", "'edited'");
    fs::write(&source, &edited).unwrap();
    let after = selection(&config::load(&path).unwrap());
    assert_ne!(before.1, after.1);
    assert_ne!(before.2, after.2);

    let mut reject = |change: &str| {
        fs::write(&path, format!("{settings}\n{change}\n")).unwrap();
        assert!(matches!(
            service.request(Request::Reload),
            Response::Error(message) if message == "InvalidConfiguration"
        ));
        assert_eq!(selection(&service.config), before);
        assert!(permitted(&service.config));
        assert_eq!(service.config.schedules()[0].id(), "daily");
        assert_eq!(history(&mut service, "daily"), prior);
    };
    for change in [
        "[definitions]\ntasks='state/output'",
        "[definitions]\nschedules='tasks/../state/recovery'",
        "[credentials.vault]\ntasks=['missing']",
        "[credentials.vault]\ntasks=['file','file']",
        "[credentials.'../vault']\ntasks=[]",
        "[credentials.vault]",
        "[limits]\nqueued_runs=1",
    ] {
        reject(change);
    }
    fs::write(
        &source,
        format!("{edited}\n[credential]\nname='vault'\nscope='global'\ndelivery='file'"),
    )
    .unwrap();
    reject("");
    fs::write(source, edited).unwrap();

    let (_, run_id) = manual(&mut service, "ordinary");
    let saved = case
        .database()
        .query_row(
            "SELECT task_label, task_revision, config_revision FROM runs WHERE run_id = ?1",
            [run_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(before, saved);
    fs::write(path, settings).unwrap();
    ok(service.request(Request::Reload));
    assert_eq!(selection(&service.config), after);
    assert!(!permitted(&service.config));
    assert!(service.config.schedules().is_empty());
}

#[test]
fn reload_and_both_admission_paths_use_one_selection() {
    enum Event {
        Reload,
        Manual,
        Schedule,
    }
    let case = Case::new(Systemd);
    fs::write(
        case.root.join("schedules/daily.toml"),
        "task='ordinary'\ncron='* * * * *'",
    )
    .unwrap();
    let mut service = case.service(Systemd, &Fake::default()).unwrap();
    let source = case.root.join("tasks/ordinary.toml");
    let initial = fs::read_to_string(&source).unwrap();
    fs::write(&source, initial.replace("'ordinary'", "'edited'")).unwrap();
    let candidate = config::load(case.root.join("rustward.toml")).unwrap();
    let before = selection(&service.config);
    let after = selection(&candidate);
    assert_ne!(before.1, after.1);
    let (sender, events) = mpsc::channel();
    let start = Barrier::new(3);
    thread::scope(|scope| {
        for event in [Event::Manual, Event::Schedule, Event::Reload] {
            let start = &start;
            let sender = sender.clone();
            scope.spawn(move || {
                start.wait();
                sender.send(event).unwrap();
            });
        }
        drop(sender);
        let mut expected = &before;
        for event in events {
            match event {
                Event::Reload => {
                    ok(service.request(Request::Reload));
                    expected = &after;
                    continue;
                }
                Event::Manual => {
                    manual(&mut service, "ordinary");
                }
                Event::Schedule => {
                    let checkpoint = history(&mut service, "daily")["checkpoint_ms"]
                        .as_i64()
                        .unwrap();
                    service
                        .evaluate_schedules_at(checkpoint + 60_000, Instant::now())
                        .unwrap();
                }
            }
            let (label,task,all,args):(String,[u8;32],[u8;32],String)=case.database().query_row(
                "SELECT task_label,task_revision,config_revision,arguments FROM runs ORDER BY sequence DESC LIMIT 1",
                [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
            assert_eq!(
                crate::admission::documents::decode::<Vec<String>>(&args).unwrap(),
                std::slice::from_ref(&label)
            );
            assert_eq!(&(label, task, all), expected);
        }
    });
    assert_eq!(selection(&service.config), after);
    assert_eq!(rows(&case.database()).len(), 2);
}

#[test]
fn service_start_checks_each_queued_revision_once() {
    use crate::admission::documents::REVISION_READS;
    let case = Case::new(Systemd);
    let fake = Fake::default();
    let mut service = case.service(Systemd, &fake).unwrap();
    for task in ["ordinary", "ordinary", "pipe"] {
        manual(&mut service, task);
    }
    drop(service);
    REVISION_READS.set(0);
    let _service = case.service(Systemd, &fake).unwrap();
    assert_eq!(REVISION_READS.take(), 2);
}
