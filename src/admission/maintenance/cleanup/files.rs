use super::{Error, Intent};
use crate::{admission::KeyMac, installation, runtime::WorkRoot, supervision::RunId};
use hmac::Mac;
use rustix::fs::{
    AtFlags, Dir, Mode, OFlags, RenameFlags, ResolveFlags, openat2, renameat_with, unlinkat,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

const NAME: &str = "output-cleanup";
const STAGE: &str = "output-cleanup.pending";
const MAX_BYTES: u64 = 32768;

fn optional(root: &File, name: &str, flags: OFlags) -> io::Result<Option<File>> {
    match installation::open(root, Path::new(name), flags) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

pub(super) struct Directories {
    pub output: File,
    maintenance: File,
}

impl Directories {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let root =
            WorkRoot::open(path.parent().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?;
        let root = root.checked_directory().map_err(|_| Error::Storage)?;
        let directory = |name: &str| {
            installation::open(root, Path::new(name), OFlags::DIRECTORY | OFlags::RDONLY)
                .map_err(|_| Error::Storage)
        };
        Ok(Self {
            output: directory("output")?,
            maintenance: directory("maintenance")?,
        })
    }

    pub fn pending(&self) -> io::Result<bool> {
        Ok(optional(&self.maintenance, NAME, OFlags::PATH)?.is_some()
            || optional(&self.maintenance, STAGE, OFlags::PATH)?.is_some())
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        unlinkat(&self.maintenance, name, AtFlags::empty())?;
        self.maintenance.sync_all()
    }

    pub fn retire(&self) -> Result<(), Error> {
        self.remove(NAME).map_err(|_| Error::Storage)
    }

    pub fn read(&self, mut mac: KeyMac) -> Result<Option<Intent>, Error> {
        let file = optional(&self.maintenance, NAME, OFlags::RDONLY | OFlags::NONBLOCK)
            .map_err(|_| Error::Storage)?;
        if optional(&self.maintenance, STAGE, OFlags::PATH)
            .map_err(|_| Error::Storage)?
            .is_some()
        {
            if file.is_some() {
                return Err(Error::Storage);
            }
            self.remove(STAGE).map_err(|_| Error::Storage)?;
        }
        let Some(file) = file else {
            return Ok(None);
        };
        let mut data = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|_| Error::Storage)?;
        if data.len() as u64 > MAX_BYTES || data.len() <= 32 {
            return Err(Error::Storage);
        }
        let (tag, body) = data.split_at(32);
        mac.update(body);
        mac.verify_slice(tag).map_err(|_| Error::Storage)?;
        let intent = serde_json::from_slice(body).map_err(|_| Error::Storage)?;
        self.maintenance.sync_all().map_err(|_| Error::Storage)?;
        Ok(Some(intent))
    }

    pub fn publish(&self, mut mac: KeyMac, proof: &Intent) -> io::Result<()> {
        let body = serde_json::to_vec(proof)?;
        if body.len() as u64 + 32 > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        mac.update(&body);
        let root = &self.maintenance;
        let mut file = File::from(openat2(
            root,
            STAGE,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )?);
        file.write_all(&mac.finalize().into_bytes())?;
        file.write_all(&body)?;
        file.sync_all()?;
        installation::open(root, Path::new(STAGE), OFlags::PATH)?;
        #[cfg(test)]
        super::interrupt("before_authorization");
        renameat_with(root, STAGE, root, NAME, RenameFlags::NOREPLACE)?;
        root.sync_all()
    }
}

#[derive(Serialize, Deserialize, Eq, PartialEq, Clone, Copy)]
struct Stream {
    inode: u64,
    bytes: u64,
    changed: (i64, i64),
    digest: [u8; 32],
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
pub(super) struct Output {
    directory: u64,
    streams: [Option<Stream>; 2],
}

impl Output {
    pub fn inspect(root: &File, id: &RunId, sizes: [Option<u64>; 2]) -> io::Result<Option<Self>> {
        let Some(dir) = optional(root, id.as_str(), OFlags::DIRECTORY | OFlags::RDONLY)? else {
            return Ok(None);
        };
        let mut streams = [None; 2];
        for entry in Dir::read_from(&dir)? {
            let entry = entry?;
            let (index, name) = match entry.file_name().to_bytes() {
                b"." | b".." => continue,
                b"stdout.log" => (0, "stdout.log"),
                b"stderr.log" => (1, "stderr.log"),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            let file =
                installation::open(&dir, Path::new(name), OFlags::RDONLY | OFlags::NONBLOCK)?;
            let meta = file.metadata()?;
            if sizes[index] != Some(meta.len()) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut hash = Sha256::new();
            let mut input = file.take(meta.len() + 1);
            let mut buffer = [0; 32768];
            loop {
                let n = input.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            let after = input.get_ref().metadata()?;
            if input.limit() != 1
                || after.len() != meta.len()
                || after.ctime() != meta.ctime()
                || after.ctime_nsec() != meta.ctime_nsec()
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            streams[index] = Some(Stream {
                inode: meta.ino(),
                bytes: meta.len(),
                changed: (meta.ctime(), meta.ctime_nsec()),
                digest: hash.finalize().into(),
            });
        }
        Ok(Some(Self {
            directory: dir.metadata()?.ino(),
            streams,
        }))
    }

    pub fn sizes(&self) -> [Option<u64>; 2] {
        self.streams.map(|file| file.map(|f| f.bytes))
    }

    pub fn accepts(&self, current: &Self) -> bool {
        self.directory == current.directory
            && (self.streams == current.streams
                || (current.streams[0].is_none()
                    && (current.streams[1].is_none() || self.streams[1] == current.streams[1])))
    }
}
