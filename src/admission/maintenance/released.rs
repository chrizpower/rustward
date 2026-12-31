use rusqlite::{Connection, OptionalExtension};

use super::{
    Error,
    restore::{INCONSISTENT, valid_note},
    storage,
};

pub(crate) fn verify_released(db: &Connection, full: bool) -> Result<(), Error> {
    let held = db
        .query_row(
            "SELECT phase='review' FROM restore_control WHERE id=1",
            [],
            |r| r.get::<_, bool>(0),
        )
        .map_err(storage)?;
    let scope = match (full, held) {
        (false, true) => return Ok(()),
        (false, false) => "rr.generation=(SELECT generation FROM issuer WHERE id=1)",
        (true, true) => "rr.generation!=(SELECT generation FROM issuer WHERE id=1)",
        (true, false) => "1",
    };
    let mut query = db.prepare(&format!(
        "SELECT rr.run_id, rr.note,
            (original_phase='cleaning_up')=(original_result IS NOT NULL)
            AND (original_phase='queued')=(output_bytes IS NULL)
            AND reviewed_at>=0 AND decision IS NOT NULL
            AND (r.run_id IS NULL OR CASE decision
                WHEN 'keep' THEN json_extract(t.instructions,'$.value.credential.delivery') IS NOT 'stdin'
                WHEN 'cancel' THEN r.phase='completed' AND result='cancellation'
                    AND dispatched=0 AND completed_at=reviewed_at
                WHEN 'interrupt' THEN r.phase='completed' AND result='interruption'
                    AND dispatched=1 AND completed_at=reviewed_at AND cleanup_confirmed=1
                    AND evidence_version>=2 AND output_evidence IS NULL
                    AND (log_bytes=output_bytes OR (review_required=0 AND log_bytes=0))
                ELSE 0 END),
            decision='interrupt' AND coalesce(review_required,0)=0, output_bytes,
            r.run_id IS NOT NULL
         FROM restore_reviews rr LEFT JOIN runs r USING(run_id)
            LEFT JOIN launches USING(run_id)
            LEFT JOIN task_revisions t USING(task_revision)
         WHERE {scope}"
    )).map_err(storage)?;
    let mut rows = query.query([]).map_err(storage)?;
    let mut acknowledged_interrupt = false;
    while let Some(row) = rows.next().map_err(storage)? {
        let note = row.get::<_, Option<String>>(1).map_err(storage)?;
        if !note.as_deref().is_some_and(valid_note)
            || row.get::<_, Option<bool>>(2).map_err(storage)? != Some(true)
        {
            return Err(INCONSISTENT);
        }
        if row.get::<_, Option<bool>>(3).map_err(storage)? == Some(true) {
            acknowledged_interrupt = true;
            if !full && row.get::<_, bool>(5).map_err(storage)? {
                let id: String = row.get(0).map_err(storage)?;
                verify_acknowledgement(db, &id, row.get(4).map_err(storage)?)?;
            }
        }
    }
    if full && acknowledged_interrupt {
        let missing:bool = db.query_row(
            "SELECT EXISTS(
                SELECT run_id, reviewed_at, output_bytes FROM restore_reviews LEFT JOIN launches USING(run_id)
                WHERE decision='interrupt' AND coalesce(review_required,0)=0
                EXCEPT
                SELECT json_extract(record,'$.review.run_id'),
                    json_extract(record,'$.review.times.completed_at_ms'),
                    json_extract(record,'$.review.launch.log_bytes')
                FROM acknowledgements WHERE json_extract(record,'$.review.state.result')='Interruption'
            )",[],|row|row.get(0)).map_err(storage)?;
        if missing {
            return Err(INCONSISTENT);
        }
    }
    Ok(())
}

fn verify_acknowledgement(db: &Connection, id: &str, bytes: i64) -> Result<(), Error> {
    let key: String = db
        .query_row(
            "SELECT acknowledgement_id FROM acknowledgements
         WHERE task_revision=(SELECT task_revision FROM runs WHERE run_id=?1)
            AND json_extract(record,'$.review.run_id')=?1",
            [id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?
        .ok_or(INCONSISTENT)?;
    let review = crate::review::read_acknowledgement(db, &key)?
        .ok_or(INCONSISTENT)?
        .review;
    if review.run_id != id
        || review.launch.log_bytes != u64::try_from(bytes).map_err(|_| INCONSISTENT)?
    {
        return Err(INCONSISTENT);
    }
    verify_acknowledged_run(db, &review)
}

pub(in crate::admission) fn verify_acknowledged_run(
    db: &Connection,
    review: &crate::review::Review,
) -> Result<(), Error> {
    let id = &review.run_id;
    let Some(state) = super::super::read_run_state(db, id)? else {
        return Ok(());
    };
    let mut launch = crate::dispatch::read_record(db, id)?.ok_or(Error::Storage)?;
    if launch.review_required {
        return Err(Error::Storage);
    }
    launch.review_required = true;
    if launch.log_bytes == 0 {
        launch.log_bytes = review.launch.log_bytes;
    }
    let matches: bool = db
        .query_row(
            "SELECT task_revision=?2 AND config_revision=?3 AND runtime_id=?4
         AND evidence_version=?5 AND dispatched_at IS ?6 AND completed_at IS ?7 AND task_id=?8
         FROM runs JOIN launches USING(run_id) WHERE run_id=?1",
            rusqlite::params![
                id,
                review.task_revision,
                review.config_revision,
                review.runtime_id,
                review.evidence_version,
                review.times.dispatched_at_ms,
                review.times.completed_at_ms,
                review.task_id
            ],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if !matches || review.launch != launch || review.state != state {
        return Err(Error::Storage);
    }
    Ok(())
}
