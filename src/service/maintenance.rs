mod files;
pub(super) mod recovery;

use std::{
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use super::state_error;
use crate::{
    admission::{
        Store,
        maintenance::{self, Decision, runtime_references, snapshot},
    },
    config,
    dispatch::owner::DispatchLock,
    installation,
    runtime::WorkRoot,
    supervision::RunId,
};

const DATABASE: &str = "state.db";
const OUTPUT_DIRECTORY: &str = "output";
const MANIFEST: &str = "manifest.json";
const USAGE: &str = "Usage:
  rustward state <status|verify|upgrade> <rustward.toml>
  rustward state backup <rustward.toml> <new-backup-directory>
  rustward state restore <backup-directory> <new-state-directory>
  rustward state reviews <state-directory>
  rustward state decide <state-directory> <run-id> <keep|cancel|interrupt> <note>
  rustward state release <state-directory>
  rustward state <runtime-references|repository-references> <state-database>";

pub fn command(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    use crate::telemetry::{Event, Telemetry};
    let args: Vec<_> = args.collect();
    let result = execute(&args);
    let verb = match args.first().and_then(|action| action.to_str()) {
        Some("backup") => Some("state_backup"),
        Some("restore") => Some("state_restore"),
        Some("decide") => Some("restore_decision"),
        Some("release") => Some("restore_release"),
        _ => None,
    };
    if let Some(verb) = verb
        && let Ok(telemetry) = Telemetry::stderr()
    {
        let event = Event::new(verb, "maintenance");
        telemetry.log(if result.is_ok() {
            event
        } else {
            event.error().reason("operation_failed")
        });
        telemetry.flush();
    }
    result
}

fn execute(args: &[OsString]) -> Result<(), String> {
    let usage = || USAGE.to_owned();
    match args {
        [action, config] if matches!(action.to_str(), Some("status" | "verify" | "upgrade")) => {
            super::lifecycle::command(action.to_str().unwrap(), &absolute(config)?)
        }
        [action, config, target] if action == "backup" => {
            backup(Path::new(config), &absolute(target)?)
        }
        [action, source, target] if action == "restore" => {
            restore(&absolute(source)?, &absolute(target)?)
        }
        [action, dir] if action == "reviews" => {
            let (_lock, mut store) = open_restore(&absolute(dir)?.join(DATABASE))?;
            let reviews = store.restore_reviews().map_err(state_error)?;
            let mut output = io::BufWriter::new(io::stdout().lock());
            serde_json::to_writer_pretty(&mut output, &reviews).map_err(message)?;
            writeln!(output)
                .and_then(|_| output.flush())
                .map_err(message)
        }
        [action, dir, run, decision, note] if action == "decide" => {
            let run = RunId::new(run.to_str().ok_or_else(usage)?).map_err(message)?;
            let decision = match decision.to_str() {
                Some("keep") => Decision::Keep,
                Some("cancel") => Decision::Cancel,
                Some("interrupt") => Decision::Interrupt,
                _ => return Err(usage()),
            };
            let (_lock, mut store) = open_restore(&absolute(dir)?.join(DATABASE))?;
            store
                .decide_restore(&run, decision, note.to_str().ok_or_else(usage)?)
                .map_err(state_error)
        }
        [action, dir] if action == "release" => {
            let root = absolute(dir)?;
            let (_lock, mut store) = open_restore(&root.join(DATABASE))?;
            let output = root.join(OUTPUT_DIRECTORY);
            store
                .release_restore(|id| installation::retained_bytes(&output, id))
                .map_err(release_error)
        }
        [action, database]
            if action == "runtime-references" || action == "repository-references" =>
        {
            let database = absolute(database)?;
            let parent = database.parent().ok_or_else(usage)?;
            let (_lock, backup) = if fs::exists(parent.join(MANIFEST)).map_err(message)? {
                let (manifest, _) = inspect_backup(parent)?;
                let entry = files::file(&database, None)?;
                if database != parent.join(DATABASE)
                    || !manifest
                        .files
                        .iter()
                        .any(|(k, v)| k == DATABASE && *v == entry)
                {
                    return Err("Backup database differs from the manifest".into());
                }
                (None, Some(manifest.installation))
            } else {
                (Some(lock_database(&database)?), None)
            };
            installation::check_journal(&database)?;
            let references = if action == "repository-references" {
                serde_json::to_string(
                    &crate::admission::maintenance::checked_repository_references(
                        &database,
                        backup.as_ref(),
                    )
                    .map_err(state_error)?,
                )
            } else {
                serde_json::to_string(
                    &runtime_references(&database, backup.as_ref()).map_err(state_error)?,
                )
            }
            .map_err(message)?;
            println!("{references}");
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn release_error(error: crate::admission::Error) -> String {
    use crate::admission::Error;
    match error {
        Error::OutputUnavailable => {
            "Cannot verify retained output for interrupted work. Check the restored files before release.".into()
        }
        Error::InvalidTransition => {
            "InvalidTransition. Record a decision for every run in state reviews before release.".into()
        }
        other => state_error(other),
    }
}

fn message(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

fn absolute(path: &OsString) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(message)
}

fn lock_database(path: &Path) -> Result<DispatchLock, String> {
    installation::lock(path).map_err(|error| format!("Cannot lock state. {}", state_error(error)))
}

pub(super) fn require_clean_output(path: &Path) -> Result<(), String> {
    if maintenance::cleanup::pending(path).map_err(state_error)? {
        return Err("Cleanup of retained output is pending. Restart Rustward or run rustward state upgrade <rustward.toml> before retrying.".into());
    }
    Ok(())
}

fn open_restore(path: &Path) -> Result<(DispatchLock, Store), String> {
    let lock = lock_database(path)?;
    require_clean_output(path)?;
    installation::check_journal(path)?;
    let store = Store::open_maintenance(path).map_err(state_error)?;
    Ok((lock, store))
}

fn backup(config: &Path, target: &Path) -> Result<(), String> {
    let config = config::load(config).map_err(message)?;
    let storage = &config.service().storage;
    let source = storage.state_database();
    let _lock = lock_database(&source)?;
    require_clean_output(&source)?;
    installation::check_journal(&source)?;
    let output_root = WorkRoot::open(storage.log_directory()).map_err(message)?;
    let stage = files::stage(&storage.state_directory, target)?;
    let database = stage.path().join(DATABASE);
    files::create_file(&database)?;
    let identity = snapshot(&source, &database).map_err(state_error)?;
    fs::File::open(&database)
        .and_then(|file| file.sync_all())
        .map_err(message)?;
    let mut manifest = files::Files::new();
    manifest.insert(DATABASE.to_owned(), files::file(&database, None)?);
    files::copy_run_output(
        &output_root,
        &stage.path().join(OUTPUT_DIRECTORY),
        &mut manifest,
    )?;
    verify_archive(&database, &identity)?;
    files::write_manifest(&stage.path().join(MANIFEST), identity, manifest)?;
    files::publish(stage, target)
}

fn verify_archive(database: &Path, identity: &[u8; 32]) -> Result<(), String> {
    if installation::check_journal(database)? {
        return Err("A backup database cannot have a rollback journal".into());
    }
    let db = maintenance::verify_backup(database, identity).map_err(state_error)?;
    recovery::verify_output(database, &db)
}

fn restore(source: &Path, target: &Path) -> Result<(), String> {
    let stage = stage_restore(source, target)?;
    files::publish(stage, target)
}

fn inspect_backup(source: &Path) -> Result<(files::Manifest, WorkRoot), String> {
    use rustix::fs::OFlags;
    let root = WorkRoot::open(source).map_err(message)?;
    installation::open(
        root.checked_directory().map_err(message)?,
        Path::new(OUTPUT_DIRECTORY),
        OFlags::DIRECTORY | OFlags::PATH,
    )
    .map_err(message)?;
    let expected = files::read_manifest(&source.join(MANIFEST))?;
    let output_root = WorkRoot::open(source.join(OUTPUT_DIRECTORY)).map_err(message)?;
    if fs::read_dir(source).map_err(message)?.take(4).count() != 3 {
        return Err("Unexpected backup contents".into());
    }
    Ok((expected, output_root))
}

fn stage_restore(source: &Path, target: &Path) -> Result<tempfile::TempDir, String> {
    let (expected, output_root) = inspect_backup(source)?;
    let stage = files::stage(source, target)?;
    let database = stage.path().join(DATABASE);
    let mut actual = files::Files::new();
    actual.insert(
        DATABASE.to_owned(),
        files::file(&source.join(DATABASE), Some(&database))?,
    );
    files::copy_run_output(
        &output_root,
        &stage.path().join(OUTPUT_DIRECTORY),
        &mut actual,
    )?;
    if !actual
        .iter()
        .eq(expected.files.iter().map(|(name, entry)| (name, entry)))
    {
        return Err("Backup contents differ from the manifest".into());
    }
    verify_archive(&database, &expected.installation)?;
    super::lifecycle::convert_copy(&database, &expected.installation)?;
    let mut store =
        Store::open_maintenance_bound(&database, &expected.installation).map_err(state_error)?;
    let identity = store
        .begin_restore(|id| output_streams(&actual, id).into_iter().flatten().sum())
        .map_err(state_error)?;
    drop(store);
    Store::open_maintenance_bound(&database, &identity)
        .map_err(state_error)?
        .check_integrity()
        .map_err(state_error)?;
    installation::publish_restore(stage.path(), target, &identity)?;
    fs::File::open(database)
        .and_then(|file| file.sync_all())
        .map_err(message)?;
    Ok(stage)
}

fn output_streams(manifest: &files::Files, id: &str) -> [Option<u64>; 2] {
    ["stdout.log", "stderr.log"].map(|stream| {
        manifest
            .get(&format!("{OUTPUT_DIRECTORY}/{id}/{stream}"))
            .map(|entry| entry.bytes)
    })
}

#[cfg(test)]
mod tests;
