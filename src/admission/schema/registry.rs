use super::{Connection, Error, catalog, documents, params, storage};
use rusqlite::Transaction;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

#[cfg(all(test, target_os = "linux"))]
mod synthetic;
#[cfg(all(test, target_os = "linux"))]
use synthetic::registry;
#[cfg(all(target_os = "linux", test))]
pub(crate) use synthetic::with_synthetic_steps;
#[cfg(all(test, target_os = "linux"))]
pub(in crate::admission) use synthetic::{arguments, encode_arguments};

const BASELINE: Step = Step {
    id: "sqlite-baseline-1",
    format: 0x52570002,
    sql: include_str!("../baseline.sql"),
    conversion: None,
    checksum: "61c465250bf236d50fdd16cfb2add8036fc07d17420bf193a355e109c9757980",
};

struct Conversion {
    source: &'static str,
    apply: fn(&Transaction<'_>) -> Result<(), Error>,
}

struct Step {
    id: &'static str,
    format: i64,
    sql: &'static str,
    conversion: Option<Conversion>,
    checksum: &'static str,
}

impl Step {
    fn checksum(&self) -> Result<[u8; 32], Error> {
        let mut hash = Sha256::new_with_prefix(self.sql);
        if let Some(conversion) = &self.conversion {
            hash.update([0]);
            hash.update(conversion.source);
        }
        let checksum: [u8; 32] = hash.finalize().into();
        if hex::encode(checksum) != self.checksum {
            return Err(Error::UnsupportedSchema);
        }
        Ok(checksum)
    }
}

struct Expected {
    checksum: [u8; 32],
    catalog: [u8; 32],
}

struct Registry {
    steps: &'static [Step],
    expected: OnceLock<Vec<Expected>>,
}

impl Registry {
    const fn new(steps: &'static [Step]) -> Self {
        Self {
            steps,
            expected: OnceLock::new(),
        }
    }

    fn expected(&self) -> Result<&[Expected], Error> {
        if let Some(expected) = self.expected.get() {
            return Ok(expected);
        }
        let db = Connection::open_in_memory().map_err(storage)?;
        let mut expected = Vec::new();
        for (index, step) in self.steps.iter().enumerate() {
            if step.id.is_empty() || self.steps[..index].iter().any(|s| s.id == step.id) {
                return Err(Error::UnsupportedSchema);
            }
            let checksum = step.checksum()?;
            db.execute_batch(step.sql).map_err(storage)?;
            expected.push(Expected {
                checksum,
                catalog: catalog(&db)?,
            });
        }
        Ok(self.expected.get_or_init(|| expected))
    }
}

#[cfg(not(all(test, target_os = "linux")))]
fn registry() -> &'static Registry {
    static CURRENT: Registry = Registry::new(&[BASELINE]);
    &CURRENT
}

#[cfg(not(all(test, target_os = "linux")))]
pub(in crate::admission) fn arguments(
    _: &Connection,
    text: &str,
    _: &[u8; 32],
    _: &str,
) -> Result<Vec<String>, Error> {
    documents::decode(text)
}

#[cfg(not(all(test, target_os = "linux")))]
pub(in crate::admission) fn encode_arguments(
    _: &Connection,
    text: String,
    _: &[u8; 32],
    _: &str,
) -> Result<String, Error> {
    Ok(text)
}

pub(super) fn current() -> usize {
    registry().steps.len()
}

#[cfg(target_os = "linux")]
pub(crate) fn pending(prefix: usize) -> Vec<&'static str> {
    registry().steps.iter().skip(prefix).map(|s| s.id).collect()
}

pub(super) fn history(db: &Connection) -> Result<usize, Error> {
    let registry = registry();
    let expected = registry.expected()?;
    let format = db
        .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
        .map_err(storage)?;
    let actual = catalog(db)?;
    let matches =
        |index: usize| registry.steps[index].format == format && expected[index].catalog == actual;
    if !(0..expected.len()).any(matches) {
        return Err(Error::UnsupportedSchema);
    }
    let mut query = db
        .prepare("SELECT rowid,step,checksum FROM schema_history ORDER BY rowid LIMIT ?1")
        .map_err(storage)?;
    let mut rows = query.query([expected.len() as i64 + 1]).map_err(storage)?;
    let mut prefix = 0;
    while let Some(row) = rows.next().map_err(storage)? {
        let step = registry.steps.get(prefix).ok_or(Error::UnsupportedSchema)?;
        if row.get::<_, i64>(0).map_err(storage)? != prefix as i64 + 1
            || row.get_ref(1).map_err(storage)?.as_str().ok() != Some(step.id)
            || row.get::<_, [u8; 32]>(2).map_err(storage)? != expected[prefix].checksum
        {
            return Err(Error::UnsupportedSchema);
        }
        prefix += 1;
    }
    if prefix == 0 || !matches(prefix - 1) {
        return Err(Error::UnsupportedSchema);
    }
    Ok(prefix)
}

pub(super) fn apply(tx: &Transaction<'_>, prefix: usize) -> Result<(), Error> {
    let registry = registry();
    let expected = registry.expected()?;
    for (index, step) in registry.steps.iter().enumerate().skip(prefix) {
        tx.execute_batch(step.sql).map_err(storage)?;
        if let Some(conversion) = &step.conversion {
            (conversion.apply)(tx)?;
        }
        tx.execute(
            "INSERT INTO schema_history(rowid,step,checksum) VALUES(?1,?2,?3)",
            params![index as i64 + 1, step.id, expected[index].checksum],
        )
        .map_err(storage)?;
        tx.pragma_update(None, "user_version", step.format)
            .map_err(storage)?;
        if history(tx)? != index + 1 {
            return Err(Error::UnsupportedSchema);
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn upgrade(path: &std::path::Path, id: &[u8; 32], prefix: usize) -> Result<(), Error> {
    use super::{TransactionBehavior, check, compatible, writer};
    use crate::admission::maintenance::{check_database, verify_all};

    let mut db = writer(path)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    if compatible(&tx, id)? != prefix {
        return Err(Error::UnsupportedSchema);
    }
    let verify = || {
        check_database(&tx)?;
        verify_all(&tx)
    };
    verify()?;
    if prefix < current() {
        apply(&tx, prefix)?;
        check(&tx, id)?;
        verify()?;
    }
    tx.commit().map_err(storage)
}
