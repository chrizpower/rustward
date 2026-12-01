//! Shared Python environments are published at fixed paths for console scripts.
use super::{Catalog, Error, Limits, Protection, VerifiedRuntime, files, manifest::valid_id};
use crate::config::valid_environment_name;
use std::{
    ffi::OsString,
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};

mod prepare;

#[derive(Debug)]
pub(crate) struct Selection {
    pub version: String,
    manifest: String,
}

pub(crate) fn catalog(root: &Path, name: &str, protection: Protection) -> Result<Catalog, Error> {
    if !valid_environment_name(name) {
        return Err(Error::Invalid);
    }
    Catalog::open(root.join(name), protection, Limits::default())
}

fn read_id(catalog: &Catalog, name: &str) -> Result<String, Error> {
    let root = catalog.open_root()?;
    let file = files::open(root, Path::new(name))?;
    files::protect(&file, catalog.protection, false, false)?;
    let mut value = String::new();
    file.take(65)
        .read_to_string(&mut value)
        .map_err(|_| Error::Invalid)?;
    if !valid_id(&value) {
        return Err(Error::Invalid);
    }
    Ok(value)
}

impl Selection {
    fn retained(catalog: &Catalog, version: String) -> Result<Self, Error> {
        if !valid_id(&version) {
            return Err(Error::Invalid);
        }
        let manifest = read_id(catalog, &format!("ready-{version}"))?;
        Ok(Self { version, manifest })
    }

    pub(crate) fn active(catalog: &Catalog) -> Result<Self, Error> {
        Self::retained(catalog, read_id(catalog, "active")?)
    }

    pub(crate) fn verify(&self, catalog: &Catalog) -> Result<VerifiedRuntime, Error> {
        catalog.verify_version(&self.version, &self.manifest)
    }
}

fn publish(catalog: &Catalog, name: &str, value: &str) -> Result<(), Error> {
    let directory = catalog.open_root()?;
    let mut file = tempfile::NamedTempFile::new_in(catalog.path()).map_err(storage)?;
    file.write_all(value.as_bytes()).map_err(storage)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))
        .map_err(storage)?;
    file.as_file().sync_all().map_err(storage)?;
    file.persist(catalog.path().join(name)).map_err(storage)?;
    directory.sync_all().map_err(storage)
}

fn storage(_: impl std::fmt::Debug) -> Error {
    Error::Invalid
}

pub fn command(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    const USAGE: &str = "Usage:
  rustward python-environment prepare <catalog> <execution-uid> <name> <host-id> <python> <requirements> <wheels>
  rustward python-environment activate <catalog> <execution-uid> <name> <version>
  rustward python-environment inspect <catalog> <execution-uid> <name>";
    let args: Vec<_> = args.collect();
    let [action, root, uid, name, rest @ ..] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let (Some(uid), Some(name)) = (uid.to_str().and_then(|s| s.parse().ok()), name.to_str()) else {
        return Err(USAGE.into());
    };
    let protection = Protection {
        preparation_uid: rustix::process::geteuid().as_raw(),
        execution_uid: uid,
    };
    let root = Path::new(root);
    let report = |error| format!("Python environment {name}: {error:?}");
    match (action.to_str(), rest) {
        (Some("prepare"), [host, python, requirements, wheels]) => {
            let host = host.to_str().filter(|id| valid_id(id)).ok_or(USAGE)?;
            let version = prepare::prepare(
                root,
                name,
                protection,
                host,
                Path::new(python),
                Path::new(requirements),
                Path::new(wheels),
            )
            .map_err(report)?;
            println!("{version}");
        }
        (Some("activate"), [version]) => {
            let catalog = catalog(root, name, protection).map_err(report)?;
            let version = version.to_str().ok_or(USAGE)?;
            Selection::retained(&catalog, version.to_owned())
                .and_then(|selection| selection.verify(&catalog))
                .and_then(|_| {
                    // A concurrent prepare may have renamed the ready marker
                    // before it has synchronized the directory.
                    catalog.open_root()?.sync_all().map_err(storage)?;
                    publish(&catalog, "active", version)
                })
                .map_err(report)?;
        }
        (Some("inspect"), []) => {
            let catalog = catalog(root, name, protection).map_err(report)?;
            let active = match read_id(&catalog, "active") {
                Ok(version) => Some(
                    Selection::retained(&catalog, version)
                        .map_err(report)?
                        .version,
                ),
                Err(Error::Missing) => None,
                Err(error) => return Err(report(error)),
            };
            let mut versions = Vec::new();
            for entry in fs::read_dir(catalog.path()).map_err(|error| report(storage(error)))? {
                let entry = entry.map_err(|error| report(storage(error)))?;
                let name = entry.file_name();
                if let Some(version) = name.to_str().and_then(|n| n.strip_prefix("ready-")) {
                    Selection::retained(&catalog, version.to_owned()).map_err(report)?;
                    versions.push(version.to_owned());
                }
            }
            versions.sort();
            println!(
                "{}",
                serde_json::json!({"active": active, "versions": versions})
            );
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
