//! Prepared runtime verification. See docs/ARCHITECTURE.md.
use std::{
    fs::File,
    path::{Component, Path, PathBuf},
};

use crate::supervision::Launch;

mod files;
pub mod host;
mod manifest;
pub mod python;
mod work;
use manifest::Manifest;
pub use work::{WorkDirectory, WorkRoot, clean_work};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    Invalid,
    Changed,
    Unsafe,
    Command,
    Limit,
    WorkDirectory,
    WorkStorage,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub manifest_bytes: u64,
    pub entries: usize,
    pub content_bytes: u64,
    pub depth: usize,
    pub path_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            manifest_bytes: 16 * 1024 * 1024,
            entries: 100_000,
            content_bytes: 4 * 1024 * 1024 * 1024,
            depth: 64,
            path_bytes: 4096,
        }
    }
}
impl Limits {
    fn valid(self) -> bool {
        self.manifest_bytes > 0
            && self.manifest_bytes < usize::MAX as u64
            && self.entries > 0
            && self.depth > 0
            && self.path_bytes > 0
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Protection {
    pub preparation_uid: u32,
    pub execution_uid: u32,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    path: PathBuf,
    protection: Protection,
    limits: Limits,
    private_parent: bool,
    pub(crate) workload_uid: Option<u32>,
}

pub struct VerifiedRuntime {
    id: String,
    path: PathBuf,
    root: File,
    manifest: Manifest,
}

pub fn manifest_id(source: &str) -> Result<String, Error> {
    Ok(Manifest::parse(source, Limits::default())?.id())
}

pub(super) fn normal_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::RootDir | Component::Normal(_)))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

impl Catalog {
    pub fn open(
        path: impl AsRef<Path>,
        protection: Protection,
        limits: Limits,
    ) -> Result<Self, Error> {
        Self::open_catalog(path.as_ref(), protection, limits, false)
    }

    pub(crate) fn open_checkouts(path: &Path, protection: Protection) -> Result<Self, Error> {
        Self::open_catalog(path, protection, Limits::default(), true)
    }

    fn open_root(&self) -> Result<File, Error> {
        if self.private_parent {
            files::checkout_root(&self.path, self.protection)
        } else {
            files::protected_root(&self.path, self.protection)
        }
    }

    fn open_catalog(
        path: &Path,
        protection: Protection,
        limits: Limits,
        private_parent: bool,
    ) -> Result<Self, Error> {
        if !limits.valid() {
            return Err(Error::Limit);
        }
        if protection.execution_uid == 0 || protection.execution_uid == protection.preparation_uid {
            return Err(Error::Unsafe);
        }
        if !normal_absolute(path) {
            return Err(Error::Unsafe);
        }
        let catalog = Self {
            path: path.to_owned(),
            protection,
            limits,
            private_parent,
            workload_uid: None,
        };
        catalog.open_root()?;
        Ok(catalog)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn preparation_uid(&self) -> u32 {
        self.protection.preparation_uid
    }
    pub fn execution_uid(&self) -> u32 {
        self.protection.execution_uid
    }

    pub fn verify(&self, id: &str) -> Result<VerifiedRuntime, Error> {
        self.verify_version(id, id)
    }

    fn read_version(&self, version: &str, id: &str) -> Result<(File, Manifest), Error> {
        if !manifest::valid_id(version) || !manifest::valid_id(id) {
            return Err(Error::Invalid);
        }
        let catalog = self.open_root()?;
        let root = files::open(&catalog, Path::new(version))?;
        files::protect(&root, self.protection, true, false)?;
        let source = files::manifest(&root, self.protection, self.limits)?;
        let manifest = Manifest::parse(&source, self.limits)?;
        if manifest.id() != id {
            return Err(Error::Changed);
        }
        Ok((root, manifest))
    }

    fn verify_version(&self, version: &str, id: &str) -> Result<VerifiedRuntime, Error> {
        let (root, manifest) = self.read_version(version, id)?;
        files::verify_tree(&root, &manifest, self.protection, self.limits)?;
        let current_catalog = self.open_root()?;
        let current = files::open(&current_catalog, Path::new(version))?;
        if !files::same_file(&root, &current)? {
            return Err(Error::Changed);
        }
        files::protect(&current, self.protection, true, false)?;
        let final_manifest = files::manifest(&current, self.protection, self.limits)?;
        if Manifest::parse(&final_manifest, self.limits)?.id() != id {
            return Err(Error::Changed);
        }
        Ok(VerifiedRuntime {
            id: id.to_owned(),
            path: self.path.join(version),
            root,
            manifest,
        })
    }
}

impl VerifiedRuntime {
    pub fn host_id(&self) -> Option<&str> {
        self.manifest.host.as_deref()
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn check_command(&self, launch: &Launch) -> Result<(), Error> {
        self.check_directory(&launch.working_directory)?;
        self.check_program(launch)
    }

    pub(crate) fn check_directory(&self, directory: &str) -> Result<(), Error> {
        let directory = Path::new(directory);
        if !normal_absolute(directory) {
            return Err(Error::Command);
        }
        let cwd = directory
            .strip_prefix(&self.path)
            .ok()
            .and_then(Path::to_str)
            .ok_or(Error::Command)?;
        if !cwd.is_empty() && !self.manifest.directories.iter().any(|path| path == cwd) {
            return Err(Error::Command);
        }
        Ok(())
    }

    pub(crate) fn check_program(&self, launch: &Launch) -> Result<(), Error> {
        self.check_credential_helper(launch)?;
        self.check_executable(Path::new(&launch.executable))
    }

    pub(crate) fn check_executable(&self, executable: &Path) -> Result<(), Error> {
        if !normal_absolute(executable) {
            return Err(Error::Command);
        }
        let program = executable
            .strip_prefix(&self.path)
            .ok()
            .and_then(Path::to_str)
            .ok_or(Error::Command)?;
        if !self
            .manifest
            .files
            .get(program)
            .is_some_and(|file| file.executable)
        {
            return Err(Error::Command);
        }
        let file = files::open(&self.root, Path::new(program)).map_err(|_| Error::Command)?;
        if !file.metadata().map_err(|_| Error::Command)?.is_file() {
            return Err(Error::Command);
        }
        Ok(())
    }
    pub(crate) fn check_credential_helper(&self, launch: &Launch) -> Result<(), Error> {
        if launch.credential_file.is_some()
            && !self
                .manifest
                .files
                .get("bin/systemd-creds")
                .is_some_and(|file| file.executable)
        {
            return Err(Error::Command);
        }
        Ok(())
    }
}
