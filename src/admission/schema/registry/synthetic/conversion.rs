use super::{Error, storage};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Original {
    version: u8,
    value: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    version: u8,
    identity: String,
    value: Vec<String>,
}

fn identity(revision: &[u8; 32], runtime: &str, arguments: &[String]) -> String {
    let mut hash = Sha256::new_with_prefix(b"rustward-test-execution-v2");
    hash.update(revision);
    for value in std::iter::once(runtime).chain(arguments.iter().map(String::as_str)) {
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value);
    }
    hex::encode(hash.finalize())
}

pub(super) fn encode(text: &str, revision: &[u8; 32], runtime: &str) -> Result<String, Error> {
    if !text.trim_start().starts_with('{') {
        return Err(Error::Storage);
    }
    let original: Original = serde_json::from_str(text).map_err(|_| Error::Storage)?;
    if original.version != 1 {
        return Err(Error::Storage);
    }
    let document = Arguments {
        version: 2,
        identity: identity(revision, runtime, &original.value),
        value: original.value,
    };
    serde_json::to_string(&document).map_err(|_| Error::Storage)
}

pub(super) fn decode(text: &str, revision: &[u8; 32], runtime: &str) -> Result<Vec<String>, Error> {
    if !text.trim_start().starts_with('{') {
        return Err(Error::Storage);
    }
    let document: Arguments = serde_json::from_str(text).map_err(|_| Error::Storage)?;
    if document.version != 2 || document.identity != identity(revision, runtime, &document.value) {
        return Err(Error::Storage);
    }
    Ok(document.value)
}

pub(super) fn convert(tx: &Transaction<'_>) -> Result<(), Error> {
    let mut read = tx
        .prepare(
            "SELECT sequence,arguments,task_revision,runtime_id FROM runs
         WHERE sequence>?1 ORDER BY sequence LIMIT 1",
        )
        .map_err(storage)?;
    let mut write = tx
        .prepare("UPDATE runs SET arguments=?1 WHERE sequence=?2")
        .map_err(storage)?;
    let mut last = 0i64;
    while let Some((sequence, text, revision, runtime)) = read
        .query_row([last], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, [u8; 32]>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .optional()
        .map_err(storage)?
    {
        let converted = encode(&text, &revision, &runtime)?;
        if write
            .execute(params![converted, sequence])
            .map_err(storage)?
            != 1
        {
            return Err(Error::Storage);
        }
        last = sequence;
    }
    Ok(())
}
