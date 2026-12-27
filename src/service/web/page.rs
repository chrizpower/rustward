use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use super::{runs, view::next_due};
use crate::{
    admission::{Error, Store, storage, utc_ms},
    config::Config,
};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Page {
    pub offset: i64,
    pub limit: Option<u16>,
    pub q: String,
    pub task: String,
    pub state: String,
    pub result: String,
    pub trigger: String,
    pub from_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub sort: String,
    pub desc: Option<bool>,
}

impl Page {
    pub fn validate(&self) -> Result<(), Error> {
        if self.offset < 0
            || self.q.chars().count() > 512
            || !matches!(self.limit, None | Some(25 | 50 | 100))
            || !matches!(
                self.result.as_str(),
                "" | "success" | "failure" | "timeout" | "interruption" | "cancellation"
            )
        {
            return Err(Error::InvalidInputs);
        }
        Ok(())
    }

    pub fn limit(&self) -> usize {
        usize::from(self.limit.unwrap_or(25))
    }

    fn matches_text(&self, id: &str, label: &str) -> bool {
        id.contains(&self.q) || label.to_lowercase().contains(&self.q)
    }
}

fn compare<T: Ord>(a: Option<T>, b: Option<T>, desc: bool) -> std::cmp::Ordering {
    match (a, b) {
        (Some(a), Some(b)) if desc => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

pub(super) fn tasks(
    store: &mut Store,
    config: &Config,
    matchers: &[(croner::Cron, Vec<u8>)],
    after: &str,
    page: Option<Page>,
) -> Result<Value, Error> {
    let now = utc_ms()?;
    let paged = page.is_some();
    let mut page = page.unwrap_or_default();
    page.validate()?;
    page.q = page.q.trim().to_lowercase();
    if !matches!(page.sort.as_str(), "" | "id" | "last")
        || !matches!(page.state.as_str(), "" | "scheduled" | "unscheduled")
        || !page.trigger.is_empty()
        || page.from_ms.is_some()
        || page.until_ms.is_some()
    {
        return Err(Error::InvalidInputs);
    }
    let scheduled: HashSet<_> = config.schedules().iter().map(|s| s.task()).collect();
    let mut cards: HashMap<_, _> = config
        .task_cards()
        .filter(|card| {
            card.id > after
                && (page.task.is_empty() || page.task == card.id)
                && page.matches_text(card.id, card.label)
        })
        .filter(|card| {
            page.state.is_empty() || scheduled.contains(card.id) == (page.state == "scheduled")
        })
        .map(|card| (card.id, (card, None)))
        .collect();
    store.perform(|db| {
        if paged && !cards.is_empty() {
            let mut query = db
                .prepare(
                    "SELECT task_id,sequence,result FROM runs
                    WHERE sequence IN (SELECT max(sequence) FROM runs GROUP BY task_id)",
                )
                .map_err(storage)?;
            let mut rows = query.query([]).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                let id: String = row.get(0).map_err(storage)?;
                if let Some((_, last)) = cards.get_mut(id.as_str()) {
                    let result: Option<String> = row.get(2).map_err(storage)?;
                    if page.result.is_empty() || result.as_ref() == Some(&page.result) {
                        *last = Some(row.get::<_, i64>(1).map_err(storage)?);
                    }
                }
            }
        }
        let mut cards: Vec<_> = cards
            .into_values()
            .filter(|(_, last)| page.result.is_empty() || last.is_some())
            .collect();
        let desc = page.desc.unwrap_or(false);
        cards.sort_unstable_by(|(a, x), (b, y)| {
            if page.sort == "last" {
                compare(*x, *y, desc).then(a.id.cmp(b.id))
            } else {
                compare(Some(a.id), Some(b.id), desc)
            }
        });
        let total = cards.len();
        let mut state = db
            .prepare("SELECT paused,checkpoint_ms FROM schedule_state WHERE schedule_id=?1")
            .map_err(storage)?;
        let mut run = db
            .prepare(&format!(
                "SELECT {} FROM {} WHERE sequence=?1",
                runs::COLUMNS,
                runs::SOURCE
            ))
            .map_err(storage)?;
        let mut items = Vec::new();
        for (task, last) in
            cards
                .into_iter()
                .skip(page.offset as usize)
                .take(if paged { page.limit() } else { 20 })
        {
            let mut count = 0;
            let mut enabled = 0;
            let mut next = None;
            for (schedule, (matcher, _)) in config.schedules().iter().zip(matchers) {
                if task.id != schedule.task() {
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
            let mut card = json!(task);
            card["schedules"] = json!({"count":count,"enabled":enabled,"next_ms":next});
            if paged {
                card["last_run"] = match last {
                    Some(sequence) => run
                        .query_row([sequence], |row| runs::run_row(row, config, now))
                        .map_err(storage)?,
                    None => Value::Null,
                };
            }
            items.push(card);
        }
        Ok(if paged {
            json!({"items":items,"total":total})
        } else {
            Value::Array(items)
        })
    })
}

#[derive(Serialize)]
struct Schedule<'a> {
    id: &'a str,
    task_id: &'a str,
    cron: &'a str,
    paused: bool,
    individually_paused: bool,
    next_ms: Option<i64>,
    last_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gap: Option<bool>,
}

const SCHEDULE_STATE: &str = "
    SELECT state.paused, control.paused, state.checkpoint_ms,
        (SELECT max(due_ms) FROM occurrences WHERE schedule_id=?1),
        CASE WHEN ?4 THEN EXISTS(
            SELECT 1 FROM occurrences
            WHERE schedule_id=?1 AND due_ms BETWEEN ?2 AND ?3 AND decision!='admitted'
        ) ELSE 0 END,
        CASE WHEN ?4 THEN EXISTS(
            SELECT 1 FROM schedule_gaps
            WHERE schedule_id=?1 AND through_ms BETWEEN ?2 AND ?3
            AND reason!='first_installation' AND missed_count IS NOT 0
        ) ELSE 0 END
    FROM schedule_state state CROSS JOIN schedule_control control WHERE state.schedule_id=?1";

pub(super) fn schedules(
    store: &mut Store,
    config: &Config,
    matchers: &[(croner::Cron, Vec<u8>)],
    after: &str,
    task: Option<&str>,
    page: Option<Page>,
) -> Result<Value, Error> {
    let now = utc_ms()?;
    let week_start = now - 7 * 24 * 60 * 60_000;
    let paged = page.is_some();
    let mut page = page.unwrap_or_default();
    page.validate()?;
    page.q = page.q.trim().to_lowercase();
    if !matches!(page.sort.as_str(), "" | "id" | "task" | "last" | "next")
        || !matches!(
            page.state.as_str(),
            "" | "enabled" | "paused" | "skipped" | "gap"
        )
        || !page.result.is_empty()
        || !page.trigger.is_empty()
    {
        return Err(Error::InvalidInputs);
    }
    let labels: HashMap<_, _> = config.task_cards().map(|t| (t.id, t.label)).collect();
    store.perform(|db| {
        let mut query = db.prepare(SCHEDULE_STATE).map_err(storage)?;
        let mut rows = Vec::new();
        for (s, (matcher, _)) in config.schedules().iter().zip(matchers) {
            if s.id() <= after
                || task.is_some_and(|t| t != s.task())
                || (!page.task.is_empty() && page.task != s.task())
                || (!s.id().contains(&page.q) && !page.matches_text(s.task(), labels[s.task()]))
            {
                continue;
            }
            let (individual, global, checkpoint, last, skipped, gap) = query
                .query_row(params![s.id(), week_start, now, paged], |row| {
                    Ok((
                        row.get::<_, bool>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get::<_, bool>(4)?,
                        row.get::<_, bool>(5)?,
                    ))
                })
                .map_err(storage)?;
            let include = match page.state.as_str() {
                "enabled" => !individual,
                "paused" => individual,
                "skipped" => skipped,
                "gap" => gap,
                _ => true,
            };
            if !include {
                continue;
            }
            let next = next_due(matcher, now, checkpoint)?;
            if page
                .from_ms
                .is_some_and(|from| next.is_none_or(|ms| ms < from))
                || page
                    .until_ms
                    .is_some_and(|until| next.is_none_or(|ms| ms >= until))
            {
                continue;
            }
            rows.push(Schedule {
                id: s.id(),
                task_id: s.task(),
                cron: s.cron(),
                paused: individual || global,
                individually_paused: individual,
                next_ms: next,
                last_ms: last,
                skipped: paged.then_some(skipped),
                gap: paged.then_some(gap),
            });
            if !paged && rows.len() == 20 {
                break;
            }
        }
        if !paged {
            return Ok(json!(rows));
        }
        let desc = page.desc.unwrap_or(false);
        rows.sort_unstable_by(|a, b| {
            match page.sort.as_str() {
                "last" => compare(a.last_ms, b.last_ms, desc),
                "next" => compare(a.next_ms, b.next_ms, desc),
                "task" => compare(Some(a.task_id), Some(b.task_id), desc),
                _ => compare(Some(a.id), Some(b.id), desc),
            }
            .then(a.id.cmp(b.id))
        });
        let total = rows.len();
        let items: Vec<_> = rows
            .into_iter()
            .skip(page.offset as usize)
            .take(page.limit())
            .collect();
        Ok(json!({"total":total,"items":items}))
    })
}
