use super::{Cleanup, CleanupReport, Failure, Pressure, Reason, Request, Storage};
use crate::{
    config::repository::digest,
    runtime::{Catalog, Protection},
};
use rustix::fs::{Mode, OFlags, RenameFlags, fstatvfs, openat, renameat_with};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::Path,
};

struct Usage {
    blocks: u64,
    available: u64,
    inodes: u64,
    free: u64,
    block_size: u64,
}

impl Usage {
    fn read(directory: &File) -> io::Result<Self> {
        let stat = fstatvfs(directory)?;
        Ok(Self {
            blocks: stat.f_blocks,
            available: stat.f_bavail,
            inodes: stat.f_files,
            free: stat.f_favail,
            block_size: stat.f_frsize,
        })
    }

    fn pressure(&self, percent: u8, inclusive: bool) -> bool {
        [(self.blocks, self.available), (self.inodes, self.free)]
            .into_iter()
            .any(|(total, available)| {
                let used = u128::from(total.saturating_sub(available)) * 100;
                let threshold = u128::from(percent) * u128::from(total);
                total != 0 && (used > threshold || (inclusive && used == threshold))
            })
    }
}

fn remove(directory: &File, catalog: &Catalog, name: &str) -> io::Result<bool> {
    let fd = File::from(openat(
        directory,
        name,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY,
        Mode::empty(),
    )?);
    with_checkout_lock(fd, |locked| remove_locked(directory, catalog, name, locked))
}

fn with_checkout_lock(
    fd: File,
    remove: impl FnOnce(&File) -> io::Result<bool>,
) -> io::Result<bool> {
    match fd.try_lock() {
        Err(TryLockError::WouldBlock) => return Ok(false),
        Err(TryLockError::Error(error)) => return Err(error),
        Ok(()) => (),
    }
    let result = remove(&fd);
    // A concurrent fork can keep the file description open after a failed removal.
    fd.unlock()?;
    result
}

fn remove_locked(directory: &File, catalog: &Catalog, name: &str, fd: &File) -> io::Result<bool> {
    let Ok(verified) = catalog.verify(name) else {
        return Ok(false);
    };
    let path = verified.path();
    if !path
        .join("tree")
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir())
        || !path
            .join("selection")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 130)
    {
        return Ok(false);
    }
    let mut selection = String::new();
    File::from(openat(
        fd,
        "selection",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
    .take(131)
    .read_to_string(&mut selection)?;
    let Some((policy, commit)) = selection
        .strip_suffix('\n')
        .and_then(|s| s.split_once('\n'))
    else {
        return Ok(false);
    };
    if !digest(policy)
        || !matches!(commit.len(), 40 | 64)
        || !commit
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Ok(false);
    }
    let locked = fd.metadata()?;
    let current = path.symlink_metadata()?;
    if (locked.dev(), locked.ino()) != (current.dev(), current.ino()) {
        return Ok(false);
    }
    let retired = format!(".retired-{}-{name}", locked.ino());
    renameat_with(
        directory,
        name,
        directory,
        retired.as_str(),
        RenameFlags::NOREPLACE,
    )?;
    fs::remove_dir_all(catalog.path().join(retired))?;
    directory.sync_all()?;
    Ok(true)
}

fn reclaim(
    path: &Path,
    directory: &File,
    req: &Request,
    pressure: Pressure,
    selected: Option<&str>,
    forced: bool,
) -> io::Result<Option<CleanupReport>> {
    let mut usage = Usage::read(directory)?;
    if !forced && !usage.pressure(pressure.high, true) {
        return Ok(None);
    }
    let catalog = Catalog::open_checkouts(
        path,
        Protection {
            preparation_uid: rustix::process::geteuid().as_raw(),
            execution_uid: req.execution_uid,
        },
    )
    .map_err(|_| io::ErrorKind::PermissionDenied)?;
    let mut candidates = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if digest(&name)
            && selected != Some(&name)
            && !req.protected.contains(&name)
            && entry.file_type()?.is_dir()
        {
            candidates.push((entry.metadata()?.modified()?, name));
        }
    }
    candidates.sort_unstable();
    let mut report = CleanupReport {
        result: Cleanup::NoEligible,
        reclaimed_bytes: 0,
    };
    for (_, name) in candidates {
        if !remove(directory, &catalog, &name)? {
            continue;
        }
        let after = Usage::read(directory)?;
        report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(
            after
                .available
                .saturating_sub(usage.available)
                .saturating_mul(after.block_size),
        );
        usage = after;
        if !usage.pressure(pressure.low, false) {
            report.result = Cleanup::Reclaimed;
            break;
        }
        report.result = Cleanup::Insufficient;
    }
    Ok(Some(report))
}

pub(super) fn prepare(
    path: &Path,
    directory: &File,
    req: &Request,
    selected: Option<&str>,
    mut publish: impl FnMut() -> Result<String, Failure>,
) -> Result<(String, Option<CleanupReport>), Failure> {
    let cleanup = |forced| {
        req.pressure.and_then(|pressure| {
            reclaim(path, directory, req, pressure, selected, forced).unwrap_or(Some(
                CleanupReport {
                    result: Cleanup::Failed,
                    reclaimed_bytes: 0,
                },
            ))
        })
    };
    let mut report = cleanup(false);
    let mut retried = false;
    let mut result = publish();
    if let Err(error) = &result {
        let diagnostic = error.diagnostic();
        if diagnostic.storage == Some(Storage::Checkout)
            && matches!(diagnostic.reason, Reason::Quota | Reason::NoSpace)
        {
            let prior = report.as_ref().map_or(0, |r| r.reclaimed_bytes);
            report = cleanup(true);
            if let Some(report) = &mut report {
                report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(prior);
                if matches!(report.result, Cleanup::Reclaimed | Cleanup::Insufficient) {
                    retried = true;
                    result = publish();
                }
            }
        }
    }
    match result {
        Ok(id) => Ok((id, report)),
        Err(error) => {
            let Some(report) = report else {
                return Err(error);
            };
            let mut diagnostic = error.diagnostic();
            diagnostic.cleanup = Some(report.result);
            diagnostic.reclaimed_bytes = report.reclaimed_bytes;
            diagnostic.retried = retried;
            Err(Failure::Detail(diagnostic))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Stage, worker::mode};
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        os::unix::fs::symlink,
        time::{Duration, SystemTime},
    };

    #[test]
    fn starts_at_high_and_stops_at_low_for_both_resources() {
        let mut usage = Usage {
            blocks: 100,
            available: 21,
            inodes: 100,
            free: 21,
            block_size: 1,
        };
        assert!(!usage.pressure(80, true));
        usage.available = 20;
        assert!(usage.pressure(80, true));
        usage.available = 35;
        usage.free = 20;
        assert!(usage.pressure(80, true));
        usage.free = 34;
        assert!(usage.pressure(65, false));
        usage.free = 35;
        assert!(!usage.pressure(65, false));
        usage.inodes = 0;
        usage.free = 0;
        assert!(!usage.pressure(80, true));
    }

    fn fixture() -> (tempfile::TempDir, File, Request) {
        let base = std::env::var_os("RUSTWARD_TEST_FIXTURE_ROOT")
            .unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
        let root = tempfile::tempdir_in(base).unwrap();
        mode(root.path(), 0o710).unwrap();
        let path = root.path().join("checkouts");
        fs::create_dir(&path).unwrap();
        mode(&path, 0o755).unwrap();
        let directory = File::open(&path).unwrap();
        directory.lock().unwrap();
        let req = Request {
            execution_uid: rustix::process::geteuid().as_raw() + 1,
            pressure: Some(Pressure { high: 100, low: 99 }),
            ..Request::default()
        };
        (root, directory, req)
    }

    fn add(path: &Path, number: u64) -> String {
        let selection = format!("{:064x}\n{:040x}\n", number, number);
        let hash = hex::encode(Sha256::digest(&selection));
        let source =
            format!("version=1\ndirectories=['tree']\n[files.selection]\nsha256='{hash}'\n");
        let id = crate::runtime::manifest_id(&source).unwrap();
        let root = path.join(&id);
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("tree")).unwrap();
        fs::write(root.join("selection"), selection).unwrap();
        fs::write(root.join("runtime.toml"), source).unwrap();
        for name in ["", "tree", "selection", "runtime.toml"] {
            let entry = root.join(name);
            mode(&entry, if entry.is_dir() { 0o755 } else { 0o444 }).unwrap();
        }
        File::open(&root)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(number))
            .unwrap();
        id
    }

    fn full() -> Failure {
        Failure::io(
            Stage::CheckoutWrite,
            Storage::Checkout,
            rustix::io::Errno::NOSPC.into(),
        )
    }

    #[test]
    fn retry_skips_protected_busy_selected_and_unverified_entries() {
        let (root, directory, mut req) = fixture();
        let path = root.path().join("checkouts");
        let busy = add(&path, 1);
        let lock = File::open(path.join(&busy)).unwrap();
        lock.lock_shared().unwrap();
        let selected = add(&path, 2);
        let protected = add(&path, 3);
        req.protected.push(protected.clone());
        let bad = add(&path, 4);
        symlink(path.join(&busy), path.join(&bad).join("unexpected")).unwrap();
        let link = "a".repeat(64);
        symlink(path.join(&busy), path.join(&link)).unwrap();
        fs::create_dir(path.join(".pending-test")).unwrap();
        let older = add(&path, 5);
        let newer = add(&path, 6);
        let mut attempts = 0;
        let (_, report) = prepare(&path, &directory, &req, Some(&selected), || {
            attempts += 1;
            if attempts == 1 {
                Err(full())
            } else {
                Ok(selected.clone())
            }
        })
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(report.unwrap().result, Cleanup::Reclaimed);
        assert!(!path.join(older).exists());
        for name in [
            &selected,
            &busy,
            &protected,
            &bad,
            &link,
            &newer,
            ".pending-test",
        ] {
            assert!(path.join(name).exists());
        }
    }

    #[test]
    fn failed_removal_releases_the_lock_even_with_a_duplicate_descriptor() {
        let root = tempfile::tempdir().unwrap();
        let fd = File::open(root.path()).unwrap();
        let inherited = fd.try_clone().unwrap();
        let retry = File::open(root.path()).unwrap();
        let error = with_checkout_lock(fd, |_| {
            assert!(matches!(retry.try_lock(), Err(TryLockError::WouldBlock)));
            Err(io::ErrorKind::AlreadyExists.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        retry.try_lock().unwrap();
        drop(inherited);
    }

    #[test]
    fn quota_retry_requires_enabled_cleanup_and_a_successful_removal() {
        let (root, directory, mut req) = fixture();
        let path = root.path().join("checkouts");
        let first = add(&path, 1);
        let quota = Failure::io(
            Stage::Manifest,
            Storage::Checkout,
            rustix::io::Errno::DQUOT.into(),
        );
        let pressure = req.pressure.take();
        assert_eq!(
            prepare(&path, &directory, &req, None, || Err(quota)).unwrap_err(),
            quota
        );
        assert!(path.join(&first).exists());
        req.pressure = pressure;
        let retired = path.join(format!(
            ".retired-{}-{first}",
            path.join(&first).metadata().unwrap().ino()
        ));
        fs::create_dir(&retired).unwrap();
        let failed = prepare(&path, &directory, &req, None, || Err(quota))
            .unwrap_err()
            .diagnostic();
        assert_eq!(failed.cleanup, Some(Cleanup::Failed));
        assert!(!failed.retried);
        assert!(path.join(&first).exists());
        fs::remove_dir(retired).unwrap();
        let retried = prepare(&path, &directory, &req, None, || Err(quota))
            .unwrap_err()
            .diagnostic();
        assert_eq!(retried.reason, Reason::Quota);
        assert!(retried.retried);
        assert!(!path.join(first).exists());
    }

    #[test]
    fn retries_only_once_after_removal_and_preserves_failure_details() {
        let (root, directory, req) = fixture();
        let path = root.path().join("checkouts");
        let fail = || {
            prepare(&path, &directory, &req, None, || Err(full()))
                .unwrap_err()
                .diagnostic()
        };
        let none = fail();
        assert_eq!(none.cleanup, Some(Cleanup::NoEligible));
        assert!(!none.retried);
        let first = add(&path, 1);
        let second = add(&path, 2);
        let denied = Failure::io(
            Stage::Manifest,
            Storage::Checkout,
            rustix::io::Errno::ACCESS.into(),
        );
        let cache = Failure::io(
            Stage::Cache,
            Storage::Cache,
            rustix::io::Errno::NOSPC.into(),
        );
        for failure in [denied, cache] {
            assert_eq!(
                prepare(&path, &directory, &req, None, || Err(failure)).unwrap_err(),
                failure
            );
        }
        assert!(path.join(&first).exists());
        let after = fail();
        assert!(after.retried);
        assert_eq!(after.reason, Reason::NoSpace);
        assert_eq!(after.stage, Stage::CheckoutWrite);
        assert_eq!(after.cleanup, Some(Cleanup::Reclaimed));
        assert!(!path.join(first).exists());
        assert!(path.join(second).exists());
    }
}
