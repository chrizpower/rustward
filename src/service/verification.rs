mod scan;
#[cfg(test)]
mod tests;

use crate::{
    admission::{self, Error, utc_ms},
    safety::Safety,
    telemetry::Event,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(24 * 3600);
const RETRY: Duration = Duration::from_secs(3600);
const LIMIT: Duration = Duration::from_secs(120);
const REPORT: &str = "maintenance/verification.json";
const PENDING: &str = "maintenance/verification.tmp";
const SNAPSHOT: &str = "maintenance/verification.db";
const JOURNAL: &str = "maintenance/verification.db-journal";
const INVALID: &str = "Cannot read verification status. Check the maintenance directory.";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Snapshot,
    Integrity,
    Records,
    Output,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Failure {
    Busy,
    Capacity,
    Deadline,
    Interrupted,
    Storage,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Busy => Self::Busy,
            _ => Self::Storage,
        }
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        admission::storage(error).into()
    }
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Report {
    started_ms: Option<i64>,
    stage: Option<Stage>,
    checked_runs: u64,
    finished_ms: Option<i64>,
    error: Option<Failure>,
    last_success_ms: Option<i64>,
    last_failure_ms: Option<i64>,
    last_failure_stage: Option<Stage>,
    requires_check: bool,
}

fn protected(file: &fs::Metadata) -> bool {
    file.is_file()
        && file.uid() == rustix::process::geteuid().as_raw()
        && file.mode() & 0o7777 == 0o600
}

fn private(path: &Path) -> io::Result<bool> {
    let file = match fs::symlink_metadata(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if protected(&file) && file.nlink() == 1 {
        Ok(true)
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

fn cleanup(root: &Path) -> io::Result<()> {
    for name in [PENDING, JOURNAL, SNAPSHOT] {
        let path = root.join(name);
        if private(&path)? {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn create(path: &Path) -> io::Result<File> {
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

impl Report {
    fn read(path: &Path) -> Result<Self, String> {
        let path = path.with_file_name(REPORT);
        match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)
        {
            Ok(file) => Self::read_file(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(_) => Err(INVALID.into()),
        }
    }

    fn read_file(file: File) -> Result<Self, String> {
        let metadata = file.metadata().map_err(|_| INVALID)?;
        // Atomic replacement can unlink a complete report after open.
        if !protected(&metadata) || metadata.nlink() > 1 {
            return Err(INVALID.into());
        }
        let mut data = Vec::new();
        file.take(4097)
            .read_to_end(&mut data)
            .map_err(|_| INVALID)?;
        if data.len() > 4096 {
            return Err(INVALID.into());
        }
        serde_json::from_slice(&data).map_err(|_| INVALID.into())
    }

    fn save(&self, root: &Path) -> io::Result<()> {
        let tmp = root.join(PENDING);
        let file = create(&tmp)?;
        serde_json::to_writer(&file, self)?;
        file.sync_all()?;
        fs::rename(tmp, root.join(REPORT))?;
        File::open(root.join("maintenance"))?.sync_all()
    }

    fn delay(&self, now: i64, interval: Duration) -> Duration {
        let Some(end) = self.finished_ms.filter(|ms| (0..=now).contains(ms)) else {
            return Duration::ZERO;
        };
        let delay = match self.error {
            None => interval,
            Some(Failure::Busy | Failure::Capacity | Failure::Deadline) => RETRY,
            Some(Failure::Interrupted | Failure::Storage) => Duration::ZERO,
        };
        delay.saturating_sub(Duration::from_millis((now - end) as u64))
    }

    fn run(&mut self, path: &Path, safety: &Safety, stop: &Arc<AtomicBool>) -> Result<(), Failure> {
        let root = path.parent().ok_or(Failure::Storage)?;
        self.started_ms = Some(utc_ms()?);
        self.finished_ms = None;
        self.error = None;
        let mut progress = |stage, count| {
            self.checked_runs = count;
            self.stage = Some(stage);
            self.save(root)
        };
        let result = scan::verify(path, safety, stop, &mut progress);
        if result == Err(Failure::Storage) {
            safety.state_failed();
        }
        cleanup(root)?;
        let end = utc_ms()?;
        self.finished_ms = Some(end);
        self.error = result.err();
        match self.error {
            None => {
                self.last_success_ms = Some(end);
                self.requires_check = false;
            }
            Some(Failure::Storage) => {
                self.last_failure_ms = Some(end);
                self.last_failure_stage = self.stage;
                self.requires_check = true;
            }
            _ => {}
        }
        self.save(root)?;
        if let Some(log) = safety.telemetry() {
            let event = Event::new("state_verification", "maintenance");
            log.log(match self.error {
                None => event.reason("complete"),
                Some(Failure::Busy) => event.reason("busy"),
                Some(Failure::Capacity) => event.reason("capacity"),
                Some(Failure::Deadline) => event.reason("deadline"),
                Some(Failure::Interrupted) => event.reason("interrupted"),
                Some(Failure::Storage) => event.error().reason("failed"),
            });
        }
        Ok(())
    }
}

pub(super) fn status(path: &Path) -> Result<serde_json::Value, String> {
    serde_json::to_value(Report::read(path)?).map_err(|_| INVALID.into())
}

pub(super) fn requires_check(path: &Path) -> Result<bool, String> {
    Ok(Report::read(path)?.requires_check)
}

pub(super) struct Worker {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

fn repeat(
    path: &Path,
    safety: &Safety,
    stop: &Arc<AtomicBool>,
    interval: Duration,
) -> Result<(), Failure> {
    crate::installation::identity(path)?;
    let mut report = Report::read(path).map_err(|_| Failure::Storage)?;
    cleanup(path.parent().ok_or(Failure::Storage)?)?;
    let mut delay = report.delay(utc_ms()?, interval);
    loop {
        let begin = Instant::now();
        while !stop.load(Ordering::Acquire) && !safety.failed() && begin.elapsed() < delay {
            thread::park_timeout(delay.saturating_sub(begin.elapsed()));
        }
        if stop.load(Ordering::Acquire) || safety.failed() {
            return Ok(());
        }
        report.run(path, safety, stop)?;
        delay = report.delay(utc_ms()?, interval);
    }
}

pub(super) fn start(path: &Path, safety: Safety) -> Result<Worker, String> {
    schedule(path, safety, INTERVAL)
}

fn schedule(path: &Path, safety: Safety, interval: Duration) -> Result<Worker, String> {
    let path = path.to_owned();
    let stop = Arc::new(AtomicBool::new(false));
    let quitting = stop.clone();
    let handle = thread::Builder::new()
        .name("rustward-verify".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                repeat(&path, &safety, &quitting, interval)
            }));
            if !matches!(result, Ok(Ok(()))) {
                safety.state_failed();
            }
        })
        .map_err(|error| format!("Cannot start periodic verification. {error}"))?;
    Ok(Worker {
        stop,
        handle: Some(handle),
    })
}
