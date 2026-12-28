use super::*;
use crate::{
    admission::{Admission, RunPhase, RunResult},
    config,
    credentials::pipe,
    dispatch::{Block, Claim, Limits, Session},
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::process::ExitStatusExt,
    process::ExitStatus,
};

fn admit(root: &Path, store: &mut Store, credential: &str) -> RunId {
    let service = root.join("rustward.toml");
    fs::copy("examples/rustward.toml", &service).unwrap();
    fs::create_dir_all(root.join("tasks")).unwrap();
    fs::create_dir_all(root.join("schedules")).unwrap();
    fs::write(
        root.join("tasks/report.toml"),
        format!(
            "label='Report'\nexecutable='/synthetic/runtime/bin/report'\nworking_directory='/synthetic/runtime'\narguments=[]\ninputs=[]\n{credential}"
        ),
    ).unwrap();
    let config = config::load(service).unwrap();
    let key = store.issue_key().unwrap();
    let Admission::Admitted { run_id } = store
        .admit(&key, &config, "report", &Default::default(), "runtime-1")
        .unwrap()
    else {
        panic!()
    };
    RunId::new(&run_id).unwrap()
}

#[test]
fn restore_cannot_reissue_a_pipe_from_a_backup_made_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("live.db");
    let backup = dir.path().join("backup.db");
    let mut store = Store::open(&live).unwrap();
    let id = admit(
        dir.path(),
        &mut store,
        "[credential]\nname='vault'\ndelivery='stdin'",
    );
    snapshot(&live, &backup).unwrap();
    let mut restored = Store::open(&backup).unwrap();
    restored.seal_backup().unwrap();

    let mut session = Session::open(&live, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    let Claim::Ready(permit) = session.claim_next().unwrap() else {
        panic!()
    };
    assert_eq!(permit.launch().run_id, id);
    let (pending, mut writer) = pipe::channel().unwrap();
    writer.write_all(&[1]).unwrap();
    drop(writer);
    let input = pending.finish(ExitStatus::from_raw(0)).unwrap();
    assert_eq!(input.into_reader().read(&mut [0]).unwrap(), 1);

    restored.begin_restore(|_| 0).unwrap();
    let keep = |store: &mut Store| store.decide_restore(&id, Decision::Keep, "Reviewed");
    assert_eq!(keep(&mut restored), Err(Error::InvalidTransition));
    assert!(restored.restore_reviews().unwrap()[0].decision.is_none());
    assert_eq!(restored.release_restore(), Err(Error::InvalidTransition));
    assert!(matches!(
        Session::open(&backup, Limits::default()),
        Err(Error::Closed)
    ));
    restored
        .decide_restore(&id, Decision::Cancel, "Delivery uncertain")
        .unwrap();
    restored.release_restore().unwrap();
    assert_eq!(keep(&mut restored), Err(Error::InvalidTransition));
    assert_eq!(
        restored.run_state(id.as_str()).unwrap().unwrap().result,
        Some(RunResult::Cancellation)
    );
    let mut session = Session::open(&backup, Limits::default()).unwrap();
    session.set_paused(false).unwrap();
    assert!(matches!(
        session.claim_next().unwrap(),
        Claim::Blocked(Block::Empty)
    ));
}

#[test]
fn restore_keeps_an_ordinary_run_and_a_named_file_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path().join("state.db")).unwrap();
    let ordinary = admit(dir.path(), &mut store, "");
    let file = admit(
        dir.path(),
        &mut store,
        "[credential]\nname='vault'\ndelivery='file'",
    );
    store.seal_backup().unwrap();
    store.begin_restore(|_| 0).unwrap();
    for id in [ordinary, file] {
        store
            .decide_restore(&id, Decision::Keep, "Reviewed")
            .unwrap();
        assert_eq!(
            store.run_state(id.as_str()).unwrap().unwrap().phase,
            RunPhase::Queued
        );
    }
    store.release_restore().unwrap();
}
