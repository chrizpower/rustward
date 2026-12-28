use crate::supervision::RunId;
use std::{
    fs::{self, File},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

const PARENT: &str = "/run/rustward/credentials";

fn private(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o7777 != 0o700
        || rustix::fs::fstatfs(File::open(path)?)?.f_type != libc::TMPFS_MAGIC
    {
        return Err(io::Error::other(
            "Expected a private volatile credential directory",
        ));
    }
    Ok(())
}

pub(super) fn create(id: &RunId) -> io::Result<PathBuf> {
    create_in(Path::new(PARENT), id)
}

fn create_in(parent: &Path, id: &RunId) -> io::Result<PathBuf> {
    private(parent)?;
    let directory = parent.join(id.as_str());
    fs::DirBuilder::new().mode(0o700).create(&directory)?;
    private(&directory)?;
    Ok(directory)
}

pub(super) fn cleanup(id: &RunId) -> io::Result<()> {
    remove(Path::new(PARENT), id)
}

fn remove(parent: &Path, id: &RunId) -> io::Result<()> {
    let directory = parent.join(id.as_str());
    match fs::symlink_metadata(&directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    private(parent)?;
    private(&directory)?;
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file()
            || !entry
                .file_name()
                .to_str()
                .is_some_and(crate::config::valid_credential_name)
        {
            return Err(io::Error::other("Unexpected credential entry"));
        }
        fs::remove_file(entry.path())?;
    }
    fs::remove_dir(&directory)?;
    match fs::symlink_metadata(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(io::Error::other("Credential directory remains")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[test]
    fn removes_partial_files_and_rejects_unexpected_entries() {
        let parent = tempfile::tempdir_in("/dev/shm").unwrap();
        let parent = parent.path();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        let id = RunId::new(&"a".repeat(64)).unwrap();
        let directory = parent.join(id.as_str());
        remove(parent, &id).unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(create_in(parent, &id).is_err());
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(create_in(parent, &id).unwrap(), directory);
        assert!(create_in(parent, &id).is_err());
        let file = directory.join("key");
        symlink("/dev/null", &file).unwrap();
        assert!(remove(parent, &id).is_err());
        fs::remove_file(&file).unwrap();
        File::create_new(&file).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
        remove(parent, &id).unwrap();
        assert!(!directory.exists());
        remove(parent, &id).unwrap();
    }
}
