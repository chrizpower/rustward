use std::fs;

use rusqlite::Connection;
use rustward::{admission::Store, config::load};

const TASK: &str = "label = 'Sample'\nexecutable = '/synthetic/program'\nworking_directory = '/synthetic'\narguments = []\ninputs = []\n";
const SERVICE: &str = include_str!("../examples/rustward.toml");

#[test]
fn complete_revisions_ignore_discovery_order_and_defaults_but_include_schedules() {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let database = root.path().join("state.db");
    let mut store = Store::open(&database).unwrap();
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
    let fixture = tempfile::tempdir().unwrap();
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
    let mut store = Store::open(&database).unwrap();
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
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["tasks", "schedules"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    let database = root.join("state.db");
    let mut store = Store::open(&database).unwrap();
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
        db.query_row("SELECT task_revision,config_revision,task_snapshot FROM runs ORDER BY sequence DESC LIMIT 1",[],|row|Ok((row.get::<_,Vec<u8>>(0)?,row.get::<_,Vec<u8>>(1)?,row.get::<_,Vec<u8>>(2)?))).unwrap()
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
