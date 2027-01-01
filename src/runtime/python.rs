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

mod ensure;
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

    fn activate(&self, catalog: &Catalog) -> Result<(), Error> {
        self.verify(catalog)?;
        // Preparation can stop after the ready marker rename but before directory sync.
        catalog.open_root()?.sync_all().map_err(storage)?;
        publish(catalog, "active", &self.version)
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

fn lock(catalog: &Catalog) -> Result<fs::File, Error> {
    let directory = catalog.open_root()?;
    directory.lock().map_err(storage)?;
    Ok(directory)
}

fn versions(catalog: &Catalog) -> Result<Vec<Selection>, Error> {
    let mut versions = Vec::new();
    for entry in fs::read_dir(catalog.path()).map_err(storage)? {
        let name = entry.map_err(storage)?.file_name();
        if let Some(version) = name.to_str().and_then(|n| n.strip_prefix("ready-")) {
            versions.push(Selection::retained(catalog, version.to_owned())?);
        }
    }
    versions.sort_unstable_by(|a, b| a.version.cmp(&b.version));
    Ok(versions)
}

pub fn command(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    const USAGE: &str = "Usage:
  rustward python-environment host-manifest <python> [<absolute-dependency-path> ...]
  rustward python-environment host-id <reviewed-manifest>
  rustward python-environment <ensure|prepare> <catalog> <execution-uid> <name> <host-id> <python> <requirements> <wheels>
  rustward python-environment activate <catalog> <execution-uid> <name> <version>
  rustward python-environment inspect <catalog> <execution-uid> <name>";
    let args: Vec<_> = args.collect();
    match args.as_slice() {
        [action, python, extra @ ..] if action == "host-manifest" => {
            return super::host::python::generate(Path::new(python), extra);
        }
        [action, path] if action == "host-id" => {
            let mut source = String::new();
            fs::File::open(path)
                .and_then(|file| {
                    file.take(Limits::default().manifest_bytes + 1)
                        .read_to_string(&mut source)
                })
                .map_err(|e| format!("Cannot read host manifest: {e}"))?;
            let id = super::host::manifest_id(&source)
                .map_err(|e| format!("Invalid host manifest: {e:?}"))?;
            println!("{id}");
            return Ok(());
        }
        _ => {}
    }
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
        (Some(action @ ("ensure" | "prepare")), [host, python, requirements, wheels]) => {
            let host = host.to_str().filter(|id| valid_id(id)).ok_or(USAGE)?;
            let inputs = prepare::Inputs::read(
                host,
                Path::new(python),
                Path::new(requirements),
                Path::new(wheels),
            )
            .map_err(report)?;
            let (catalog, _guard) = prepare::open(root, name, protection).map_err(report)?;
            let fingerprint = inputs.fingerprint().map_err(report)?;
            if action == "ensure" {
                let result = ensure::ensure(&catalog, &inputs, &fingerprint).map_err(report)?;
                println!("{result}");
            } else {
                let version = prepare::create(&catalog, &inputs, &fingerprint).map_err(report)?;
                println!("{version}");
            }
        }
        (Some("activate"), [version]) => {
            let catalog = catalog(root, name, protection).map_err(report)?;
            let version = version.to_str().ok_or(USAGE)?;
            let _guard = lock(&catalog).map_err(report)?;
            Selection::retained(&catalog, version.to_owned())
                .and_then(|selection| selection.activate(&catalog))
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
            let versions: Vec<_> = versions(&catalog)
                .map_err(report)?
                .into_iter()
                .map(|s| s.version)
                .collect();
            println!(
                "{}",
                serde_json::json!({"active": active, "versions": versions})
            );
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
