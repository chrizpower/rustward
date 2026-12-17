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
    let observed_ms = crate::admission::utc_ms()?;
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
                let sequence: i64 = row.get(0)?;
                Ok(json!({
                    "sequence": sequence,
                    "observed_ms": observed_ms,
                    "run_number": sequence.to_string(),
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

pub(super) fn add_run_number(store: &mut Store, item: &mut Value) -> Result<(), Error> {
    let id = item["run_id"].as_str().ok_or(Error::Storage)?;
    let number = store.perform(|db| {
        db.query_row("SELECT sequence FROM runs WHERE run_id=?1", [id], |row| {
            row.get::<_, i64>(0)
        })
        .optional()
        .map_err(storage)
    })?;
    item["run_number"] = json!(number.map(|n| n.to_string()));
    Ok(())
}

pub(super) fn run_details(
    store: &mut Store,
    id: &str,
    include_inputs: bool,
) -> Result<Value, Error> {
    store.perform(|db| {
        db.query_row(
            "SELECT sequence,task_id,admitted_at,dispatched_at,completed_at,
                    json_extract(CAST(task_snapshot AS TEXT),'$.repository.branch'),
                    CASE WHEN ?2 THEN submitted_inputs END
             FROM runs WHERE run_id=?1",
            params![id, include_inputs],
            |row| {
                Ok(json!({
                    "run_number": row.get::<_, i64>(0)?.to_string(),
                    "task_id": row.get::<_, String>(1)?,
                    "admitted_ms": row.get::<_, Option<i64>>(2)?,
                    "dispatched_ms": row.get::<_, Option<i64>>(3)?,
                    "completed_ms": row.get::<_, Option<i64>>(4)?,
                    "repository_branch": row.get::<_, Option<String>>(5)?,
                    "submitted_inputs": row.get::<_, Option<String>>(6)?,
                }))
            },
        )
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

pub(super) fn scheduling_paused(store: &mut Store) -> Result<bool, Error> {
    store.perform(|db| {
        db.query_row(
            "SELECT paused FROM schedule_control WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(storage)
    })
}

pub(super) fn next_due(
    matcher: &croner::Cron,
    now: i64,
    checkpoint: i64,
) -> Result<Option<i64>, Error> {
    let after =
        chrono::DateTime::from_timestamp_millis(now.max(checkpoint)).ok_or(Error::Storage)?;
    Ok(matcher
        .find_next_occurrence(&after, false)
        .ok()
        .map(|date| date.timestamp_millis()))
}

pub(super) fn tasks(
    store: &mut Store,
    config: &Config,
    matchers: &[(croner::Cron, Vec<u8>)],
    after: &str,
) -> Result<Value, Error> {
    let now = crate::admission::utc_ms()?;
    let mut cards = config.task_cards(after);
    store.perform(|db| {
        let mut state = db
            .prepare("SELECT paused,checkpoint_ms FROM schedule_state WHERE schedule_id=?1")
            .map_err(storage)?;
        for card in &mut cards {
            let mut count = 0;
            let mut enabled = 0;
            let mut next = None;
            for (schedule, (matcher, _)) in config.schedules().iter().zip(matchers) {
                if card["id"] != schedule.task() {
                    continue;
                }
                count += 1;
                let (paused, checkpoint): (bool, i64) = state
                    .query_row([schedule.id()], |row| Ok((row.get(0)?, row.get(1)?)))
                    .map_err(storage)?;
                if !paused {
                    enabled += 1;
                    if let Some(due) = next_due(matcher, now, checkpoint)? {
                        next = Some(next.map_or(due, |current: i64| current.min(due)));
                    }
                }
            }
            card["schedules"] = json!({"count":count,"enabled":enabled,"next_ms":next});
        }
        Ok(Value::Array(cards))
    })
}

pub(super) fn schedule(
    store: &mut Store,
    id: &str,
) -> Result<(bool, bool, i64, Option<i64>), Error> {
    store.perform(|db| {
        db.query_row(
            "SELECT state.paused, control.paused, state.checkpoint_ms,
             (SELECT max(due_ms) FROM occurrences WHERE schedule_id=?1)
             FROM schedule_state state CROSS JOIN schedule_control control WHERE state.schedule_id=?1",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).map_err(storage)
    })
}

pub(super) fn output(
    root: &WorkRoot,
    id: &RunId,
    out: u64,
    err: u64,
    stdout_tail: bool,
    stdout_history: Option<(u64, u64)>,
) -> Result<Value, io::Error> {
    let root = root
        .checked_directory()
        .map_err(|_| io::Error::other("output root changed"))?;
    let open = |name: &str| {
        openat2(
            root,
            format!("{}/{name}", id.as_str()),
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
    };
    let read = |name, offset: u64, tail: bool, history: Option<(u64, u64)>| -> io::Result<Value> {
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
        let mut bytes = [0; 16_384];
        let offset = if tail {
            meta.len().saturating_sub(bytes.len() as u64)
        } else {
            offset.min(meta.len())
        };
        let read = file.read_at(&mut bytes, offset)?;
        let next = offset + read as u64;
        let mut chunk = json!({"next": next, "bytes": &bytes[..read], "more": next < meta.len()});
        if let Some((start, end)) = history {
            // Keep room for both live streams in the bounded JSON response.
            let size = end.min(offset).saturating_sub(start).min(65_536);
            let mut earlier = vec![0; size as usize];
            file.read_exact_at(&mut earlier, start)?;
            chunk["history"] = json!(earlier);
        }
        Ok(chunk)
    };
    let mut streams = json!({});
    streams["stdout"] = read("stdout.log", out, stdout_tail, stdout_history)?;
    streams["stderr"] = read("stderr.log", err, false, None)?;
    Ok(streams)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn task_summary_uses_the_earliest_enabled_schedule_across_pages() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        std::fs::create_dir(path.join("tasks")).unwrap();
        std::fs::create_dir(path.join("schedules")).unwrap();
        std::fs::write(
            path.join("rustward.toml"),
            "version=2\n[storage]\nstate_database='state.db'\nlog_directory='logs'\n",
        )
        .unwrap();
        for task in ["manual", "scheduled"] {
            std::fs::write(path.join(format!("tasks/{task}.toml")),
                "label='Task'\nexecutable='/synthetic/task'\nworking_directory='/synthetic'\narguments=[]\ninputs=[]\n").unwrap();
        }
        for i in 0..21 {
            let minute = 21 - i;
            std::fs::write(
                path.join(format!("schedules/s{i:02}.toml")),
                format!("task='scheduled'\ncron='{minute} * * * *'\n"),
            )
            .unwrap();
        }
        let config = crate::config::load(path.join("rustward.toml")).unwrap();
        let matchers = crate::admission::schedule::matchers(&config);
        let mut store = Store::open(path.join("state.db")).unwrap();
        let checkpoint = chrono::DateTime::parse_from_rfc3339("2100-01-01T00:00:00Z")
            .unwrap()
            .timestamp_millis();
        store
            .activate_schedules(&config, &matchers, checkpoint)
            .unwrap();
        let page = tasks(&mut store, &config, &matchers, "").unwrap();
        assert_eq!(
            page[0]["schedules"],
            json!({"count":0,"enabled":0,"next_ms":null})
        );
        assert_eq!(
            page[1]["schedules"],
            json!({"count":21,"enabled":21,"next_ms":checkpoint+60_000})
        );
        store.pause_schedule(Some("s20"), true).unwrap();
        let page = tasks(&mut store, &config, &matchers, "manual").unwrap();
        assert_eq!(
            page[0]["schedules"],
            json!({"count":21,"enabled":20,"next_ms":checkpoint+120_000})
        );
    }

    #[test]
    fn tail_and_history_reads_are_bounded_and_do_not_overlap_live_output() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let output_root = WorkRoot::open(root.path()).unwrap();
        let id = RunId::new(&"a".repeat(64)).unwrap();
        let dir = root.path().join(id.as_str());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("stdout.log");
        let mut bytes = vec![b'a'; 100_000];
        bytes.extend([b'b'; 16_384]);
        std::fs::write(&path, &bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let read = |tail, history| {
            output(&output_root, &id, 116_384, 0, tail, history).unwrap()["stdout"].take()
        };
        let tail = read(true, None);
        assert_eq!(tail["next"], bytes.len());
        assert_eq!(tail["more"], false);
        assert_eq!(tail["bytes"], json!(&bytes[100_000..]));
        bytes.extend(b"new");
        std::fs::write(&path, &bytes).unwrap();
        let next = read(false, Some((0, 100_000)));
        assert_eq!(next["history"], json!(&bytes[..65_536]));
        assert_eq!(next["bytes"], json!(b"new"));
        assert_eq!(
            read(false, Some((65_536, 100_000)))["history"],
            json!(&bytes[65_536..100_000])
        );
        assert_eq!(read(false, Some((116_384, u64::MAX)))["history"], json!([]));
        std::fs::write(&path, b"short").unwrap();
        assert_eq!(read(true, None)["bytes"], json!(b"short"));
    }
}
