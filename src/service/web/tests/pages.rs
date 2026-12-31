use super::*;
use crate::admission::utc_ms;
use crate::config::Config;

fn data() -> (tempfile::TempDir, Config, Store) {
    let root = crate::installation::tests::private_directory();
    let path = root.path();
    std::fs::create_dir(path.join("tasks")).unwrap();
    std::fs::create_dir(path.join("schedules")).unwrap();
    std::fs::write(
        path.join("rustward.toml"),
        "version=2\n[storage]\nstate_directory='state'\n",
    )
    .unwrap();
    for i in 0..26 {
        std::fs::write(
            path.join(format!("tasks/t{i:02}.toml")),
            "label='Test report'\nexecutable='/test'\nworking_directory='/test'\narguments=[]\ninputs=[]\n",
        ).unwrap();
        std::fs::write(
            path.join(format!("schedules/s{i:02}.toml")),
            "task='t01'\ncron='* * * * *'\n",
        )
        .unwrap();
    }
    let config = config::load(path.join("rustward.toml")).unwrap();
    let mut store = Store::initialize(path.join("state.db")).unwrap();
    let now = utc_ms().unwrap();
    store.activate_schedules(&config, now - 60_000).unwrap();
    store.perform(|db| {
        db.execute_batch(r#"
        INSERT INTO task_revisions VALUES(zeroblob(32),'t01','{"version":1,"value":{}}'),(CAST(zeroblob(31)||X'01' AS BLOB),'t02','{"version":1,"value":{}}');
        WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<30)
        INSERT INTO runs(sequence,run_id,task_id,task_label,task_revision,config_revision,
            submitted_inputs,arguments,runtime_id,admitted_at,phase,result,dispatched,dispatched_at,completed_at)
        SELECT n, printf('%064x',n), CASE WHEN n<4 THEN 't01' ELSE 't02' END,
            'Retained label État', CASE WHEN n<4 THEN zeroblob(32) ELSE CAST(zeroblob(31)||X'01' AS BLOB) END, zeroblob(32),'{"version":1,"value":{}}','{"version":1,"value":[]}','runtime',n,
            CASE WHEN n<4 THEN 'completed' WHEN n=4 THEN 'running' ELSE 'queued' END,
            CASE n WHEN 1 THEN 'failure' WHEN 2 THEN 'interruption' WHEN 3 THEN 'timeout' END,
            n<=4,CASE WHEN n<=4 THEN n+1 END,CASE WHEN n<4 THEN 100+n*10 END FROM numbers;
        INSERT INTO launches(run_id,start_state,cleanup_confirmed,review_required,log_bytes)
            VALUES(printf('%064x',2),'uncertain',1,1,0);
        INSERT INTO occurrences VALUES('s01',100,zeroblob(32),'admitted',printf('%064x',1));
        "#).unwrap();
        Ok(())
    }).unwrap();
    (root, config, store)
}

fn request(value: Value) -> Option<page::Page> {
    Some(serde_json::from_value(value).unwrap())
}

#[test]
fn run_pages_filter_before_sorting_and_keep_queue_scope() {
    let (_root, config, mut store) = data();
    let mut list = |queued, filters| {
        runs::list(&mut store, &config, None, queued, false, request(filters)).unwrap()
    };
    for limit in [50, 100] {
        let page = list(false, json!({"limit":limit,"q":"ÉTAT"}));
        assert_eq!(page["items"].as_array().unwrap().len(), 30);
    }
    assert_eq!(
        list(false, json!({"offset":30})),
        json!({"items":[],"total":30})
    );
    let second = list(false, json!({"offset":25,"limit":25}));
    assert_eq!(second["total"], 30);
    assert_eq!(second["items"].as_array().unwrap().len(), 5);
    assert_eq!(second["items"][0]["sequence"], 5);
    assert_eq!(list(true, json!({}))["items"][0]["sequence"], 5);
    assert_eq!(
        list(true, json!({"sort":"duration","desc":true}))["items"][0]["sequence"],
        5
    );
    for q in [String::from("#2"), String::from("2"), format!("{:064x}", 2)] {
        let exact = json!({"q":q,"task":"t02","state":"active","until_ms":1,"result":"success"});
        assert_eq!(list(false, exact.clone())["items"][0]["sequence"], 2);
        assert_eq!(list(true, exact)["total"], 0);
    }
    assert_eq!(list(false, json!({"state":"failed"}))["total"], 3);
    assert_eq!(list(false, json!({"state":"active"}))["total"], 1);
    assert_eq!(
        list(false, json!({"state":"review"}))["items"][0]["sequence"],
        2
    );
    assert_eq!(
        list(false, json!({"q":"s01","trigger":"scheduled"}))["total"],
        1
    );
    assert_eq!(
        list(
            false,
            json!({"q":"RETAINED","trigger":"manual","task":"t01",
        "from_ms":120,"until_ms":130,"sort":"latest"})
        )["items"][0]["sequence"],
        2
    );
    assert_eq!(list(false, json!({"q":"%"}))["total"], 0);
    for sort in ["duration", "completed", "task"] {
        assert_eq!(
            list(false, json!({"state":"failed","sort":sort,"desc":true}))["items"][0]["sequence"],
            3
        );
    }
    assert_eq!(list(false, json!({"result":"timeout"}))["total"], 1);
    let legacy = runs::list(&mut store, &config, Some(29), true, true, None).unwrap();
    assert_eq!(legacy.as_array().unwrap().len(), 20);
    assert_eq!(legacy[0]["sequence"], 28);
}

#[test]
fn invalid_pages_do_not_close_the_store() {
    let (_root, config, mut store) = data();
    for filters in [
        json!({"offset":-1}),
        json!({"limit":101}),
        json!({"q":"a".repeat(513)}),
        json!({"state":"queued"}),
        json!({"trigger":"invalid"}),
        json!({"sort":"unknown"}),
        json!({"result":"invalid"}),
    ] {
        assert!(matches!(
            runs::list(&mut store, &config, None, false, false, request(filters)),
            Err(Error::InvalidInputs)
        ));
    }
    assert!(
        serde_json::from_value::<Operation>(json!({"operation":"runs","page":{"unknown":true}}))
            .is_err()
    );
    assert!(store.issue_key().is_ok());
}

#[test]
fn task_pages_use_the_last_admitted_run_even_when_it_has_no_result() {
    let (_root, config, mut store) = data();
    let mut list = |filters| page::tasks(&mut store, &config, "", request(filters)).unwrap();
    let all = list(json!({"sort":"last","desc":true}));
    assert_eq!(all["total"], 26);
    assert_eq!(all["items"][0]["last_run"]["sequence"], 30);
    assert_eq!(all["items"][1]["last_run"]["sequence"], 3);
    assert!(all["items"][2]["last_run"].is_null());
    assert_eq!(
        list(json!({"q":"REPORT","state":"unscheduled"}))["total"],
        25
    );
    assert_eq!(
        list(json!({"state":"scheduled","result":"timeout"}))["total"],
        1
    );
    assert_eq!(list(json!({"result":"failure"}))["total"], 0);
    assert_eq!(list(json!({"offset":25}))["items"][0]["id"], "t25");
}

#[test]
fn schedule_filters_distinguish_individual_pauses_skips_and_recent_missed_occurrences() {
    let (_root, config, mut store) = data();
    store.pause_schedule(Some("s00"), true).unwrap();
    store.pause_schedule(None, true).unwrap();
    let now = utc_ms().unwrap();
    store
        .perform(|db| {
            db.execute(
                "INSERT INTO occurrences VALUES('s00',?1,zeroblob(32),'paused',NULL)",
                [now],
            )
            .unwrap();
            db.execute(
                "INSERT INTO schedule_gaps(schedule_id,through_ms,reason,missed_count) VALUES
        ('s00',?1,'activation',0),('s01',?1,'activation',NULL),('s02',?1,'evaluation_gap',1),
        ('s03',1,'evaluation_gap',1)",
                [now],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
    let mut list =
        |filters| page::schedules(&mut store, &config, "", None, request(filters)).unwrap();
    assert_eq!(list(json!({"state":"enabled","q":"REPORT"}))["total"], 25);
    assert_eq!(list(json!({"state":"paused"}))["total"], 1);
    let skipped = list(json!({"state":"skipped","task":"t01","sort":"last"}));
    assert_eq!(skipped["total"], 1);
    assert_eq!(skipped["items"][0]["id"], "s00");
    assert_eq!(skipped["items"][0]["gap"], false);
    let gaps = list(json!({"state":"gap","sort":"task"}));
    assert_eq!(gaps["total"], 2);
    assert_eq!(gaps["items"][0]["id"], "s01");
    assert_eq!(
        list(json!({"q":"s25","sort":"next","from_ms":now,"until_ms":now+120_000}))["total"],
        1
    );
    assert_eq!(list(json!({"until_ms":now}))["total"], 0);
    assert_eq!(list(json!({"offset":25}))["items"][0]["id"], "s25");
    let legacy = page::schedules(&mut store, &config, "s23", Some("t01"), None).unwrap();
    assert_eq!(legacy.as_array().unwrap().len(), 2);
    assert!(legacy[0].get("gap").is_none());
}
