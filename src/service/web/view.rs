use std::{
    fs::File,
    io,
    os::unix::fs::{FileExt, MetadataExt},
};

use rusqlite::{OptionalExtension, params};
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use serde_json::{Value, json};

use crate::{
    admission::{Error, Store, storage},
    config::Config,
    runtime::WorkRoot,
    supervision::RunId,
};

pub(super) fn runs(
    store: &mut Store,
    config: &Config,
    before: Option<i64>,
    queued: bool,
    unfinished: bool,
) -> Result<Value, Error> {
    store.perform(|db| {
        let mut query = db
            .prepare(
                "SELECT sequence,runs.run_id,task_id,phase,result,schedule_id,due_ms,runtime_id,
                    dispatched_at,completed_at,coalesce(review_required,0),admitted_at,json_extract(CAST(task_snapshot AS TEXT),'$.repository.branch'),repository_commit
             FROM runs LEFT JOIN occurrences USING(run_id) LEFT JOIN launches USING(run_id)
             WHERE sequence<?1 AND (?2=0 OR phase='queued') AND (?3=0 OR phase!='completed')
             ORDER BY sequence DESC LIMIT 20",
            )
            .map_err(storage)?;
        let rows = query
            .query_map(params![before.unwrap_or(i64::MAX), queued, unfinished], |row| {
                let task_id: String = row.get(2)?;
                Ok(json!({
                    "sequence": row.get::<_, i64>(0)?,
                    "run_id": row.get::<_, String>(1)?,
                    "task_definition_available": config.task_ids().any(|id| id == task_id),
                    "task_id": task_id,
                    "phase": row.get::<_, String>(3)?,
                    "result": row.get::<_, Option<String>>(4)?,
                    "schedule_id": row.get::<_, Option<String>>(5)?,
                    "due_ms": row.get::<_, Option<i64>>(6)?,
                    "runtime_id": row.get::<_, String>(7)?,
                    "dispatched_ms": row.get::<_, Option<i64>>(8)?,
                    "completed_ms": row.get::<_, Option<i64>>(9)?,
                    "review_required": row.get::<_, bool>(10)?,
                    "admitted_ms": row.get::<_, Option<i64>>(11)?,
                    "repository_branch": row.get::<_, Option<String>>(12)?,
                    "repository_commit": row.get::<_, Option<String>>(13)?,
                }))
            })
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        Ok(json!(rows))
    })
}

pub(super) fn run_branch(store: &mut Store, id: &str) -> Result<Option<String>, Error> {
    store.perform(|db|db.query_row("SELECT json_extract(CAST(task_snapshot AS TEXT),'$.repository.branch') FROM runs WHERE run_id=?1",[id],|r|r.get(0)).map_err(storage))
}

pub(super) fn run_inputs(store: &mut Store, id: &str) -> Result<Option<String>, Error> {
    store.perform(|db| {
        db.query_row(
            "SELECT submitted_inputs FROM runs WHERE run_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)
    })
}

pub(super) fn run_task_definition(store: &mut Store, id: &RunId) -> Result<String, Error> {
    store.perform(|db| {
        let snapshot: Vec<u8> = db
            .query_row(
                "SELECT task_snapshot FROM runs WHERE run_id=?1",
                [id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)?
            .ok_or(Error::InvalidInputs)?;
        let definition: Value = serde_json::from_slice(&snapshot).map_err(|_| Error::Storage)?;
        serde_json::to_string_pretty(&definition).map_err(|_| Error::Storage)
    })
}

pub(super) fn schedule(store: &mut Store, id: &str) -> Result<(bool, i64, Option<i64>), Error> {
    store.perform(|db| {
        db.query_row(
            "SELECT state.paused OR control.paused, state.checkpoint_ms,
             (SELECT max(due_ms) FROM occurrences WHERE schedule_id=?1)
             FROM schedule_state state CROSS JOIN schedule_control control WHERE state.schedule_id=?1",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).map_err(storage)
    })
}

pub(super) fn output(root: &WorkRoot, id: &RunId, out: u64, err: u64) -> Result<Value, io::Error> {
    let root = root
        .checked_directory()
        .map_err(|_| io::Error::other("log root changed"))?;
    let open = |name: &str| {
        openat2(
            root,
            format!("{}/{name}", id.as_str()),
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
    };
    let read = |name, offset: u64| -> io::Result<Value> {
        let file = match open(name) {
            Ok(file) => File::from(file),
            Err(rustix::io::Errno::NOENT) => return Ok(Value::Null),
            Err(error) => return Err(error.into()),
        };
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.mode() & 0o7777 != 0o600
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.nlink() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let offset = offset.min(meta.len());
        let mut bytes = [0; 16_384];
        let read = file.read_at(&mut bytes, offset)?;
        Ok(
            json!({"next": offset + read as u64, "bytes": &bytes[..read], "more": offset + (read as u64) < meta.len()}),
        )
    };
    Ok(json!({"stdout":read("stdout.log", out)?, "stderr":read("stderr.log", err)?}))
}
