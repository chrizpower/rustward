use std::{fs, os::unix::fs::PermissionsExt};

use rusqlite::Connection;
use rustward::{admission::Store, config::load};

const TASK: &str = "label = 'Sample'\nexecutable = '/synthetic/program'\nworking_directory = '/synthetic'\narguments = []\ninputs = []\n";
const SERVICE: &str = include_str!("../examples/rustward.toml");

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

#[test]
fn complete_revisions_ignore_discovery_order_and_defaults_but_include_schedules() {
    let root = fixture();
    let database = root.path().join("state.db");
    let mut store = Store::initialize(&database).unwrap();
    let db = Connection::open(&database).unwrap();
    let mut record = |folder: &str,
                      reverse: bool,
                      cron: &str,
                      explicit_defaults: bool,
                      schedule_id: &str| {
        let path = root.path().join(folder);
        fs::create_dir_all(path.join("tasks")).unwrap();
        fs::create_dir_all(path.join("schedules")).unwrap();
        let service = if explicit_defaults {
            format!(
                "{SERVICE}\n[definitions]\ntasks = 'tasks'\nschedules = 'schedules'\n[limits]\nactive_runs = 1\nqueued_runs = 100\nlog_bytes_per_run = 10485760\nretained_log_bytes = 1073741824\n[retention]\ndays = 30\n"
            )
        } else {
            SERVICE.into()
        };
        fs::write(path.join("rustward.toml"), service).unwrap();
        for id in if reverse { ["b", "a"] } else { ["a", "b"] } {
            fs::write(path.join(format!("tasks/{id}.toml")), TASK).unwrap();
        }
        let schedule = if explicit_defaults {
            format!(
                "# Same definition with changed key order\ninputs = {{}}\ncron = '{cron}'\ntask = 'a'\n"
            )
        } else {
            format!("task = 'a'\ncron = '{cron}'\n")
        };
        fs::write(path.join(format!("schedules/{schedule_id}.toml")), schedule).unwrap();
        let config = load(path.join("rustward.toml")).unwrap();
        let key = store.issue_key().unwrap();
        store
            .admit(&key, &config, "a", &Default::default(), "runtime-1")
            .unwrap();
        db.query_row(
            "SELECT task_revision, config_revision FROM runs ORDER BY sequence DESC LIMIT 1",
            [],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .unwrap()
    };
    let initial = record("first", false, "0 2 * * *", false, "daily");
    let equivalent = record("second", true, " 0  2 * * * ", true, "daily");
    assert_eq!(initial, equivalent);
    let changed_time = record("third", false, "0 3 * * *", false, "daily");
    assert_eq!(initial.0, changed_time.0);
    assert_ne!(initial.1, changed_time.1);
    let moved_schedule = record("fourth", false, "0 2 * * *", false, "nightly");
    assert_eq!(initial.0, moved_schedule.0);
    assert_ne!(initial.1, moved_schedule.1);
}

#[test]
fn changing_a_source_mapping_only_affects_new_admissions() {
    use rustward::admission::Admission;
    let fixture = fixture();
    let root = fixture.path();
    for folder in ["tasks", "schedules"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    fs::write(
        root.join("tasks/sample.toml"),
        TASK.replace(
            "working_directory = '/synthetic'",
            "repository = { source='ops', branch='main' }",
        ),
    )
    .unwrap();
    let file = root.join("rustward.toml");
    let select = |digest: &str| {
        fs::write(
            &file,
            format!("{SERVICE}\n[repository_sources]\nops='{digest}'\n"),
        )
        .unwrap();
        load(&file).unwrap()
    };
    let database = root.join("state.db");
    let mut store = Store::initialize(&database).unwrap();
    let key = store.issue_key().unwrap();
    let first = "1".repeat(64);
    let second = "2".repeat(64);
    let inputs = Default::default();
    let Admission::Admitted { run_id } = store
        .admit(&key, &select(&first), "sample", &inputs, "runtime")
        .unwrap()
    else {
        panic!()
    };
    let changed = select(&second);
    assert_eq!(
        store
            .admit(&key, &changed, "sample", &inputs, "runtime")
            .unwrap(),
        Admission::AlreadyAdmitted { run_id }
    );
    let key = store.issue_key().unwrap();
    store
        .admit(&key, &changed, "sample", &inputs, "runtime")
        .unwrap();
    let db = Connection::open(database).unwrap();
    let mut query = db
        .prepare(
            "SELECT repository_policy,task_revision,config_revision FROM runs ORDER BY sequence",
        )
        .unwrap();
    let rows = query
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!((&rows[0].0, &rows[1].0), (&first, &second));
    assert_eq!(rows[0].1, rows[1].1);
    assert_eq!(rows[0].2, rows[1].2);
}

#[test]
fn delivery_is_admitted_but_supervisor_selection_is_not() {
    let dir = fixture();
    let root = dir.path();
    for folder in ["tasks", "schedules"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    let database = root.join("state.db");
    let mut store = Store::initialize(&database).unwrap();
    let db = Connection::open(database).unwrap();
    let settings = root.join("rustward.toml");
    let task = root.join("tasks/sample.toml");
    let mut record = |kind: &str, fields: &str| {
        fs::write(
            &settings,
            format!("{SERVICE}\n[execution]\nsupervisor='{kind}'"),
        )
        .unwrap();
        fs::write(&task, format!("{TASK}{fields}")).unwrap();
        let config = load(&settings).unwrap();
        let key = store.issue_key().unwrap();
        store
            .admit(&key, &config, "sample", &Default::default(), "runtime")
            .unwrap();
        db.query_row("SELECT task_revision,config_revision,task_snapshot FROM run_details ORDER BY sequence DESC LIMIT 1",[],|row|Ok((row.get::<_,Vec<u8>>(0)?,row.get::<_,Vec<u8>>(1)?,row.get::<_,Vec<u8>>(2)?))).unwrap()
    };
    let file = "[credential]\nname='vault'\ndelivery='file'";
    let stdin = "[credential]\nname='vault'\ndelivery='stdin'";
    for (fields, delivery) in [("", None), (file, Some("file")), (stdin, Some("stdin"))] {
        let result = record("systemd", fields);
        assert_eq!(result, record("native", fields));
        let snapshot: serde_json::Value = serde_json::from_slice(&result.2).unwrap();
        assert!(snapshot.get("supervisor").is_none());
        assert!(snapshot.get("credential_file").is_none());
        assert!(snapshot.get("credential_pipe").is_none());
        assert_eq!(
            snapshot.get("credential"),
            delivery
                .map(|method| serde_json::json!({"name":"vault","delivery":method}))
                .as_ref()
        );
    }
    let file = record("native", file);
    let stdin = record("native", stdin);
    assert_ne!(file.0, stdin.0);
    assert_ne!(file.1, stdin.1);
    for invalid in [
        "credential_file='vault'",
        "credential_pipe='vault'",
        "credential='vault'",
        "credential=['vault','file']",
        "[credential]",
        "[credential]\nname='vault'",
        "[credential]\ndelivery='file'",
        "[credential]\nname='vault'\ndelivery='pipe'",
        "[credential]\nname='vault'\ndelivery={file={}}",
        "[credential]\nname='vault'\ndelivery='STDIN'",
        "[credential]\nname='vault'\ndelivery='stdin'\npath='/tmp/test'",
        "[credential]\nname='../vault'\ndelivery='stdin'",
        "[credential]\nname=''\ndelivery='file'",
        "[credential]\nname='vault'\ndelivery='file'\ndelivery='stdin'",
    ] {
        fs::write(&task, format!("{TASK}{invalid}")).unwrap();
        assert!(load(&settings).is_err(), "{invalid}");
    }
}

#[test]
fn competing_first_admissions_share_instructions_and_preserve_each_label() {
    use rustward::admission::Admission;
    use std::{sync::Barrier, thread};

    let dir = fixture();
    let path = dir.path();
    let database = path.join("state.db");
    let mut store = Store::initialize(&database).unwrap();
    let file = path.join("rustward.toml");
    fs::write(&file, SERVICE).unwrap();
    fs::create_dir(path.join("tasks")).unwrap();
    fs::create_dir(path.join("schedules")).unwrap();
    let task = path.join("tasks/backup.toml");
    let select = |name: &str| {
        fs::write(&task, TASK.replace("Sample", name)).unwrap();
        load(&file).unwrap()
    };
    let old = select("Backup database");
    fs::write(&task, "invalid").unwrap();
    assert!(load(&file).is_err());
    let new = select("Daily database backup");
    let key = store.issue_key().unwrap();
    let next = store.issue_key().unwrap();
    let barrier = Barrier::new(2);
    let inputs = Default::default();
    let admit = |key, config| {
        let mut writer = Store::open(&database).unwrap();
        barrier.wait();
        let Admission::Admitted { run_id } = writer
            .admit(key, config, "backup", &inputs, "runtime")
            .unwrap()
        else {
            panic!()
        };
        run_id
    };
    let (first, second) = thread::scope(|scope| {
        let a = scope.spawn(|| admit(&key, &old));
        let b = scope.spawn(|| admit(&next, &new));
        (a.join().unwrap(), b.join().unwrap())
    });
    drop(store);
    fs::remove_file(&task).unwrap();
    let empty = load(&file).unwrap();
    let mut store = Store::open(&database).unwrap();
    assert_eq!(
        store
            .admit(&key, &empty, "backup", &inputs, "runtime")
            .unwrap(),
        Admission::AlreadyAdmitted {
            run_id: first.clone()
        }
    );
    let db = Connection::open(database).unwrap();
    let definition_count = || {
        db.query_row("SELECT count(*) FROM task_revisions WHERE json_type(instructions, '$.value.label') IS NULL AND json_extract(instructions, '$.version')=1", [], |r| r.get::<_, u32>(0)).unwrap()
    };
    assert_eq!(definition_count(), 1);
    let revisions: (u32, u32) = db
        .query_row(
            "SELECT count(DISTINCT task_revision), count(DISTINCT config_revision) FROM runs",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(revisions, (1, 2));
    let label = |id: &str| {
        db.query_row(
        "SELECT task_label FROM run_details WHERE run_id=? AND json_extract(CAST(task_snapshot AS TEXT), '$.label')=task_label",
        [id], |r| r.get::<_, String>(0)).unwrap()
    };
    assert_eq!(label(&first), "Backup database");
    assert_eq!(label(&second), "Daily database backup");
    db.execute("DELETE FROM runs WHERE run_id=?", [&first])
        .unwrap();
    assert_eq!(definition_count(), 1);
    assert_eq!(label(&second), "Daily database backup");
    db.execute("DELETE FROM runs WHERE run_id=?", [&second])
        .unwrap();
    assert_eq!(definition_count(), 0);
}

#[test]
fn request_fingerprint_preserves_integer_extremes_and_exact_strings_after_retention() {
    use rustward::admission::{Admission, Error};
    use std::collections::BTreeMap;
    let dir = fixture();
    let path = dir.path();
    let database = path.join("state.db");
    let mut store = Store::initialize(&database).unwrap();
    fs::write(path.join("rustward.toml"), SERVICE).unwrap();
    fs::create_dir_all(path.join("tasks/batch")).unwrap();
    fs::create_dir(path.join("schedules")).unwrap();
    fs::write(
        path.join("tasks/batch/report.toml"),
        TASK.replace(
            "inputs = []",
            r#"inputs = [
        {id='high', type='integer'}, {id='low', type='integer'},
        {id='ok', type='boolean'}, {id='text', type='string'},
        {id='missing', type='integer', default=0}
    ]"#,
        ),
    )
    .unwrap();
    let config = load(path.join("rustward.toml")).unwrap();
    let key = store.issue_key().unwrap();
    let inputs = BTreeMap::from([
        ("text".into(), " café".into()),
        ("low".into(), i64::MIN.into()),
        ("high".into(), i64::MAX.into()),
        ("ok".into(), false.into()),
    ]);
    let mut submit = |inputs: &BTreeMap<String, toml::Value>| {
        store.admit(&key, &config, "batch/report", inputs, "runtime")
    };
    let Admission::Admitted { run_id } = submit(&inputs).unwrap() else {
        panic!()
    };
    let db = Connection::open(database).unwrap();
    let fingerprint: Vec<u8> = db
        .query_row("SELECT fingerprint FROM admissions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        hex::encode(fingerprint),
        "01a70e4266355545fdeba8df184be2a39665decc9504effe129c270d41311e3b"
    );
    db.execute("DELETE FROM runs", []).unwrap();
    assert_eq!(submit(&inputs), Ok(Admission::HistoryRemoved { run_id }));
    for (id, change) in [
        ("text", "café".into()),
        ("text", " cafe\u{301}".into()),
        ("missing", 0.into()),
        ("ok", "false".into()),
        ("high", (i64::MAX - 1).into()),
    ] {
        let mut changed = inputs.clone();
        changed.insert(id.into(), change);
        assert_eq!(submit(&changed), Err(Error::PayloadConflict));
    }
}

#[test]
fn reuse_checks_the_decoded_definition_and_rejects_conflicts_atomically() {
    use rustward::admission::{Admission, Error};
    let config = load("examples/rustward.toml").unwrap();
    let task = "synthetic-report";
    let inputs = std::collections::BTreeMap::from([("name".into(), "sample".into())]);
    for variant in ["format", "changed", "unknown", "duplicate"] {
        let dir = fixture();
        let database = dir.path().join("state.db");
        let mut store = Store::initialize(&database).unwrap();
        let key = store.issue_key().unwrap();
        store
            .admit(&key, &config, task, &inputs, "runtime")
            .unwrap();
        let db = Connection::open(&database).unwrap();
        let (revision, raw): (Vec<u8>, String) = db
            .query_row(
                "SELECT task_revision, instructions FROM task_revisions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(
            db.execute("UPDATE task_revisions SET instructions='{}'", [])
                .is_err()
        );
        let saved = match variant {
            "format" => serde_json::to_string_pretty(
                &serde_json::from_str::<serde_json::Value>(&raw).unwrap(),
            )
            .unwrap(),
            "changed" => raw.replace("--name", "--other"),
            "unknown" => raw.replace("\"version\":1", "\"version\":17"),
            "duplicate" => raw.replace("\"literal\":", "\"literal\":\"ignored\",\"literal\":"),
            _ => unreachable!(),
        };
        assert_ne!(saved, raw);
        db.execute("DELETE FROM runs", []).unwrap();
        db.execute(
            "INSERT INTO task_revisions(task_revision,task_id,instructions) VALUES (?1,?2,?3)",
            rusqlite::params![revision, task, saved],
        )
        .unwrap();
        let next = store.issue_key().unwrap();
        let result = store.admit(&next, &config, task, &inputs, "runtime");
        if variant == "format" {
            assert!(matches!(result, Ok(Admission::Admitted { .. })));
            drop(store);
            Store::open(&database).unwrap();
        } else {
            assert_eq!(result, Err(Error::Storage), "{variant}");
            let counts: (u32, u32) = db
                .query_row(
                    "SELECT count(*), (SELECT count(*) FROM admissions) FROM runs",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(counts, (0, 1));
        }
        let retained: String = db
            .query_row("SELECT instructions FROM task_revisions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(retained, saved);
    }
}

#[test]
fn admission_limit_counts_utf8_bytes_including_the_run_label() {
    use rustward::admission::Error;
    let dir = fixture();
    let path = dir.path();
    let database = path.join("state.db");
    let mut store = Store::initialize(&database).unwrap();
    fs::write(path.join("rustward.toml"), SERVICE).unwrap();
    fs::create_dir(path.join("tasks")).unwrap();
    fs::create_dir(path.join("schedules")).unwrap();
    let mut admit = |label: &str| {
        fs::write(path.join("tasks/test.toml"), TASK.replace("Sample", label)).unwrap();
        let config = load(path.join("rustward.toml")).unwrap();
        let key = store.issue_key().unwrap();
        store.admit(&key, &config, "test", &Default::default(), "runtime")
    };
    admit("a").unwrap();
    let db = Connection::open(&database).unwrap();
    let used: u32 = db.query_row(
        "SELECT length(CAST(json_extract(instructions, '$.value') AS BLOB)) + length(CAST(arguments AS BLOB))
        FROM runs JOIN task_revisions USING(task_revision)",
        [], |r| r.get(0)).unwrap();
    let label = format!("é{}", "x".repeat(1024 * 1024 - used as usize - 2));
    admit(&label).unwrap();
    assert_eq!(admit(&format!("{label}x")), Err(Error::TooLarge));
    drop(store);
    Store::open(database).unwrap();
}
