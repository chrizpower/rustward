use super::*;
use crate::config::SupervisorKind;
use rustix::fs::{FlockOperation, flock};
use std::{fs::File, os::unix::fs::OpenOptionsExt};

pub(crate) struct DispatchLock {
    file: File,
    pid: u32,
}

impl DispatchLock {
    pub(crate) fn acquire(file: File) -> rustix::io::Result<Self> {
        flock(&file, FlockOperation::NonBlockingLockExclusive)?;
        Ok(Self {
            file,
            pid: std::process::id(),
        })
    }

    #[cfg(test)]
    pub(crate) fn duplicate_file(&self) -> File {
        self.file.try_clone().unwrap()
    }
}

impl Drop for DispatchLock {
    fn drop(&mut self) {
        // A child can retain the open file description between fork and exec.
        if self.pid == std::process::id() {
            let _ = self.file.unlock();
        }
    }
}

impl Session {
    /// Acquire sole dispatch ownership and recover unfinished launch intents.
    /// Keep the database inode in place while any session or permit exists.
    pub fn open(path: impl AsRef<Path>, limits: Limits) -> Result<Self, Error> {
        Self::open_with_safety(path, limits, crate::safety::Safety::default())
    }

    pub fn open_with_safety(
        path: impl AsRef<Path>,
        limits: Limits,
        safety: crate::safety::Safety,
    ) -> Result<Self, Error> {
        Self::open_for(path, limits, safety, SupervisorKind::Systemd)
    }

    pub fn open_for(
        path: impl AsRef<Path>,
        limits: Limits,
        safety: crate::safety::Safety,
        supervisor: SupervisorKind,
    ) -> Result<Self, Error> {
        if limits.retained_log_bytes > i64::MAX as u64 || limits.log_bytes_per_run > i64::MAX as u64
        {
            return Err(Error::InvalidLimits);
        }
        let path = path.as_ref();
        if path == Path::new(":memory:") {
            safety.state_failed();
            return Err(Error::Storage);
        }
        let owner = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|_| {
                safety.state_failed();
                Error::Storage
            })?;
        let locked = DispatchLock::acquire(owner);
        check_path(path, supervisor)?;
        let owner = locked.map_err(|error| match error {
            rustix::io::Errno::WOULDBLOCK => Error::OwnerBusy,
            _ => {
                safety.fail();
                Error::Storage
            }
        })?;
        let mut store = Store::open_with_safety(path, safety.clone())?;
        store.perform(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            check(&transaction, supervisor)?;
            let held: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM restore_control WHERE phase!='released')",
                    [],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            if held {
                return Err(Error::Closed);
            }
            transaction
                .execute_batch(
                    "UPDATE launches SET review_required=1,
                     cleanup_confirmed=CASE WHEN start_possible=0 THEN 1 ELSE cleanup_confirmed END
                WHERE run_id IN
                (SELECT run_id FROM runs WHERE dispatched=1 AND phase!='completed');
                UPDATE runs SET phase='cleaning_up', result=COALESCE(result,'interruption')
                WHERE dispatched=1 AND phase!='completed';",
                )
                .map_err(storage)?;
            let invalid: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs LEFT JOIN launches USING(run_id)
                WHERE dispatched=1 AND phase!='completed' AND
                (phase!='cleaning_up' OR result IS NULL OR COALESCE(review_required,0)!=1))",
                    [],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            if invalid {
                return Err(Error::Storage);
            }
            transaction.commit().map_err(storage)
        })?;
        let mut active = BTreeMap::new();
        store.perform(|connection| {
            let mut statement = connection.prepare(
                "SELECT run_id,task_snapshot,start_possible FROM runs JOIN launches USING(run_id)
                 WHERE dispatched=1 AND phase!='completed'"
            ).map_err(storage)?;
            let rows = statement
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                })
                .map_err(storage)?;
            for row in rows {
                let (id, snapshot_bytes, start_possible) = row.map_err(storage)?;
                let task: TaskSnapshot =
                    serde_json::from_slice(&snapshot_bytes).map_err(|_| Error::Storage)?;
                let mut run = stopping::ActiveRun::recovered(Duration::from_secs(
                    task.cleanup_grace_seconds.into(),
                ));
                run.start_called = start_possible;
                active.insert(id, run);
            }
            Ok(())
        })?;
        let mut session = Self {
            supervisor,
            store,
            owner: Arc::new(owner),
            limits,
            checkouts: Arc::new(crate::repository::Protection::new(
                path.to_owned(),
                safety.clone(),
            )),
            safety,
            active,
        };
        for id in session.active.keys().cloned().collect::<Vec<_>>() {
            let record = session.record(&id)?.ok_or(Error::Storage)?;
            session.retain_record(&id, &record);
            if let Some(telemetry) = session.safety.telemetry() {
                telemetry.log(Event::new("run_recovered", "execution").run(&id));
            }
        }
        Ok(session)
    }
}

pub(crate) fn activate(store: &mut Store, selected: SupervisorKind) -> Result<bool, Error> {
    store.perform(|db| {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let paused = tx
            .query_row(
                "UPDATE dispatch_control
             SET paused=CASE WHEN supervisor!=?1 AND
                 NOT EXISTS(SELECT 1 FROM launches WHERE review_required=1)
                 THEN paused ELSE 1 END,
                 supervisor=?1
             WHERE id=1 RETURNING paused",
                [selected.name()],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if tx
            .execute("UPDATE issuer SET closed=0 WHERE id=1", [])
            .map_err(storage)?
            != 1
        {
            return Err(Error::Storage);
        }
        tx.commit().map_err(storage)?;
        Ok(paused)
    })
}

pub(super) fn parse(name: &str) -> Result<SupervisorKind, Error> {
    match name {
        "systemd" => Ok(SupervisorKind::Systemd),
        "native" => Ok(SupervisorKind::Native),
        _ => Err(Error::Storage),
    }
}

pub(crate) fn check_path(path: &Path, selected: SupervisorKind) -> Result<(), Error> {
    if !path.try_exists().map_err(|_| Error::Storage)? {
        return Ok(());
    }
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(storage)?;
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(storage)?;
    match version {
        3..=13 if selected != SupervisorKind::Systemd => {
            let unfinished: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE dispatched=1 AND phase!='completed')",
                    [],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            if unfinished {
                return Err(Error::RecoveryRequires(SupervisorKind::Systemd));
            }
            Ok(())
        }
        14 => check(&db, selected),
        _ => Ok(()),
    }
}

fn check(db: &rusqlite::Connection, selected: SupervisorKind) -> Result<(), Error> {
    let mismatch: Option<String> = db
        .query_row(
            "SELECT supervisor FROM launches JOIN runs USING(run_id)
         WHERE dispatched=1 AND phase!='completed' AND supervisor!=?1 LIMIT 1",
            [selected.name()],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    if let Some(name) = mismatch {
        return Err(Error::RecoveryRequires(parse(&name)?));
    }
    Ok(())
}

#[test]
fn a_duplicate_descriptor_cannot_keep_dispatch_locked_after_session_drop() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let session = Session::open(&path, Limits::default()).unwrap();
    let inherited = session.owner.duplicate_file();
    drop(session);
    let next = Session::open(&path, Limits::default()).unwrap();
    drop(inherited);
    assert!(matches!(
        Session::open(&path, Limits::default()),
        Err(Error::OwnerBusy)
    ));
    drop(next);
}

#[test]
fn a_child_cannot_unlock_the_parent_session() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let session = Session::open(&path, Limits::default()).unwrap();
    let inherited = DispatchLock {
        file: session.owner.duplicate_file(),
        pid: std::process::id() + 1,
    };
    drop(inherited);
    assert!(matches!(
        Session::open(&path, Limits::default()),
        Err(Error::OwnerBusy)
    ));
    drop(session);
    Session::open(&path, Limits::default()).unwrap();
}

#[test]
fn failed_activation_rolls_back_the_supervisor_change() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    activate(&mut store, SupervisorKind::Systemd).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER skip_open BEFORE UPDATE ON issuer BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert_eq!(
        activate(&mut store, SupervisorKind::Native),
        Err(Error::Storage)
    );
    let supervisor: String = db
        .query_row(
            "SELECT supervisor FROM dispatch_control WHERE id=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(supervisor, "systemd");
}
