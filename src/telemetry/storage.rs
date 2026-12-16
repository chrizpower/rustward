use std::{
    fmt::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rustix::fs::{Mode, OFlags, fstatvfs, open, openat};

use super::{Event, Telemetry};

const INTERVAL: Duration = Duration::from_secs(30);
const DIRECTORY: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Default)]
pub(super) struct Storage(Mutex<Option<Sample>>);

struct Sample {
    at: Instant,
    cache: Option<[u64; 4]>,
    checkout: Option<[u64; 4]>,
}

impl Sample {
    fn read(root: &Path) -> Self {
        let at = Instant::now();
        let directory = open(root, DIRECTORY, Mode::empty()).ok();
        let read = |name: &str| {
            let fd = openat(directory.as_ref()?, name, DIRECTORY, Mode::empty()).ok()?;
            let stat = fstatvfs(fd).ok()?;
            Some([
                stat.f_blocks.checked_mul(stat.f_frsize)?,
                stat.f_bavail.checked_mul(stat.f_frsize)?,
                stat.f_files,
                stat.f_favail,
            ])
        };
        Self {
            at,
            cache: read("cache"),
            checkout: read("checkouts"),
        }
    }
}

impl Storage {
    pub(super) fn render(&self, out: &mut String) {
        let guard = self.0.lock().unwrap();
        let Some(sample) = guard.as_ref().filter(|s| s.at.elapsed() < INTERVAL * 2) else {
            return;
        };
        for (index, name) in [
            "capacity_bytes",
            "available_bytes",
            "capacity_inodes",
            "available_inodes",
        ]
        .iter()
        .enumerate()
        {
            writeln!(out, "# TYPE rustward_repository_{name} gauge").unwrap();
            for (storage, values) in [("cache", sample.cache), ("checkout", sample.checkout)] {
                if let Some(values) = values {
                    writeln!(
                        out,
                        "rustward_repository_{name}{{storage=\"{storage}\"}} {}",
                        values[index]
                    )
                    .unwrap();
                }
            }
        }
    }
}

impl Telemetry {
    pub(crate) fn monitor_repository(&self, root: PathBuf) {
        let inner = Arc::downgrade(&self.inner);
        let worker = std::thread::Builder::new()
            .name("rustward-repository-metrics".into())
            .spawn(move || {
                while inner.strong_count() != 0 {
                    let sample = Sample::read(&root);
                    let Some(service) = inner.upgrade() else {
                        break;
                    };
                    *service.metrics.storage.0.lock().unwrap() = Some(sample);
                    drop(service);
                    std::thread::sleep(INTERVAL);
                }
            });
        if worker.is_err() {
            self.log(Event::new("repository_metrics_failed", "telemetry").error());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn sampler_does_not_need_access_to_cache_contents() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        fs::create_dir(&cache).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o000)).unwrap();
        let telemetry = Telemetry::start(|_| Ok(())).unwrap();
        telemetry.monitor_repository(root.path().to_owned());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !telemetry
            .scrape()
            .contains("rustward_repository_capacity_bytes{storage=\"cache\"}")
        {
            assert!(Instant::now() < deadline, "missing cache sample");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fs::metadata(cache).unwrap().permissions().mode() & 0o777, 0);
    }

    #[test]
    fn scrape_uses_recent_samples_and_omits_missing_storage() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let checkouts = root.path().join("checkouts");
        fs::create_dir(&cache).unwrap();
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(&checkouts).unwrap();

        let telemetry = Telemetry::start(|_| Ok(())).unwrap();
        let storage = &telemetry.inner.metrics.storage;
        *storage.0.lock().unwrap() = Some(Sample::read(root.path()));
        fs::remove_dir(&cache).unwrap();
        symlink(&checkouts, &cache).unwrap();
        let scrape = telemetry.scrape();
        for name in [
            "capacity_bytes",
            "available_bytes",
            "capacity_inodes",
            "available_inodes",
        ] {
            for label in ["cache", "checkout"] {
                let prefix = format!("rustward_repository_{name}{{storage=\"{label}\"}} ");
                assert!(scrape.lines().any(|line| {
                    line.strip_prefix(&prefix)
                        .is_some_and(|value| value.parse::<u64>().is_ok())
                }));
            }
        }
        *storage.0.lock().unwrap() = Some(Sample::read(root.path()));
        assert!(!telemetry.scrape().contains("storage=\"cache\""));
        assert!(telemetry.scrape().contains("storage=\"checkout\""));
        storage.0.lock().unwrap().as_mut().unwrap().at -= INTERVAL * 2;
        assert!(!telemetry.scrape().contains("storage=\"checkout\""));
    }
}
