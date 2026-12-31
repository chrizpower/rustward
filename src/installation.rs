use std::{
    fs::{self, DirBuilder, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

use rustix::fs::{CWD, Mode, OFlags, RenameFlags, ResolveFlags, openat2, renameat_with};

use crate::{
    admission::{Error, Store},
    dispatch::owner::DispatchLock,
    runtime::WorkRoot,
};

const LOCK: &str = "maintenance/lock";
const PENDING: &str = "maintenance/pending";
const NEW: &str = "new-installation";
const INSTALLATION: &str = "installation";

fn invalid() -> io::Error {
    io::Error::other(
        "Missing, unsafe or mismatched installation. Check the path, mount and permissions before recovery.",
    )
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn directory(path: &Path) -> io::Result<File> {
    let root = WorkRoot::open(path).map_err(|_| invalid())?;
    root.checked_directory().map_err(|_| invalid())?.try_clone()
}

pub(crate) fn check_work(root: &Path, work: &Path) -> Result<(), String> {
    let root = directory(root).map_err(|_| invalid().to_string())?;
    let work = directory(work).map_err(|_| "Cannot verify the work root")?;
    if !separate_directories(&root, &work).map_err(|_| invalid().to_string())? {
        return Err(
            "Keep work and state in distinct directories on one mount or on separate filesystems"
                .into(),
        );
    }
    Ok(())
}

pub(crate) fn separate_directories(root: &File, other: &File) -> io::Result<bool> {
    fn location(file: &File) -> io::Result<(u64, u64, u64)> {
        use rustix::fs::{AtFlags, StatxFlags, makedev, statx};
        let flags = StatxFlags::INO | StatxFlags::MNT_ID;
        let info = statx(file, "", AtFlags::EMPTY_PATH, flags)?;
        if info.stx_mask & flags.bits() != flags.bits() {
            return Err(invalid());
        }
        let device = makedev(info.stx_dev_major, info.stx_dev_minor);
        Ok((device, info.stx_ino, info.stx_mnt_id))
    }
    let (device, inode, mount) = location(root)?;
    let (other_device, other_inode, other_mount) = location(other)?;
    Ok(device != other_device || (inode != other_inode && mount == other_mount))
}

fn create_directory(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)?;
    directory(path)?.sync_all()
}

pub(crate) fn open(root: &File, name: &Path, flags: OFlags) -> io::Result<File> {
    let file = File::from(openat2(
        root,
        name,
        flags | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?);
    let meta = file.metadata()?;
    let valid = if flags.contains(OFlags::DIRECTORY) {
        meta.is_dir() && meta.mode() & 0o7777 == 0o700
    } else {
        meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o7777 == 0o600
    };
    if valid && meta.uid() == rustix::process::geteuid().as_raw() {
        Ok(file)
    } else {
        Err(invalid())
    }
}

pub(crate) fn retained_bytes(output: &Path, id: &crate::supervision::RunId) -> Result<u64, Error> {
    let root = directory(output).map_err(|_| Error::OutputUnavailable)?;
    let [stdout, stderr] = retained_streams(&root, id)?;
    stdout
        .unwrap_or_default()
        .checked_add(stderr.unwrap_or_default())
        .ok_or(Error::OutputUnavailable)
}

pub(crate) fn retained_streams(
    root: &File,
    id: &crate::supervision::RunId,
) -> Result<[Option<u64>; 2], Error> {
    let measure = || -> io::Result<[Option<u64>; 2]> {
        let mut sizes = [None; 2];
        let run = match open(
            root,
            Path::new(id.as_str()),
            OFlags::DIRECTORY | OFlags::PATH,
        ) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(sizes),
            Err(e) => return Err(e),
        };
        for (size, name) in sizes.iter_mut().zip(["stdout.log", "stderr.log"]) {
            match open(&run, Path::new(name), OFlags::PATH) {
                Ok(file) => *size = Some(file.metadata()?.len()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(sizes)
    };
    measure().map_err(|_| Error::OutputUnavailable)
}

fn read(root: &File, name: &str, size: usize) -> io::Result<Vec<u8>> {
    let file = open(root, Path::new(name), OFlags::RDONLY | OFlags::NONBLOCK)?;
    let mut bytes = Vec::new();
    file.take(size as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() != size {
        return Err(invalid());
    }
    Ok(bytes)
}

fn write(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

fn acquire(file: File) -> Result<DispatchLock, Error> {
    DispatchLock::acquire(file).map_err(|error| match error {
        rustix::io::Errno::WOULDBLOCK => Error::OwnerBusy,
        _ => Error::Storage,
    })
}

fn lock_file(root: &File) -> io::Result<File> {
    open(root, Path::new(LOCK), OFlags::RDONLY | OFlags::NONBLOCK)
}

fn owner(root: &File) -> Result<DispatchLock, Error> {
    acquire(lock_file(root).map_err(|_| Error::Storage)?)
}

fn parent(database: &Path) -> io::Result<&Path> {
    database.parent().ok_or_else(invalid)
}

pub(crate) fn check_lock(database: &Path, held: &File) -> Result<(), Error> {
    let root =
        directory(parent(database).map_err(|_| Error::Storage)?).map_err(|_| Error::Storage)?;
    let current = lock_file(&root)
        .and_then(|file| file.metadata())
        .map_err(|_| Error::Storage)?;
    let locked = held.metadata().map_err(|_| Error::Storage)?;
    if current.dev() != locked.dev() || current.ino() != locked.ino() {
        return Err(Error::Storage);
    }
    Ok(())
}

pub(crate) fn lock(database: &Path) -> Result<DispatchLock, Error> {
    let root =
        directory(parent(database).map_err(|_| Error::Storage)?).map_err(|_| Error::Storage)?;
    let guard = owner(&root)?;
    identity(database)?;
    Ok(guard)
}

fn binding(root: &File, target: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = b"Rustward SQLite 1\0".to_vec();
    bytes.extend(root.metadata()?.ino().to_be_bytes());
    for name in ["maintenance", "recovery", "output"] {
        let child = open(root, Path::new(name), OFlags::DIRECTORY | OFlags::RDONLY)?;
        bytes.extend(child.metadata()?.ino().to_be_bytes());
    }
    bytes.extend(lock_file(root)?.metadata()?.ino().to_be_bytes());
    bytes.extend(target.as_os_str().as_encoded_bytes());
    Ok(bytes)
}

fn record(root: &File, target: &Path, id: &[u8; 32]) -> io::Result<Vec<u8>> {
    let mut bytes = binding(root, target)?;
    bytes.extend(id);
    Ok(bytes)
}

fn read_id(root: &File, target: &Path, name: &str) -> io::Result<[u8; 32]> {
    let prefix = binding(root, target)?;
    let bytes = read(root, name, prefix.len() + 32)?;
    bytes
        .strip_prefix(&prefix[..])
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())
}

fn check_database(root: &File, database: &Path) -> io::Result<()> {
    // Closing a regular file descriptor can release SQLite's process-wide locks.
    let name = Path::new(database.file_name().ok_or_else(invalid)?);
    open(root, name, OFlags::PATH)?;
    Ok(())
}

pub(crate) fn identity(database: &Path) -> Result<[u8; 32], Error> {
    existing(database).map_err(|_| Error::Storage)
}

fn existing(database: &Path) -> io::Result<[u8; 32]> {
    let path = parent(database)?;
    let root = directory(path)?;
    if exists(&path.join(PENDING))? || exists(&path.join(NEW))? {
        return Err(invalid());
    }
    check_database(&root, database)?;
    read_id(&root, database, INSTALLATION)
}

fn create_layout(path: &Path, root: &File) -> io::Result<()> {
    create_directory(&path.join("maintenance"))?;
    write(&path.join(LOCK), &[])?;
    directory(&path.join("maintenance"))?.sync_all()?;
    create_directory(&path.join("recovery"))?;
    if !exists(&path.join("output"))? {
        create_directory(&path.join("output"))?;
    }
    root.sync_all()
}

pub(crate) fn publish_restore(stage: &Path, target: &Path, id: &[u8; 32]) -> Result<(), String> {
    let prepare = || -> io::Result<()> {
        let root = directory(stage)?;
        if stage.parent() != target.parent() || !exists(&stage.join("output"))? {
            return Err(invalid());
        }
        check_database(&root, &stage.join("state.db"))?;
        create_layout(stage, &root)?;
        let contents = record(&root, &target.join("state.db"), id)?;
        write(&stage.join(INSTALLATION), &contents)?;
        root.sync_all()
    };
    prepare().map_err(|error| error.to_string())
}

fn pending(path: &Path, root: &File, database: &Path) -> io::Result<[u8; 32]> {
    let mut id = [0; 32];
    getrandom::fill(&mut id).map_err(|_| invalid())?;
    write(&path.join(PENDING), &record(root, database, &id)?)?;
    directory(&path.join("maintenance"))?.sync_all()?;
    Ok(id)
}

fn publish(path: &Path, root: &File) -> io::Result<()> {
    renameat_with(
        CWD,
        path.join(PENDING),
        CWD,
        path.join(INSTALLATION),
        RenameFlags::NOREPLACE,
    )?;
    root.sync_all()?;
    directory(&path.join("maintenance"))?.sync_all()
}

pub(crate) fn initialize_fixture(database: &Path) -> Result<(), Error> {
    let path = parent(database).map_err(|_| Error::Storage)?;
    let root = directory(path).map_err(|_| Error::Storage)?;
    let _guard = acquire(root.try_clone().map_err(|_| Error::Storage)?)?;
    for name in [database.to_path_buf(), path.join(INSTALLATION)] {
        if exists(&name).map_err(|_| Error::Storage)? {
            return Err(Error::Storage);
        }
    }
    create_layout(path, &root).map_err(|_| Error::Storage)?;
    let _owner = owner(&root)?;
    let id = pending(path, &root, database).map_err(|_| Error::Storage)?;
    Store::create_bound(database, &id)?;
    root.sync_all().map_err(|_| Error::Storage)?;
    publish(path, &root).map_err(|_| Error::Storage)
}

fn busy(error: Error) -> String {
    if error == Error::OwnerBusy {
        "OwnerBusy. Another process owns the application-state directory. Stop it before retrying."
            .into()
    } else {
        invalid().to_string()
    }
}

fn require_contents(path: &Path, expected: &[&str]) -> io::Result<()> {
    let mut count = 0;
    for entry in fs::read_dir(path)? {
        let name = entry?.file_name();
        if !expected.iter().any(|item| name == *item) {
            return Err(invalid());
        }
        count += 1;
    }
    if count != expected.len() {
        return Err(invalid());
    }
    Ok(())
}

fn first_use(path: &Path, root: &File, database: &Path) -> io::Result<DispatchLock> {
    let mut expected = path.as_os_str().as_encoded_bytes().to_vec();
    expected.push(b'\n');
    if read(root, NEW, expected.len())? != expected {
        return Err(invalid());
    }
    let resume = exists(&path.join(PENDING))?;
    if resume {
        require_contents(path, &[NEW, "maintenance", "output", "recovery"])?;
        require_contents(&path.join("maintenance"), &["lock", "pending"])?;
        require_contents(&path.join("output"), &[])?;
        require_contents(&path.join("recovery"), &[])?;
    } else {
        require_contents(path, &[NEW])?;
        create_layout(path, root)?;
    }
    let guard = owner(root).map_err(|_| invalid())?;
    let id = if resume {
        let id = read_id(root, database, PENDING)?;
        open(root, Path::new(PENDING), OFlags::RDONLY | OFlags::NONBLOCK)?.sync_all()?;
        directory(&path.join("maintenance"))?.sync_all()?;
        id
    } else {
        pending(path, root, database)?
    };
    fs::remove_file(path.join(NEW))?;
    root.sync_all()?;
    Store::create_bound(database, &id)
        .map_err(|e| io::Error::other(format!("Cannot initialize state. {e:?}")))?;
    root.sync_all()?;
    publish(path, root)?;
    Ok(guard)
}

pub(crate) fn prepare(path: &Path) -> Result<DispatchLock, String> {
    let root = directory(path).map_err(|_| invalid().to_string())?;
    let _guard = acquire(root.try_clone().map_err(|e| e.to_string())?).map_err(busy)?;
    let database = path.join("state.db");
    if exists(&path.join(INSTALLATION)).map_err(|e| e.to_string())? {
        WorkRoot::open(path.join("output")).map_err(|error| format!("output root: {error:?}"))?;
        return lock(&database).map_err(busy);
    }
    if exists(&path.join(NEW)).map_err(|e| e.to_string())? {
        return first_use(path, &root, &database).map_err(|e| {
            format!(
                "Cannot verify first use. Check the new-installation file and state directory. {e}"
            )
        });
    }
    if !exists(&path.join(PENDING)).map_err(|e| e.to_string())? {
        return Err(invalid().to_string());
    }
    let guard = owner(&root).map_err(busy)?;
    let id = read_id(&root, &database, PENDING).map_err(|e| e.to_string())?;
    check_database(&root, &database).map_err(|_| invalid().to_string())?;
    Store::open_bound(&database, &id)
        .map_err(|e| format!("Cannot verify pending installation. {e:?}"))?;
    root.sync_all().map_err(|e| e.to_string())?;
    publish(path, &root).map_err(|e| e.to_string())?;
    Ok(guard)
}

#[cfg(test)]
pub(crate) mod tests;

pub(crate) fn check_journal(path: &Path) -> Result<bool, String> {
    fn inspect(path: &Path) -> io::Result<bool> {
        let root = directory(parent(path)?)?;
        let name = Path::new(path.file_name().ok_or_else(invalid)?);
        let mut header = [0; 20];
        open(&root, name, OFlags::RDONLY)?.read_exact(&mut header)?;
        if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
            return Err(invalid());
        }
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            if exists(Path::new(&sidecar))? {
                return Err(invalid());
            }
        }
        let mut journal = name.as_os_str().to_owned();
        journal.push("-journal");
        if !exists(&parent(path)?.join(&journal))? {
            return Ok(false);
        }
        open(&root, Path::new(&journal), OFlags::PATH)?;
        Ok(true)
    }
    inspect(path).map_err(|_| "UnsupportedSchema or unsafe SQLite journal. Check the installation and the previous release.".to_string())
}
