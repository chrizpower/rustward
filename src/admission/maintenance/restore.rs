use super::{Error, Store, check_database, schema, storage};
use crate::{
    admission::utc_ms,
    config::{Delivery, Scope, TaskDefinition},
    supervision::RunId,
};
use rusqlite::{Connection, OptionalExtension, Row, Statement, params};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Decision {
    Keep,
    Cancel,
    Interrupt,
}

impl Decision {
    fn name(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Cancel => "cancel",
            Self::Interrupt => "interrupt",
        }
    }
}

pub(super) const INCONSISTENT: Error = Error::RestoreRefused(
    "Restore review is inconsistent. Check the restored state before release.",
);
const NOT_HELD: Error = Error::RestoreRefused("This installation is not awaiting restore review.");

struct Choices {
    decisions: &'static [Decision],
    refusal: &'static str,
}

fn choices(phase: &str, delivery: Option<Delivery>) -> Result<Choices, Error> {
    match phase {
        "queued" if delivery == Some(Delivery::Stdin) => Ok(Choices {
            decisions: &[Decision::Cancel],
            refusal: "One-time delivery cannot be kept. Cancel this run and request a new run after review.",
        }),
        "queued" => Ok(Choices {
            decisions: &[Decision::Keep, Decision::Cancel],
            refusal: "Use keep or cancel for this queued run.",
        }),
        "launching" | "running" | "cleaning_up" => Ok(Choices {
            decisions: &[Decision::Interrupt],
            refusal: "Use interrupt for an active run after confirming its original processes have stopped.",
        }),
        _ => Err(INCONSISTENT),
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct RestoreReview {
    run_id: String,
    task_id: Option<String>,
    task_label: Option<String>,
    original_phase: String,
    original_result: Option<String>,
    credential_delivery: Option<Delivery>,
    credential_scope: Option<Scope>,
    applicable_decisions: &'static [Decision],
    pub(super) decision: Option<String>,
    note: Option<String>,
    reviewed_at_ms: Option<i64>,
    #[serde(skip)]
    output_bytes: Option<i64>,
    #[serde(skip)]
    consistent: bool,
}

const REVIEWS: &str = "
    SELECT rr.run_id, task_id, task_label, original_phase, original_result,
           decision, note, reviewed_at, output_bytes,
           (original_phase='cleaning_up')=(original_result IS NOT NULL)
           AND (original_phase='queued')=(output_bytes IS NULL)
           AND (dispatched=1 OR dispatched_at IS NULL) AND output_evidence IS NULL
           AND CASE
                WHEN decision IS NULL OR decision='keep' THEN
                    phase=original_phase AND result IS original_result AND completed_at IS NULL
                    AND (original_phase='queued' OR output_bytes<=log_bytes)
                WHEN decision='cancel' THEN
                    phase='completed' AND result='cancellation' AND dispatched=0
                    AND completed_at=reviewed_at
                WHEN decision='interrupt' THEN
                    phase='completed' AND result='interruption' AND dispatched=1
                    AND completed_at=reviewed_at AND cleanup_confirmed=1
                    AND review_required=1 AND log_bytes=output_bytes
                ELSE 0
           END
    FROM restore_reviews rr LEFT JOIN runs USING(run_id) LEFT JOIN launches USING(run_id)
    WHERE generation=(SELECT generation FROM issuer WHERE id=1)";

fn read_review(row: &Row<'_>) -> rusqlite::Result<RestoreReview> {
    Ok(RestoreReview {
        run_id: row.get(0)?,
        task_id: row.get(1)?,
        task_label: row.get(2)?,
        original_phase: row.get(3)?,
        original_result: row.get(4)?,
        credential_delivery: None,
        credential_scope: None,
        applicable_decisions: &[],
        decision: row.get(5)?,
        note: row.get(6)?,
        reviewed_at_ms: row.get(7)?,
        output_bytes: row.get(8)?,
        consistent: row.get::<_, Option<bool>>(9)? == Some(true),
    })
}

fn review_query(db: &Connection) -> Result<Statement<'_>, Error> {
    db.prepare(&format!("{REVIEWS} AND rr.run_id=?1"))
        .map_err(storage)
}

pub(super) fn valid_note(note: &str) -> bool {
    !note.trim().is_empty() && note.len() <= 4096
}

impl RestoreReview {
    fn check(&mut self, task: &TaskDefinition, held: bool) -> Result<Choices, Error> {
        self.credential_scope = task.credential.as_ref().map(|c| c.scope);
        self.credential_delivery = task.credential.as_ref().map(|c| c.delivery);
        let choices = choices(&self.original_phase, self.credential_delivery)?;
        if held && !self.consistent {
            return Err(INCONSISTENT);
        }
        match self.decision.as_deref() {
            None if held && self.note.is_none() && self.reviewed_at_ms.is_none() => {
                self.applicable_decisions = choices.decisions;
            }
            Some(decision)
                if choices.decisions.iter().any(|d| d.name() == decision)
                    && self.note.as_deref().is_some_and(valid_note)
                    && self.reviewed_at_ms.is_some_and(|at| at >= 0) => {}
            _ => return Err(INCONSISTENT),
        }
        Ok(choices)
    }
}

fn held(db: &Connection) -> Result<bool, Error> {
    let (review, closed): (bool, bool) = db
        .query_row(
            "SELECT phase='review',closed=1 AND paused=1
             FROM restore_control CROSS JOIN issuer CROSS JOIN dispatch_control",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(storage)?;
    if review && !closed {
        return Err(INCONSISTENT);
    }
    Ok(review)
}

pub(super) fn review_generation(db: &Connection) -> Result<[u8; 32], Error> {
    use rusqlite::types::ValueRef;
    use sha2::{Digest, Sha256};

    let identity: [u8; 32] = db
        .query_row("SELECT identity FROM installation WHERE id=1", [], |r| {
            r.get(0)
        })
        .map_err(storage)?;
    let mut hash = Sha256::new_with_prefix(b"rustward-restore-generation-v1");
    hash.update(identity);
    // An interrupt advances evidence once through each of launch_evidence_update
    // and run_evidence_update. Compare the version from before that decision.
    let mut query = db
        .prepare(
            "SELECT rr.run_id,original_phase,original_result,output_bytes,
                task_revision,config_revision,task_label,runtime_id,repository_policy,
                admitted_at,dispatched_at,supervisor,start_state,start_possible,invocation,control_group,
                exit_kind,exit_value,stop_reason,output_failed,launch_failure,capture_setup_failure,
                repository_commit,repository_manifest,repository_failure,python_environment_version,
                repository_diagnostic,
                CASE WHEN decision='interrupt' THEN evidence_version-2 ELSE evidence_version END
         FROM restore_reviews rr JOIN runs USING(run_id) LEFT JOIN launches USING(run_id)
         WHERE generation=(SELECT generation FROM issuer WHERE id=1) ORDER BY rr.run_id",
        )
        .map_err(storage)?;
    let mut rows = query.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        for index in 0..row.as_ref().column_count() {
            match row.get_ref(index).map_err(storage)? {
                ValueRef::Null => hash.update([0]),
                ValueRef::Integer(value) => {
                    hash.update([1]);
                    hash.update(value.to_be_bytes());
                }
                ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                    hash.update([2]);
                    hash.update((bytes.len() as u64).to_be_bytes());
                    hash.update(bytes);
                }
                ValueRef::Real(_) => return Err(INCONSISTENT),
            }
        }
    }
    Ok(hash.finalize().into())
}

fn check_coverage(db: &Connection) -> Result<(), Error> {
    let expected: [u8; 32] = db
        .query_row("SELECT generation FROM issuer WHERE id=1", [], |r| r.get(0))
        .map_err(storage)?;
    if review_generation(db)? != expected {
        return Err(INCONSISTENT);
    }
    let invalid: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runs r WHERE phase!='completed' AND
             NOT EXISTS(SELECT 1 FROM restore_reviews
                 WHERE generation=(SELECT generation FROM issuer) AND run_id=r.run_id))
         OR EXISTS(SELECT 1 FROM restore_reviews rr WHERE generation=(SELECT generation FROM issuer)
             AND NOT EXISTS(SELECT 1 FROM runs WHERE run_id=rr.run_id))
         OR EXISTS(SELECT 1 FROM restore_reviews
             WHERE generation!=(SELECT generation FROM issuer) AND decision IS NULL)",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if invalid {
        return Err(INCONSISTENT);
    }
    Ok(())
}

fn verify_reviews(
    db: &Connection,
    all: bool,
    visit: impl Fn(&str, &RestoreReview) -> Result<(), Error>,
) -> Result<(), Error> {
    check_coverage(db)?;
    let mut query = review_query(db)?;
    let check = |id: &str, task: &TaskDefinition| {
        if let Some(mut review) = query
            .query_row([id], read_review)
            .optional()
            .map_err(storage)?
        {
            review.check(task, true)?;
            visit(id, &review)?;
        }
        Ok(())
    };
    if all {
        schema::verify_records_with(db, true, check)
    } else {
        schema::verify_reviewed(db, check)
    }
}

pub(crate) fn verify_hold(db: &Connection) -> Result<(), Error> {
    if held(db)? {
        verify_reviews(db, false, |_, _| Ok(()))?;
    }
    Ok(())
}

pub(crate) fn verify_all(db: &Connection) -> Result<(), Error> {
    if held(db)? {
        verify_reviews(db, true, |_, _| Ok(()))
    } else {
        schema::verify_records(db, true)
    }
}

impl Store {
    pub(crate) fn restore_reviews(&mut self) -> Result<Vec<RestoreReview>, Error> {
        self.perform(|db| {
            let tx = db.transaction().map_err(storage)?;
            let held = held(&tx)?;
            if held {
                check_coverage(&tx)?;
            }
            let mut reviews = tx
                .prepare(&format!("{REVIEWS} ORDER BY rr.run_id"))
                .map_err(storage)?
                .query_map([], read_review)
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            schema::verify_reviewed(&tx, |id, task| {
                if let Ok(index) = reviews.binary_search_by(|r| r.run_id.as_str().cmp(id)) {
                    reviews[index].check(task, held)?;
                }
                Ok(())
            })?;
            Ok(reviews)
        })
    }

    pub(crate) fn decide_restore(
        &mut self,
        id: &RunId,
        decision: Decision,
        note: &str,
    ) -> Result<(), Error> {
        if !valid_note(note) {
            return Err(Error::RestoreRefused(
                "Supply a nonblank review note of up to 4096 bytes.",
            ));
        }
        self.write(|tx| {
            if !held(tx)? {
                return Err(NOT_HELD);
            }
            let id = id.as_str();
            let mut review = review_query(tx)?
                .query_row([id], read_review)
                .optional()
                .map_err(storage)?
                .ok_or(Error::RestoreRefused(
                    "No restore review for this run. Check the run ID in state reviews.",
                ))?;
            if review.decision.is_some() {
                return Err(Error::RestoreRefused(
                    "A decision is already recorded. Check state reviews.",
                ));
            }
            let task = schema::verify_one(tx, id)?;
            let choices = review.check(&task, true)?;
            if !review.applicable_decisions.contains(&decision) {
                return Err(Error::RestoreRefused(choices.refusal));
            }
            let now = utc_ms()?;
            if decision == Decision::Interrupt {
                let changed = tx.execute(
                    "UPDATE launches SET cleanup_confirmed=1,review_required=1,log_bytes=?2
                     WHERE run_id=?1",
                    params![id, review.output_bytes],
                ).map_err(storage)?;
                if changed != 1 {
                    return Err(Error::Storage);
                }
            }
            let result = match decision {
                Decision::Keep => None,
                Decision::Cancel => Some("cancellation"),
                Decision::Interrupt => Some("interruption"),
            };
            if let Some(result) = result {
                let changed = tx.execute(
                    "UPDATE runs SET phase='completed',result=?2,completed_at=?3 WHERE run_id=?1",
                    params![id, result, now],
                ).map_err(storage)?;
                if changed != 1 {
                    return Err(Error::Storage);
                }
            }
            let changed = tx.execute(
                "UPDATE restore_reviews SET decision=?2,note=?3,reviewed_at=?4
                 WHERE run_id=?1 AND generation=(SELECT generation FROM issuer) AND decision IS NULL",
                params![id, decision.name(), note, now],
            ).map_err(storage)?;
            if changed != 1 {
                return Err(Error::Storage);
            }
            Ok(())
        })
    }

    pub(crate) fn release_restore(
        &mut self,
        retained_bytes: impl Fn(&RunId) -> Result<u64, Error>,
    ) -> Result<(), Error> {
        self.write(|tx| {
            if !held(tx)? {
                return Err(NOT_HELD);
            }
            check_database(tx)?;
            verify_reviews(tx, true, |id, review| {
                if review.decision.is_none() {
                    return Err(Error::InvalidTransition);
                }
                if let Some(expected) = review.output_bytes {
                    let run = RunId::new(id).map_err(|_| Error::Storage)?;
                    if retained_bytes(&run)?
                        != u64::try_from(expected).map_err(|_| Error::Storage)?
                    {
                        return Err(Error::OutputUnavailable);
                    }
                }
                Ok(())
            })?;
            if tx
                .execute(
                    "UPDATE restore_control SET phase='released' WHERE id=1 AND phase='review'",
                    [],
                )
                .map_err(storage)?
                != 1
            {
                return Err(Error::Storage);
            }
            Ok(())
        })
    }
}
