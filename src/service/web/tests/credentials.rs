use super::*;
use std::fs;

#[test]
fn task_and_run_views_use_their_own_credential_selection() {
    let fixture = Fixture::new();
    let root = fixture.path.parent().unwrap();
    fs::create_dir(root.join("tasks")).unwrap();
    fs::create_dir(root.join("schedules")).unwrap();
    let path = root.join("rustward.toml");
    fs::write(
        &path,
        "version=2\n[storage]\nstate_directory='state'\n[credentials.vault]\ntasks=['report']",
    )
    .unwrap();
    let publish = |label: &str, scope: &str| {
        fs::write(
            root.join("tasks/report.toml"),
            format!(
                "label='{label}'
                 executable='/synthetic/task'
                 working_directory='/synthetic'
                 arguments=[]
                 inputs=[]
                 [credential]
                 name='vault'
                 delivery='file'
                 scope='{scope}'"
            ),
        )
        .unwrap();
    };
    publish("First", "shared");
    let mut service = Service::new(
        config::load(&path).unwrap(),
        "runtime-1".into(),
        Store::open_with_safety(&fixture.path, fixture.safety.clone()).unwrap(),
        fixture.controller(Limits::default()),
        fixture.safety.clone(),
    )
    .unwrap();
    service.config_path = Some(path);
    let web = Web::preview(
        TcpListener::bind("127.0.0.1:0").unwrap(),
        WorkRoot::open(fixture.output_path()).unwrap(),
        None,
    )
    .unwrap();
    let current = || Operation::TaskDefinition {
        task_id: "report".into(),
    };
    let mut fields = BTreeMap::new();
    let shared = json!({"name":"vault","delivery":"file","scope":"shared"});
    let initial = web.handle(&mut service, current(), &mut fields).unwrap();
    assert_eq!(initial["definition"]["credential"], shared);
    let key = service.store.issue_key().unwrap();
    let admitted = web
        .handle(
            &mut service,
            Operation::Submit {
                key,
                task_id: "report".into(),
                inputs: BTreeMap::new(),
            },
            &mut fields,
        )
        .unwrap();
    let run_id = admitted["run_id"].as_str().unwrap();
    let snapshot = || Operation::RunTaskDefinition {
        run_id: run_id.into(),
    };
    publish("Second", "task");
    service.reload().unwrap();
    let changed = web.handle(&mut service, current(), &mut fields).unwrap();
    assert_eq!(changed["label"], "Second");
    assert_eq!(
        changed["definition"]["credential"],
        json!({"name":"vault","delivery":"file"})
    );
    let saved = web.handle(&mut service, snapshot(), &mut fields).unwrap();
    let definition: Value = serde_json::from_str(saved.as_str().unwrap()).unwrap();
    assert_eq!(definition["label"], "First");
    assert_eq!(definition["credential"], shared);
    assert!(definition.get("credentials").is_none());

    assert_eq!(
        service.store.cancel_queued(run_id).unwrap(),
        crate::admission::Cancellation::Cancelled
    );
    assert_eq!(
        web.handle(&mut service, snapshot(), &mut fields).unwrap(),
        saved
    );
    rusqlite::Connection::open(&fixture.path)
        .unwrap()
        .execute_batch(
            "DROP TRIGGER definition_immutable;
             UPDATE task_revisions SET instructions=json_remove(instructions,'$.value.credential.scope');",
        )
        .unwrap();
    assert_eq!(
        web.handle(&mut service, snapshot(), &mut fields),
        Err(Error::Storage)
    );
    assert!(fixture.safety.failed());
}
