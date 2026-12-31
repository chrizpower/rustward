use super::*;
use crate::{capture, installation};
use std::{
    fs::File,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink},
    path::PathBuf,
};

struct Fixture {
    root: tempfile::TempDir,
    store: Store,
    path: PathBuf,
    proof: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = private_directory();
        let path = root.path().join("state.db");
        let proof = root.path().join("maintenance/output-cleanup");
        let store = Store::initialize(&path).unwrap();
        Self {
            root,
            store,
            path,
            proof,
        }
    }

    fn complete(&mut self) -> PathBuf {
        let id = admit(self.root.path(), &mut self.store, "");
        let db = &self.store.connection;
        db.execute(
            "UPDATE runs SET dispatched=1,phase='completed',result='success',
             dispatched_at=1,completed_at=2 WHERE run_id=?1",
            [id.as_str()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO launches(run_id,start_state,cleanup_confirmed,log_bytes)
             VALUES(?1,'accepted',1,3)",
            [id.as_str()],
        )
        .unwrap();
        let dir = self.root.path().join("output").join(id.as_str());
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        for (name, data) in [("stdout.log", "12"), ("stderr.log", "3")] {
            File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dir.join(name))
                .unwrap()
                .write_all(data.as_bytes())
                .unwrap();
        }
        dir
    }

    fn interrupt(&mut self) {
        let _owner = installation::lock(&self.path).unwrap();
        let result = self.store.expire(2, |_| {
            assert!(self.proof.exists());
            Err(Error::Storage)
        });
        assert_eq!(result, Err(Error::Storage));
        assert!(self.proof.exists());
    }

    fn charges(&self) -> Vec<i64> {
        self.store
            .connection
            .prepare("SELECT log_bytes FROM launches ORDER BY rowid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
}

#[test]
fn replay_checks_the_whole_batch_before_any_removal() {
    for damage in [
        "same size",
        "overwrite",
        "length",
        "extra",
        "symlink",
        "order",
        "directory",
        "charge",
        "review",
        "completion",
        "signature",
        "large",
        "short",
        "two records",
    ] {
        let mut f = Fixture::new();
        let first = f.complete();
        let last = f.complete();
        f.interrupt();
        let file = last.join("stderr.log");
        let db = &f.store.connection;
        match damage {
            "same size" => {
                let saved = f.root.path().join("saved");
                fs::rename(&file, &saved).unwrap();
                fs::copy(saved, file).unwrap();
            }
            "overwrite" => fs::write(file, b"4").unwrap(),
            "length" => fs::write(file, b"123").unwrap(),
            "extra" => fs::write(last.join("unexpected"), b"file").unwrap(),
            "symlink" => {
                fs::remove_file(&file).unwrap();
                symlink(first.join("stderr.log"), file).unwrap();
            }
            "order" => fs::remove_file(last.join("stdout.log")).unwrap(),
            "directory" => {
                fs::rename(&last, f.root.path().join("saved")).unwrap();
                fs::DirBuilder::new().mode(0o700).create(last).unwrap();
            }
            "charge" => db
                .execute_batch("UPDATE launches SET log_bytes=1 WHERE rowid=2")
                .unwrap(),
            "review" => db
                .execute_batch("UPDATE launches SET review_required=1 WHERE rowid=2")
                .unwrap(),
            "completion" => db
                .execute_batch("UPDATE runs SET completed_at=3 WHERE sequence=2")
                .unwrap(),
            "signature" => {
                let mut bytes = fs::read(&f.proof).unwrap();
                bytes[0] ^= 1;
                fs::write(&f.proof, bytes).unwrap();
            }
            "large" => File::options()
                .write(true)
                .open(&f.proof)
                .unwrap()
                .set_len(32769)
                .unwrap(),
            "short" => fs::write(&f.proof, b"partial").unwrap(),
            "two records" => {
                fs::copy(&f.proof, f.proof.with_extension("pending")).unwrap();
            }
            _ => unreachable!(),
        }
        let before = f.charges();
        let _owner = installation::lock(&f.path).unwrap();
        let result = crate::admission::maintenance::cleanup::recover(&f.path, |_, _| {
            panic!("Accepted {damage}")
        });
        assert!(result.is_err(), "{damage}");
        assert_eq!(f.charges(), before);
        assert_eq!(fs::read(first.join("stdout.log")).unwrap(), b"12");
        assert!(f.proof.exists());
    }
}

#[test]
fn an_unsafe_staging_path_or_missing_acknowledgement_prevents_authorization() {
    for damage in ["path", "review", "lost output"] {
        let mut f = Fixture::new();
        let run = f.complete();
        match damage {
            "path" => symlink(&f.path, f.proof.with_extension("pending")).unwrap(),
            "review" => f
                .store
                .connection
                .execute_batch(
                    "UPDATE launches SET review_required=1; UPDATE launches SET review_required=0",
                )
                .unwrap(),
            "lost output" => fs::remove_file(run.join("stdout.log")).unwrap(),
            _ => unreachable!(),
        }
        let _owner = installation::lock(&f.path).unwrap();
        let result = f
            .store
            .expire(2, |_| panic!("Removed output despite {damage}"));
        assert_eq!(result, Err(Error::Storage));
        assert!(!f.proof.exists());
        assert_eq!(f.charges(), [3]);
        assert_eq!(fs::read(run.join("stderr.log")).unwrap(), b"3");
    }
}

#[test]
fn pressure_rechecks_capacity_after_a_full_batch() {
    let mut f = Fixture::new();
    let completed: Vec<_> = (0..34).map(|_| f.complete()).collect();
    let id = admit(f.root.path(), &mut f.store, "");
    let mut session = Session::open(
        &f.path,
        Limits {
            active_runs: 1,
            log_bytes_per_run: 100,
            retained_log_bytes: 103,
        },
    )
    .unwrap();
    session.set_paused(false).unwrap();
    let root = File::open(f.root.path().join("output")).unwrap();
    let mut removed = 0;
    let claim = session
        .claim_with_reclamation(
            &Default::default(),
            |run| {
                assert_eq!(completed[removed].file_name().unwrap(), run.as_str());
                assert!(f.proof.exists());
                if removed == 32 {
                    assert_eq!(f.charges()[..32], [0; 32]);
                }
                removed += 1;
                capture::remove_output(&root, run).map_err(|_| Error::Storage)
            },
            |_| unreachable!(),
        )
        .unwrap();
    let Claim::Ready(permit) = claim else {
        panic!()
    };
    assert_eq!(permit.launch().run_id, id);
    assert_eq!(removed, 33);
    assert_eq!(f.charges()[..33], [0; 33]);
    assert_eq!(f.charges()[33..], [3, 100]);
    assert!(completed[33].is_dir());
    assert!(!f.proof.exists());
}

#[test]
fn a_partial_write_cannot_authorize_removal() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    const CHILD: &str = "RUSTWARD_TEST_CLEANUP_WRITE";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new("/bin/sh")
            .args(["-c", r#"trap '' XFSZ && exec "$@""#, "cleanup"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "admission::maintenance::tests::cleanup::a_partial_write_cannot_authorize_removal",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        return;
    }

    let mut f = Fixture::new();
    let run = f.complete();
    let _owner = installation::lock(&f.path).unwrap();
    let original = getrlimit(Resource::Fsize);
    let mut limit = original;
    limit.current = Some(8);
    setrlimit(Resource::Fsize, limit).unwrap();
    let result = f
        .store
        .expire(2, |_| panic!("Removed output after a partial write"));
    setrlimit(Resource::Fsize, original).unwrap();
    assert_eq!(result, Err(Error::Storage));
    assert!(!f.proof.exists());
    let staging = f.proof.with_extension("pending");
    assert_eq!(fs::metadata(&staging).unwrap().len(), 8);
    crate::admission::maintenance::cleanup::recover(&f.path, |_, ids| {
        assert!(ids.is_empty());
        Ok(())
    })
    .unwrap();
    assert!(!staging.exists());
    assert_eq!(f.charges(), [3]);
    assert_eq!(fs::read(run.join("stdout.log")).unwrap(), b"12");
    assert_eq!(fs::read(run.join("stderr.log")).unwrap(), b"3");
}

#[test]
fn changed_execution_records_prevent_recovery() {
    for change in [
        "UPDATE launches SET output_failed=1",
        "UPDATE runs SET runtime_id='other'",
        "UPDATE launches SET start_state='uncertain'",
        "UPDATE runs SET dispatched_at=dispatched_at+1",
        "UPDATE launches SET stop_reason='storage'",
        "UPDATE launches SET launch_failure='work_storage'",
    ] {
        let mut f = Fixture::new();
        let run = f.complete();
        f.interrupt();
        let _owner = installation::lock(&f.path).unwrap();
        f.store.connection.execute_batch(change).unwrap();
        let result = crate::admission::maintenance::cleanup::recover(&f.path, |_, _| {
            panic!("Accepted {change}")
        });
        assert_eq!(result, Err(Error::Storage), "{change}");
        assert!(f.proof.exists());
        assert_eq!(f.charges(), [3]);
        assert_eq!(fs::read(run.join("stdout.log")).unwrap(), b"12");
        assert_eq!(fs::read(run.join("stderr.log")).unwrap(), b"3");
    }
}
