use super::*;
use std::process::Command;

const ROOT: &str = "RUSTWARD_TEST_RECLAMATION";

fn claim(root: &Path, interrupt: bool) {
    let mut session = Session::open(
        root.join("state/state.db"),
        Limits {
            active_runs: 1,
            log_bytes_per_run: 36,
            retained_log_bytes: 36,
        },
    )
    .unwrap();
    session.set_paused(false).unwrap();
    let output = WorkRoot::open(root.join("state/output")).unwrap();
    let directory = output.checked_directory().unwrap();
    let mut removed = 0;
    let result = session
        .claim_with_reclamation(
            &crate::config::Credentials::default(),
            |id| {
                removed += 1;
                if interrupt && removed == 2 {
                    fs::remove_file(
                        root.join("state/output")
                            .join(id.as_str())
                            .join("stdout.log"),
                    )
                    .unwrap();
                    std::process::exit(53);
                }
                crate::capture::remove_output(directory, id).map_err(|_| Error::Storage)
            },
            |_| unreachable!(),
        )
        .unwrap();
    assert!(matches!(result, Claim::Ready(_)));
    assert_eq!(removed, 2);
}

#[test]
fn interrupted_reclamation_blocks_backup_until_retry() {
    if let Some(root) = std::env::var_os(ROOT) {
        claim(Path::new(&root), true);
        panic!("Reclamation did not stop");
    }
    let fixture = Fixture::new();
    let path = fixture.path("state/state.db");
    let mut store = Store::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    let mut files = Vec::new();
    for _ in 0..2 {
        let (_, id) = fixture.queue(&mut store);
        db.execute("UPDATE runs SET dispatched=1, phase='completed', result='success', completed_at=1 WHERE run_id=?1", [&id]).unwrap();
        db.execute("INSERT INTO launches(run_id,start_state,cleanup_confirmed,log_bytes) VALUES(?1,'accepted',1,18)",[&id]).unwrap();
        let stdout = fixture.output_file(&id);
        let stderr = stdout.with_file_name("stderr.log");
        fs::write(&stderr, b"x").unwrap();
        files::set_private_file(&stderr).unwrap();
        files.push(stderr);
    }
    let (_, queued) = fixture.queue(&mut store);
    drop(store);
    drop(db);
    let config = fixture.path("rustward.toml");
    backup(&config, &fixture.path("before")).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "service::maintenance::tests::reclamation::interrupted_reclamation_blocks_backup_until_retry"])
        .env(ROOT,fixture.root.path())
        .status().unwrap();
    assert_eq!(status.code(), Some(53));
    assert!(!files[0].exists());
    assert!(files[1].exists());
    let charge = || {
        Connection::open(&path).unwrap().query_row(
        "SELECT sum(log_bytes) FROM launches JOIN runs USING(run_id) WHERE phase='completed'",
        [], |row| row.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(charge(), 36);
    assert_eq!(
        Store::open(&path)
            .unwrap()
            .run_state(&queued)
            .unwrap()
            .unwrap()
            .phase,
        RunPhase::Queued
    );
    let target = fixture.path("after");
    assert!(
        backup(&config, &target)
            .unwrap_err()
            .contains("retained output")
    );
    assert!(!target.exists());
    claim(fixture.root.path(), false);
    assert_eq!(charge(), 0);
    assert!(!files[1].exists());
    backup(&config, &target).unwrap();
    restore(&target, &fixture.path("held")).unwrap();
}
