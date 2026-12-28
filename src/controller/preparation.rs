use super::emergency::Registry;
use crate::{
    capture::{self, Capture, OutputWriters},
    dispatch::{LaunchFailure, Permit, PythonSelection},
    runtime::{self, Catalog, WorkDirectory, WorkRoot},
    supervision::Profile,
};
use std::path::{Path, PathBuf};

pub(super) enum Failure {
    Runtime(LaunchFailure),
    Capture(capture::SetupError),
}
pub(super) struct Prepared {
    pub permit: Permit,
    pub capture: Option<Capture>,
    pub writers: Option<OutputWriters>,
    pub work: Option<WorkDirectory>,
    pub profile: Option<Profile>,
    pub failure: Option<Failure>,
}
pub(super) trait Preparation: Send + Sync + 'static {
    fn revoke(&self, _: &crate::supervision::RunId) -> Result<(), runtime::Error> {
        Ok(())
    }
    fn select_python(&self, _: &str) -> PythonSelection {
        Err(runtime::Error::Missing)
    }
    fn prepare(&self, permit: Permit, limit: u64, registry: &Registry) -> Prepared;
    fn remove_expired_files(
        &self,
        id: &crate::supervision::RunId,
    ) -> Result<(), crate::admission::Error>;
    fn recover(
        &self,
        id: &crate::supervision::RunId,
        limit: u64,
    ) -> Result<capture::Report, capture::CaptureError>;
}
#[derive(Clone)]
pub struct Roots {
    pub runtimes: Catalog,
    pub hosts: runtime::host::Catalog,
    pub work: WorkRoot,
    pub logs: WorkRoot,
}
impl Roots {
    pub(super) fn binding(&self, uid: u32) -> bool {
        let paths = [
            self.runtimes.path(),
            self.hosts.path(),
            self.work.path(),
            self.logs.path(),
        ];
        uid != 0
            && [
                self.runtimes.execution_uid(),
                self.hosts.execution_uid(),
                self.work.owner_uid(),
                self.logs.owner_uid(),
            ]
            .iter()
            .all(|value| *value == uid)
            && paths.iter().enumerate().all(|(i, path)| {
                paths.iter().enumerate().all(|(j, other)| {
                    i == j || (!path.starts_with(other) && !other.starts_with(path))
                })
            })
    }
    fn separate_root(&self, name: &str) -> Result<PathBuf, runtime::Error> {
        let path = self.runtimes.path().with_file_name(name);
        if [
            self.runtimes.path(),
            self.hosts.path(),
            self.work.path(),
            self.logs.path(),
        ]
        .iter()
        .any(|root| path.starts_with(root) || root.starts_with(&path))
        {
            return Err(runtime::Error::Unsafe);
        }
        Ok(path)
    }
    fn repository_catalog(&self) -> Result<Catalog, runtime::Error> {
        use std::os::unix::fs::MetadataExt;
        let root = self.separate_root("task-repositories")?;
        let publisher = root
            .symlink_metadata()
            .map_err(|_| runtime::Error::Missing)?
            .uid();
        if publisher == 0 || Some(publisher) == self.runtimes.workload_uid {
            return Err(runtime::Error::Unsafe);
        }
        let protection = runtime::Protection {
            preparation_uid: publisher,
            execution_uid: self.runtimes.execution_uid(),
        };
        Catalog::open_checkouts(&root.join("checkouts"), protection)
    }
    fn python_catalog(&self, name: &str) -> Result<Catalog, runtime::Error> {
        runtime::python::catalog(
            &self.separate_root("python-environments")?,
            name,
            runtime::Protection {
                preparation_uid: self.runtimes.preparation_uid(),
                execution_uid: self.runtimes.execution_uid(),
            },
        )
    }

    fn python_path(&self, permit: &Permit) -> Result<Option<PathBuf>, runtime::Error> {
        permit
            .python_environment
            .as_ref()
            .map(|environment| {
                let version = &environment
                    .selection
                    .as_ref()
                    .map_err(|error| *error)?
                    .version;
                if !crate::config::valid_environment_executable(&permit.launch().executable) {
                    return Err(runtime::Error::Command);
                }
                Ok(self.python_catalog(&environment.name)?.path().join(version))
            })
            .transpose()
    }

    fn verify(&self, permit: &mut Permit) -> Result<(PathBuf, Option<PathBuf>), runtime::Error> {
        let runtime = self.runtimes.verify(permit.runtime_id())?;
        let host_id = runtime.host_id().ok_or(runtime::Error::Invalid)?;
        if let Some(repo) = &mut permit.repository {
            use crate::repository::{Failure, Stage, Storage};
            let checkout = repo.checkout.as_ref().ok_or(runtime::Error::Invalid)?;
            let verified = self
                .repository_catalog()
                .and_then(|catalog| catalog.verify(&checkout.manifest))
                .inspect_err(|_| {
                    repo.failure = Some(Failure::Tree.at(Stage::Verify, Storage::Checkout));
                })?;
            let directory = verified
                .path()
                .join("tree")
                .join(repo.definition.directory.as_deref().unwrap_or(""));
            let selection =
                std::fs::read_to_string(verified.path().join("selection")).map_err(|error| {
                    repo.failure = Some(Failure::io(Stage::Verify, Storage::Checkout, error));
                    runtime::Error::Changed
                })?;
            if !directory.is_dir() || selection != format!("{}\n{}\n", repo.policy, checkout.commit)
            {
                repo.failure = Some(Failure::Tree.at(Stage::Verify, Storage::Checkout));
                return Err(runtime::Error::Changed);
            }
            if directory != std::path::Path::new(&permit.launch().working_directory) {
                return Err(runtime::Error::Changed);
            }
        } else {
            runtime.check_directory(&permit.launch().working_directory)?;
        }
        if let Some(environment) = &permit.python_environment {
            let catalog = self.python_catalog(&environment.name)?;
            let version = environment
                .selection
                .as_ref()
                .map_err(|error| *error)?
                .verify(&catalog)?;
            if version.host_id() != Some(host_id) {
                return Err(runtime::Error::Changed);
            }
            version.check_executable(Path::new(&permit.launch().executable))?;
            runtime.check_credential_helper(permit.launch())?;
        } else {
            runtime.check_program(permit.launch())?;
        }
        if permit.pipe.is_some() {
            runtime.check_executable(&runtime.path().join("bin/systemd-creds"))?;
        }
        let launcher = match permit.supervisor {
            crate::config::SupervisorKind::Systemd => {
                Some(self.hosts.verify(host_id)?.launcher().to_owned())
            }
            crate::config::SupervisorKind::Native => {
                self.hosts.verify_native(host_id)?;
                None
            }
        };
        Ok((runtime.path().to_owned(), launcher))
    }

    pub(super) fn prepare_with(
        &self,
        permit: Permit,
        limit: u64,
        registry: &Registry,
        deliver: impl FnOnce(
            &crate::supervision::CredentialFile,
            &Profile,
            &dyn Fn() -> bool,
        )
            -> Result<crate::credentials::pipe::Input, crate::supervision::Error>,
    ) -> Prepared {
        let mut result = Prepared {
            permit,
            capture: None,
            writers: None,
            work: None,
            profile: None,
            failure: None,
        };
        let prepared = (|| {
            let run_id = result.permit.launch().run_id.clone();
            let python = self.python_path(&result.permit)?;
            if let Some(path) = &python {
                let path = path.join("bin").join(&result.permit.launch().executable);
                result
                    .permit
                    .set_executable(path.to_str().ok_or(runtime::Error::Invalid)?.into());
            }
            if let Some(repo) = &mut result.permit.repository {
                let root = self.separate_root("task-repositories")?;
                let checkout = crate::repository::fetch(
                    &root,
                    self.repository_catalog()
                        .inspect_err(|_| {
                            repo.failure = Some(crate::repository::Failure::Access.at(
                                crate::repository::Stage::Verify,
                                crate::repository::Storage::Checkout,
                            ));
                        })?
                        .preparation_uid(),
                    &repo.policy,
                    &repo.definition.branch,
                    repo.protection.clone(),
                    || {
                        repo.deadline
                            .is_some_and(|deadline| std::time::Instant::now() >= deadline)
                            || registry.stop_requested(run_id.as_str())
                    },
                )
                .map_err(|failure| {
                    repo.failure = Some(failure);
                    runtime::Error::Invalid
                })?;
                let mut dir = root.join("checkouts").join(&checkout.manifest).join("tree");
                if let Some(folder) = &repo.definition.directory {
                    dir.push(folder);
                }
                repo.checkout = Some(checkout);
                result
                    .permit
                    .set_directory(dir.to_str().ok_or(runtime::Error::Invalid)?.into());
            }
            let (path, launcher) = self.verify(&mut result.permit)?;
            let work = self.work.create(&result.permit.launch().run_id)?;
            let mut profile = Profile::build(
                self.runtimes.execution_uid(),
                &path,
                work.path(),
                launcher.as_deref(),
            )
            .map_err(|_| runtime::Error::Command)?;
            if let Some(python) = &python {
                profile = profile
                    .with_python_environment(python)
                    .map_err(|_| runtime::Error::Command)?;
            }
            result.work = Some(work);
            result.profile = Some(profile);
            Ok::<_, runtime::Error>(())
        })();
        if let Err(error) = prepared {
            if error == runtime::Error::WorkStorage {
                registry.safety.fail();
            }
            result.failure = Some(Failure::Runtime(error.into()));
            return result;
        }
        if self.logs.check().is_err() {
            result.failure = Some(Failure::Runtime(LaunchFailure::WorkDirectory));
            return result;
        }
        match Capture::create(
            self.logs.path(),
            &result.permit.launch().run_id,
            capture::Options {
                retained_bytes: limit,
            },
        ) {
            Ok((capture, writers)) => {
                registry.monitor(result.permit.launch().run_id.as_str(), capture.monitor());
                result.capture = Some(capture);
                result.writers = Some(writers);
            }
            Err(error) => {
                if error == capture::SetupError::Storage {
                    registry.safety.fail();
                }
                result.failure = Some(Failure::Capture(error));
                return result;
            }
        }
        let checked = self
            .verify(&mut result.permit)
            .and_then(|_| result.work.as_ref().unwrap().check())
            .and_then(|_| self.logs.check());
        if let Err(error) = checked {
            if error == runtime::Error::WorkStorage {
                registry.safety.fail();
            }
            result.failure = Some(Failure::Runtime(error.into()));
        }
        if result.failure.is_none()
            && let Some(credential) = &result.permit.pipe
        {
            let id = result.permit.launch().run_id.as_str();
            let cancelled = || {
                registry.stop_requested(id)
                    || result
                        .permit
                        .deadline
                        .is_some_and(|deadline| std::time::Instant::now() >= deadline)
            };
            result.permit.input =
                match deliver(credential, result.profile.as_ref().unwrap(), &cancelled) {
                    Ok(input) => Some(input),
                    Err(crate::supervision::Error::CleanupPending) => {
                        registry.safety.fail();
                        None
                    }
                    Err(_) => None,
                };
        }
        result
    }
}
impl Preparation for Roots {
    fn revoke(&self, id: &crate::supervision::RunId) -> Result<(), runtime::Error> {
        self.work.check()?;
        crate::isolation::namespace::revoke(&self.work.path().join(id.as_str()))
            .map_err(|_| runtime::Error::WorkStorage)
    }
    fn select_python(&self, name: &str) -> PythonSelection {
        runtime::python::Selection::active(&self.python_catalog(name)?)
    }

    fn prepare(&self, permit: Permit, limit: u64, registry: &Registry) -> Prepared {
        self.prepare_with(permit, limit, registry, |credential, profile, cancelled| {
            crate::credentials::provider::deliver(credential, profile, cancelled)
        })
    }
    fn remove_expired_files(
        &self,
        id: &crate::supervision::RunId,
    ) -> Result<(), crate::admission::Error> {
        let root = self
            .logs
            .checked_directory()
            .map_err(|_| crate::admission::Error::Storage)?;
        self.work
            .remove_expired(id)
            .map_err(|_| crate::admission::Error::Storage)?;
        capture::remove_output(root, id).map_err(|_| crate::admission::Error::Storage)
    }

    fn recover(
        &self,
        id: &crate::supervision::RunId,
        limit: u64,
    ) -> Result<capture::Report, capture::CaptureError> {
        self.logs.check().map_err(|_| capture::CaptureError {
            failure: capture::Failure {
                stream: capture::Stream::Stdout,
                kind: capture::FailureKind::Read,
            },
            report: capture::Report::default(),
        })?;
        capture::recover(self.logs.path(), id, limit)
    }
}
