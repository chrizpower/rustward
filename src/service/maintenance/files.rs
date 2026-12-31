use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

use rustix::fs::{CWD, OFlags, RenameFlags, renameat_with};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::message;
use crate::{installation, runtime::WorkRoot, supervision::RunId};

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub(super) digest: String,
    pub(super) bytes: u64,
}

pub(super) type Files = BTreeMap<String, Entry>;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    format: u32,
    pub(super) installation: [u8; 32],
    pub(super) files: Vec<(String, Entry)>,
}

pub(super) fn stage(source: &Path, target: &Path) -> Result<TempDir, String> {
    let parent = target
        .parent()
        .ok_or("Destination needs a parent directory")?;
    crate::installation::check_work(source, parent)
        .map_err(|_| "Cannot verify that the destination is separate from the source")?;
    if target.starts_with(source) || fs::exists(target).map_err(message)? {
        return Err("Use a new directory outside the source".into());
    }
    tempfile::Builder::new()
        .prefix(".rustward-state-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(message)
}

pub(super) fn publish(stage: TempDir, target: &Path) -> Result<(), String> {
    sync_directory(stage.path())?;
    renameat_with(CWD, stage.path(), CWD, target, RenameFlags::NOREPLACE).map_err(message)?;
    let _ = stage.keep();
    sync_directory(target.parent().expect("stage parent"))
}

pub(super) fn sync_directory(path: &Path) -> Result<(), String> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(message)
}

#[cfg(test)]
pub(super) fn set_private_file(path: &Path) -> Result<(), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(message)
}

fn private_file(path: &Path) -> Result<File, String> {
    let root = File::open(path.parent().ok_or("Missing parent directory")?).map_err(message)?;
    let name = Path::new(path.file_name().ok_or("Missing file name")?);
    installation::open(&root, name, OFlags::RDONLY | OFlags::NONBLOCK)
        .map_err(|_| "Invalid backup or output file".into())
}

pub(super) fn create_file(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(message)
}

pub(super) fn file(source: &Path, target: Option<&Path>) -> Result<Entry, String> {
    let mut input = private_file(source)?;
    let mut output = target.map(create_file).transpose()?;
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut bytes = [0; 32768];
    loop {
        let count = input.read(&mut bytes).map_err(message)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        let chunk = &bytes[..count];
        hash.update(chunk);
        if let Some(file) = &mut output {
            file.write_all(chunk).map_err(message)?;
        }
    }
    if let Some(file) = output {
        file.sync_all().map_err(message)?;
    }
    let entry = Entry {
        digest: hex::encode(hash.finalize()),
        bytes: size,
    };
    if let Some(copy) = target
        && file(copy, None)? != entry
    {
        return Err("The copy differs from its source".into());
    }
    Ok(entry)
}

pub(super) fn copy_run_output(
    source: &WorkRoot,
    target: &Path,
    manifest: &mut Files,
) -> Result<(), String> {
    DirBuilder::new()
        .mode(0o700)
        .create(target)
        .map_err(message)?;
    let root = source.checked_directory().map_err(message)?;
    for entry in fs::read_dir(source.path()).map_err(message)? {
        let entry = entry.map_err(message)?;
        let id = RunId::new(
            entry
                .file_name()
                .to_str()
                .ok_or("Invalid output directory name")?,
        )
        .map_err(message)?;
        installation::open(
            root,
            Path::new(id.as_str()),
            OFlags::DIRECTORY | OFlags::PATH,
        )
        .map_err(message)?;
        let output = target.join(id.as_str());
        DirBuilder::new()
            .mode(0o700)
            .create(&output)
            .map_err(message)?;
        for stream in fs::read_dir(entry.path()).map_err(message)? {
            let stream = stream.map_err(message)?;
            let name = stream.file_name();
            let name = name.to_str().ok_or("Invalid output file name")?;
            if !matches!(name, "stdout.log" | "stderr.log") {
                return Err("Unexpected entry in output directory".into());
            }
            let hash = file(&stream.path(), Some(&output.join(name)))?;
            manifest.insert(
                format!("{}/{}/{name}", super::OUTPUT_DIRECTORY, id.as_str()),
                hash,
            );
        }
        sync_directory(&output)?;
    }
    sync_directory(target)
}

pub(super) fn read_manifest(path: &Path) -> Result<Manifest, String> {
    let manifest: Manifest =
        serde_json::from_reader(std::io::BufReader::new(private_file(path)?)).map_err(message)?;
    if manifest.format != 1 {
        return Err("Unsupported backup format".into());
    }
    if manifest.files.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
        return Err("Duplicate or unordered backup manifest entries".into());
    }
    Ok(manifest)
}

pub(super) fn write_manifest(
    path: &Path,
    installation: [u8; 32],
    files: Files,
) -> Result<(), String> {
    let manifest = Manifest {
        format: 1,
        installation,
        files: files.into_iter().collect(),
    };
    let mut file = create_file(path)?;
    serde_json::to_writer(&mut file, &manifest).map_err(message)?;
    file.sync_all().map_err(message)
}
