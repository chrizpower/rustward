use rusqlite::Transaction;

use crate::{
    admission::{
        Error,
        maintenance::{BATCH, cleanup},
        storage,
    },
    supervision::RunId,
};

pub(super) type RemoveOutput<'a> = dyn FnMut(&RunId) -> Result<(), Error> + 'a;

pub(super) fn reclaim(
    transaction: &Transaction<'_>,
    mut bytes_to_free: i64,
    remove_output: &mut RemoveOutput<'_>,
) -> Result<Option<(cleanup::Batch, bool)>, Error> {
    let eligible = "FROM runs JOIN launches USING(run_id)
        WHERE phase='completed' AND completed_at>=0 AND cleanup_confirmed=1
        AND review_required=0 AND log_bytes>0";
    let reclaimable: i64 = transaction
        .query_row(
            &format!("SELECT COALESCE(sum(log_bytes),0) {eligible}"),
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if reclaimable < bytes_to_free {
        return Ok(None);
    }

    let mut oldest = transaction
        .prepare(&format!(
            "SELECT run_id,log_bytes {eligible} ORDER BY completed_at,sequence LIMIT ?1"
        ))
        .map_err(storage)?;
    let mut rows = oldest.query([BATCH]).map_err(storage)?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().map_err(storage)? {
        ids.push(row.get::<_, String>(0).map_err(storage)?);
        bytes_to_free -= row.get::<_, i64>(1).map_err(storage)?;
        if bytes_to_free <= 0 {
            break;
        }
    }
    let batch = cleanup::Batch::authorize(transaction, &ids, false)?;
    for id in ids {
        let run = RunId::new(&id).map_err(|_| Error::Storage)?;
        remove_output(&run).map_err(|_| Error::Storage)?;
        batch.removed(&run)?;
        cleanup::release(transaction, &id)?;
    }
    Ok(Some((batch, bytes_to_free > 0)))
}
