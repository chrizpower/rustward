use std::{fs, os::unix::fs::MetadataExt, path::Path};

use super::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialFile {
    name: String,
    source: String,
}

impl CredentialFile {
    pub fn new(task: &str, name: &str) -> Result<Self, Error> {
        if !crate::config::valid_definition_id(task) || !crate::config::valid_credential_name(name)
        {
            return Err(Error::InvalidRequest);
        }
        Ok(Self {
            name: name.to_owned(),
            source: format!("/etc/rustward/credentials/{task}/{name}.cred"),
        })
    }

    pub(crate) fn shared(name: &str) -> Result<Self, Error> {
        if !crate::config::valid_credential_name(name) {
            return Err(Error::InvalidRequest);
        }
        Ok(Self {
            name: name.to_owned(),
            source: format!("/etc/rustward/credentials/.shared/{name}.cred"),
        })
    }

    #[cfg(test)]
    pub(crate) fn metadata_fixture() -> Self {
        Self {
            name: "sample".into(),
            source: "/usr/bin/true".into(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub(crate) fn check_source(&self) -> Result<(), &'static [u8]> {
        let source = Path::new(self.source());
        for path in source.ancestors() {
            let metadata = fs::symlink_metadata(path).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => b"Required credential is missing.\n".as_slice(),
                _ => b"Required credential is unavailable.\n",
            })?;
            if metadata.uid() != 0
                || metadata.mode() & 0o022 != 0
                || (path == source && !metadata.is_file())
                || (path != source && !metadata.is_dir())
            {
                return Err(b"Required credential source is unsafe.\n");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_must_be_a_regular_file_under_administrator_control() {
        assert!(CredentialFile::new("../other", "key").is_err());
        assert!(CredentialFile::new("task", "../key").is_err());
        let mut credential = CredentialFile::new("group/task", "sample-key").unwrap();
        assert_eq!(
            credential.source(),
            "/etc/rustward/credentials/group/task/sample-key.cred"
        );
        credential.source = "/etc/passwd".into();
        assert!(credential.check_source().is_ok());
        for path in ["/etc", "/proc/self/exe", "/etc/passwd/missing"] {
            credential.source = path.into();
            assert!(credential.check_source().is_err());
        }
        let dir = tempfile::tempdir().unwrap();
        credential.source = dir.path().join("key").to_str().unwrap().to_owned();
        assert_eq!(
            credential.check_source(),
            Err(b"Required credential is missing.\n".as_slice())
        );
        fs::write(credential.source(), "synthetic").unwrap();
        assert!(credential.check_source().is_err());
    }
}
