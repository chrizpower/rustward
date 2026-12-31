use super::{Failure, LIMIT, SNAPSHOT, Stage, create};
use crate::{
    admission::{Error, maintenance, schema},
    installation,
    runtime::WorkRoot,
    safety::Safety,
    service::maintenance::recovery::streams,
    supervision::RunId,
};
use rusqlite::{
    Connection, OpenFlags, TransactionBehavior,
    backup::{Backup, StepResult},
};
use std::{
    fs, io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) const MAX_BYTES: u64 = 256 * 1024 * 1024;
const RESERVE: u64 = 64 * 1024 * 1024;
const STEP_BYTES: u64 = 256 * 1024;

#[derive(Clone)]
struct Budget {
    deadline: Instant,
    stop: Arc<AtomicBool>,
    safety: Safety,
}

impl Budget {
    fn check(&self) -> Result<(), Failure> {
        if self.stop.load(Ordering::Acquire) || self.safety.failed() {
            Err(Failure::Interrupted)
        } else if Instant::now() >= self.deadline {
            Err(Failure::Deadline)
        } else {
            Ok(())
        }
    }
}

fn capacity(bytes: u64, available: u64) -> Result<(), Failure> {
    if bytes > MAX_BYTES || bytes + RESERVE > available {
        return Err(Failure::Capacity);
    }
    Ok(())
}

fn copy(path: &Path, budget: &Budget) -> Result<Connection, Failure> {
    let source = schema::connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.busy_timeout(Duration::ZERO)?;
    if source.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))? != "delete" {
        return Err(Failure::Storage);
    }
    let page_size =
        u64::from(source.pragma_query_value(None, "page_size", |row| row.get::<_, u32>(0))?);
    let space = rustix::fs::statvfs(path).map_err(io::Error::from)?;
    let available = space.f_bavail.saturating_mul(space.f_frsize);
    capacity(path.metadata()?.len(), available)?;

    let target = path.with_file_name(SNAPSHOT);
    create(&target)?;
    let mut db = schema::writer(&target)?;
    let backup = Backup::new(&source, &mut db)?;
    let pages = (STEP_BYTES / page_size) as i32;
    // Writers can restart the backup. Limit all copied pages, including retries.
    for _ in 0..(2 * MAX_BYTES / STEP_BYTES) {
        budget.check()?;
        let step = backup.step(pages)?;
        capacity(backup.progress().pagecount as u64 * page_size, available)?;
        match step {
            StepResult::Done => {
                drop(backup);
                return Ok(db);
            }
            StepResult::More => std::thread::yield_now(),
            StepResult::Busy | StepResult::Locked => return Err(Failure::Busy),
            _ => return Err(Failure::Storage),
        }
    }
    Err(Failure::Busy)
}

fn retained(path: &Path, id: &str, charged_before: bool) -> Result<bool, Failure> {
    // Retention removes files before commit. Wait for a later scan if a writer
    // can still be between the removal and the change to the retained count.
    let mut db = schema::writer(path)?;
    db.busy_timeout(Duration::ZERO)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let charged = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM launches WHERE run_id=?1 AND (log_bytes>0 OR NOT ?2))",
        rusqlite::params![id, charged_before],
        |r| r.get(0),
    )?;
    tx.commit()?;
    Ok(charged)
}

fn output(path: &Path, db: &Connection, budget: &Budget) -> Result<(), Failure> {
    let output = WorkRoot::open(path.with_file_name("output")).map_err(|_| Failure::Storage)?;
    let dir = output.checked_directory().map_err(|_| Failure::Storage)?;
    let mut query = db.prepare(
        "SELECT run_id, log_bytes, phase='completed', output_evidence
         FROM launches JOIN runs USING(run_id)",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        budget.check()?;
        let id: String = row.get(0)?;
        let limit = u64::try_from(row.get::<_, i64>(1)?).map_err(|_| Failure::Storage)?;
        let completed = row.get(2)?;
        let evidence: Option<String> = row.get(3)?;
        let result = streams(dir, &id).and_then(|files| {
            maintenance::check_streams(limit, completed, evidence.as_deref(), files)
        });
        match result {
            Ok(()) => {}
            Err(Error::OutputUnavailable) if !retained(path, &id, limit > 0)? => {}
            Err(error) => return Err(error.into()),
        }
    }
    directories(path, db, &output, budget)
}

fn directories(
    path: &Path,
    db: &Connection,
    output: &WorkRoot,
    budget: &Budget,
) -> Result<(), Failure> {
    use rustix::fs::OFlags;
    let root = output.checked_directory().map_err(|_| Failure::Storage)?;
    let query = "SELECT EXISTS(SELECT 1 FROM launches WHERE run_id=?1)";
    let mut launches = db.prepare(query)?;
    let live = schema::connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    live.busy_timeout(Duration::ZERO)?;
    for run in fs::read_dir(output.path())? {
        budget.check()?;
        let run = run?;
        let name = run.file_name();
        let id =
            RunId::new(name.to_str().ok_or(Failure::Storage)?).map_err(|_| Failure::Storage)?;
        // A run can start after the snapshot, or expire after read_dir.
        let known = launches.query_row([id.as_str()], |row| row.get::<_, bool>(0))?
            || live.query_row(query, [id.as_str()], |row| row.get::<_, bool>(0))?;
        match installation::open(root, Path::new(&name), OFlags::DIRECTORY | OFlags::PATH) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Ok(_) if known => {}
            _ => return Err(Failure::Storage),
        }
        let entries = match fs::read_dir(run.path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        for file in entries {
            let name = file?.file_name();
            if name != "stdout.log" && name != "stderr.log" {
                return Err(Failure::Storage);
            }
        }
    }
    Ok(())
}

pub(super) fn verify(
    path: &Path,
    safety: &Safety,
    stop: &Arc<AtomicBool>,
    mut progress: impl FnMut(Stage, u64) -> io::Result<()>,
) -> Result<(), Failure> {
    let budget = Budget {
        deadline: Instant::now() + LIMIT,
        stop: stop.clone(),
        safety: safety.clone(),
    };
    let id = installation::identity(path)?;
    progress(Stage::Snapshot, 0)?;
    budget.check()?;
    let mut db = copy(path, &budget)?;
    let guard = budget.clone();
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();
    db.progress_handler(
        1000,
        Some(move || {
            let abort = guard.check().is_err();
            if abort {
                flag.store(true, Ordering::Release);
            }
            abort
        }),
    )?;
    let mut check = || -> Result<(), Failure> {
        progress(Stage::Integrity, 0)?;
        budget.check()?;
        schema::check(&db, &id)?;
        maintenance::check_database(&db)?;
        progress(Stage::Records, 0)?;
        budget.check()?;
        let mut count = 0;
        let mut saved = Instant::now();
        schema::verify_records_with(&db, true, |_, _| {
            count += 1;
            if budget.check().is_err() {
                cancelled.store(true, Ordering::Release);
                return Err(Error::Closed);
            }
            if saved.elapsed() >= Duration::from_secs(1) {
                progress(Stage::Records, count).map_err(|_| Error::Storage)?;
                saved = Instant::now();
            }
            Ok(())
        })?;
        if !db.query_row(
            "SELECT phase='released' FROM restore_control WHERE id=1",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Failure::Storage);
        }
        progress(Stage::Output, count)?;
        budget.check()?;
        output(path, &db, &budget)?;
        budget.check()
    };
    let result = check();
    if cancelled.load(Ordering::Acquire) {
        budget.check()?;
    }
    result
}

#[test]
fn capacity_preserves_the_reserve_and_limits_snapshot_growth() {
    assert_eq!(capacity(MAX_BYTES, MAX_BYTES + RESERVE), Ok(()));
    assert_eq!(capacity(MAX_BYTES + 1, u64::MAX), Err(Failure::Capacity));
    assert_eq!(
        capacity(MAX_BYTES, MAX_BYTES + RESERVE - 1),
        Err(Failure::Capacity)
    );
    let budget = Budget {
        deadline: Instant::now(),
        stop: Arc::default(),
        safety: Safety::default(),
    };
    assert_eq!(budget.check(), Err(Failure::Deadline));
}
