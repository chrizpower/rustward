use crate::{
    admission::{Error, Store, storage},
    config::Config,
    supervision::RunId,
};
use rusqlite::{Row, params_from_iter, types::Value as Param};
use serde_json::{Value, json};

use super::page::Page;

pub(super) const COLUMNS: &str =
    "sequence,runs.run_id,task_id,phase,result,schedule_id,due_ms,runtime_id,
    dispatched_at,completed_at,coalesce(review_required,0),admitted_at,
    json_extract(CAST(task_snapshot AS TEXT),'$.repository.branch'),repository_commit,task_label";
pub(super) const SOURCE: &str =
    "run_details AS runs LEFT JOIN occurrences USING(run_id) LEFT JOIN launches USING(run_id)";

pub(super) fn run_row(row: &Row<'_>, config: &Config, observed_ms: i64) -> rusqlite::Result<Value> {
    let task_id: String = row.get(2)?;
    let sequence: i64 = row.get(0)?;
    Ok(json!({
        "sequence": sequence,
        "observed_ms": observed_ms,
        "run_number": sequence.to_string(),
        "run_id": row.get::<_, String>(1)?,
        "task_definition_available": config.task_ids().any(|id| id == task_id),
        "task_id": task_id,
        "task_label": row.get::<_,String>(14)?,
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
}

const LATEST: &str = "coalesce(completed_at,dispatched_at,admitted_at,due_ms)";

#[derive(Default)]
struct Filter {
    clauses: Vec<String>,
    values: Vec<Param>,
}

impl Filter {
    fn add(&mut self, clause: impl Into<String>, value: impl Into<Param>) {
        self.clauses.push(clause.into());
        self.values.push(value.into());
    }

    fn apply(&mut self, page: &Page) -> Result<(), Error> {
        if RunId::new(&page.q).is_ok() {
            self.add("runs.run_id=?", page.q.clone());
            return Ok(());
        }
        let digits = page.q.strip_prefix('#').unwrap_or(&page.q);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            self.add("sequence=?", digits.parse::<i64>().unwrap_or(-1));
            return Ok(());
        }
        if !page.q.is_empty() {
            let n = self.values.len() + 1;
            self.add(
                format!(
                    "(instr(task_id,?{n}) OR instr(runs.run_id,?{n}) OR instr(schedule_id,?{n})
            OR instr(lower(task_label),?{n}))"
                ),
                page.q.clone(),
            );
        }
        if !page.task.is_empty() {
            self.add("task_id=?", page.task.clone());
        }
        if !page.result.is_empty() {
            self.add("result=?", page.result.clone());
        }
        if let Some(from) = page.from_ms {
            self.add(format!("{LATEST}>=?"), from);
        }
        if let Some(until) = page.until_ms {
            self.add(format!("{LATEST}<?"), until);
        }
        if !page.state.is_empty() {
            self.clauses.push(
                match page.state.as_str() {
                    "review" => "review_required=1",
                    "failed" => "result IN ('failure','timeout','interruption')",
                    "active" => "phase IN ('launching','running','cleaning_up')",
                    _ => return Err(Error::InvalidInputs),
                }
                .into(),
            );
        }
        if !page.trigger.is_empty() {
            self.clauses.push(
                match page.trigger.as_str() {
                    "manual" => "schedule_id IS NULL",
                    "scheduled" => "schedule_id IS NOT NULL",
                    _ => return Err(Error::InvalidInputs),
                }
                .into(),
            );
        }
        Ok(())
    }
}

pub(super) fn list(
    store: &mut Store,
    config: &Config,
    before: Option<i64>,
    queued: bool,
    unfinished: bool,
    page: Option<Page>,
) -> Result<Value, Error> {
    let observed = crate::admission::utc_ms()?;
    let paged = page.is_some();
    let mut page = page.unwrap_or_default();
    page.validate()?;
    page.q = page.q.trim().to_ascii_lowercase();
    let mut filter = Filter::default();
    if queued {
        filter.clauses.push("phase='queued'".into());
    }
    if unfinished {
        filter.clauses.push("phase!='completed'".into());
    }
    if let Some(before) = before {
        filter.add("sequence<?", before);
    }
    filter.apply(&page)?;
    let mut source = SOURCE.to_string();
    if !filter.clauses.is_empty() {
        source.push_str(" WHERE ");
        source.push_str(&filter.clauses.join(" AND "));
    }
    let order = match page.sort.as_str() {
        "" | "number" => "sequence".into(),
        "task" => "task_id".into(),
        "latest" => LATEST.into(),
        "completed" => "completed_at".into(),
        "duration" if queued => {
            format!("CASE WHEN admitted_at<={observed} THEN {observed}-admitted_at END")
        }
        "duration" => {
            let end =
                format!("(CASE WHEN phase='completed' THEN completed_at ELSE {observed} END)");
            format!("CASE WHEN dispatched_at<={end} THEN {end}-dispatched_at END")
        }
        _ => return Err(Error::InvalidInputs),
    };
    let direction = if page.desc.unwrap_or(!paged || !queued) {
        "DESC"
    } else {
        "ASC"
    };
    let limit = if paged { page.limit() } else { 20 };
    store.perform(|db| {
        let total = if !paged {
            0
        } else if filter.clauses.is_empty() {
            db.query_row("SELECT count(*) FROM runs", [], |row| row.get(0))
                .map_err(storage)?
        } else {
            db.query_row(
                &format!("SELECT count(*) FROM {source}"),
                params_from_iter(&filter.values),
                |row| row.get::<_, i64>(0),
            )
            .map_err(storage)?
        };
        if paged && page.offset >= total {
            return Ok(json!({"items":[],"total":total}));
        }
        let mut query = db
            .prepare(&format!(
                "SELECT {COLUMNS} FROM {source}
            ORDER BY {order} {direction} NULLS LAST, sequence DESC LIMIT {limit} OFFSET {}",
                page.offset
            ))
            .map_err(storage)?;
        let items = query
            .query_map(params_from_iter(&filter.values), |row| {
                run_row(row, config, observed)
            })
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        Ok(if paged {
            json!({"items":items,"total":total})
        } else {
            Value::Array(items)
        })
    })
}
