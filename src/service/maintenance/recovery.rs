use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

use rusqlite::Connection;
use rustix::fs::{CWD, OFlags, RenameFlags, renameat_with};

use super::{OUTPUT_DIRECTORY, files, message, state_error};
use crate::{
    admission::{Error, maintenance, schema},
    installation,
    runtime::WorkRoot,
    supervision::RunId,
};

const PENDING: &str = "pending";
const AMBIGUOUS: &str = "Cannot verify the upgrade recovery point. Preserve state and inspect recovery/ before retrying.";

fn entry(path: &Path) -> Result<Option<PathBuf>, String> {
    let directory = WorkRoot::open(path.with_file_name("recovery")).map_err(message)?;
    let mut entries = fs::read_dir(directory.path()).map_err(message)?;
    let Some(first) = entries.next() else {
        return Ok(None);
    };
    let first = first.map_err(message)?;
    if entries.next().is_some() {
        return Err(AMBIGUOUS.into());
    }
    installation::open(
        directory.checked_directory().map_err(message)?,
        Path::new(&first.file_name()),
        OFlags::PATH,
    )
    .map_err(|_| AMBIGUOUS)?;
    Ok(Some(first.path()))
}

fn target_name(prefix: usize, digest: &str) -> Result<String, String> {
    let count = schema::pending(prefix).len();
    if count == 0 {
        return Err(AMBIGUOUS.into());
    }
    Ok(format!("upgrade-{}-{digest}", prefix + count))
}

fn verify_copy(point: &Path, id: &[u8; 32]) -> Result<(Connection, usize), String> {
    if fs::metadata(point).map_err(message)?.len() > super::super::lifecycle::MAX_DATABASE
        || installation::check_journal(point)?
    {
        return Err(AMBIGUOUS.into());
    }
    let (db, prefix) = schema::supported(point, id).map_err(state_error)?;
    maintenance::check_database(&db).map_err(state_error)?;
    Ok((db, prefix))
}

pub(crate) fn inspect(path: &Path, id: &[u8; 32]) -> Result<Option<usize>, String> {
    let Some(point) = entry(path)? else {
        return Ok(None);
    };
    if point.ends_with(PENDING) {
        return Ok(None);
    }
    let (before, original) = verify_copy(&point, id)?;
    let digest = files::file(&point, None)?.digest;
    if !point.ends_with(target_name(original, &digest)?) {
        return Err(AMBIGUOUS.into());
    }
    let (after, current) = schema::supported(path, id).map_err(state_error)?;
    if current == original {
        if !maintenance::same_records(&before, &after).map_err(message)? {
            return Err(
                "State changed after the recovery point. Preserve both copies for inspection."
                    .into(),
            );
        }
    } else if !schema::pending(current).is_empty()
        || !maintenance::preserves_identity(&before, &after).map_err(state_error)?
    {
        return Err(AMBIGUOUS.into());
    }
    Ok(Some(original))
}

pub(crate) fn ensure(path: &Path, id: &[u8; 32], prefix: usize) -> Result<(), String> {
    let directory = path.with_file_name("recovery");
    if let Some(existing) = inspect(path, id)? {
        if existing != prefix {
            return Err(AMBIGUOUS.into());
        }
        return files::sync_directory(&directory);
    }
    let pending = directory.join(PENDING);
    if pending.try_exists().map_err(message)? {
        fs::remove_file(&pending).map_err(message)?;
    }
    let expected = files::file(path, Some(&pending))?;
    if verify_copy(&pending, id)?.1 != prefix {
        return Err(AMBIGUOUS.into());
    }
    let point = directory.join(target_name(prefix, &expected.digest)?);
    renameat_with(CWD, pending, CWD, point, RenameFlags::NOREPLACE).map_err(message)?;
    files::sync_directory(&directory)
}

pub(crate) fn cleanup(path: &Path) -> Result<(), String> {
    if let Some(point) = entry(path)? {
        if !point.ends_with(PENDING) {
            let id = installation::identity(path).map_err(state_error)?;
            let (_, current) = schema::supported(path, &id).map_err(state_error)?;
            if !schema::pending(current).is_empty() || inspect(path, &id)?.is_none() {
                return Err(AMBIGUOUS.into());
            }
        }
        fs::remove_file(&point).map_err(message)?;
        files::sync_directory(&path.with_file_name("recovery"))?;
    }
    Ok(())
}

pub(crate) fn streams(output: &File, id: &str) -> Result<[Option<u64>; 2], Error> {
    let id = RunId::new(id).map_err(|_| Error::Storage)?;
    installation::retained_streams(output, &id)
}

pub(crate) fn verify_output(path: &Path, db: &Connection) -> Result<(), String> {
    verify_other_output(path, db, &[])
}

pub(crate) fn require_empty(path: &Path) -> Result<(), String> {
    if entry(path)?.is_some() {
        return Err(AMBIGUOUS.into());
    }
    Ok(())
}

pub(crate) fn verify_other_output(
    path: &Path,
    db: &Connection,
    authorized: &[&str],
) -> Result<(), String> {
    let output = WorkRoot::open(path.with_file_name(OUTPUT_DIRECTORY)).map_err(message)?;
    let root = output.checked_directory().map_err(message)?;
    let mut launch = db
        .prepare("SELECT EXISTS(SELECT 1 FROM launches WHERE run_id=?1)")
        .map_err(message)?;
    let mut count = 0;
    for run in fs::read_dir(output.path()).map_err(message)? {
        let run = run.map_err(message)?;
        let id = RunId::new(
            run.file_name()
                .to_str()
                .ok_or("Invalid output directory name")?,
        )
        .map_err(message)?;
        if !launch
            .query_row([id.as_str()], |row| row.get::<_, bool>(0))
            .map_err(message)?
        {
            return Err("Unexpected run output directory".into());
        }
        installation::open(
            root,
            Path::new(&run.file_name()),
            OFlags::DIRECTORY | OFlags::PATH,
        )
        .map_err(message)?;
        for stream in fs::read_dir(run.path()).map_err(message)? {
            let name = stream.map_err(message)?.file_name();
            if name != "stdout.log" && name != "stderr.log" {
                return Err("Unexpected entry in output directory".into());
            }
            count += 1;
        }
    }
    maintenance::verify_output_except(db, count, authorized, |id| streams(root, id))
        .map_err(|error| format!("Cannot verify retained output. {}", state_error(error)))
}
