use super::{CleanupReport, Failure, Pressure, Reply};
use crate::safety::Safety;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

pub(crate) struct Protection {
    database: PathBuf,
    pub(super) waiting: super::batch::Waiting,
    pending: Mutex<Vec<Weak<String>>>,
    pub pressure: Pressure,
    safety: Safety,
}

impl Protection {
    pub fn new(database: PathBuf, safety: Safety) -> Self {
        Self {
            database,
            waiting: Default::default(),
            safety,
            pressure: Pressure { high: 80, low: 65 },
            pending: Mutex::default(),
        }
    }

    pub(super) fn pin(&self, manifest: String) -> Result<Arc<String>, Failure> {
        let pin = Arc::new(manifest);
        let mut pending = self.pending.lock().map_err(|_| Failure::Storage)?;
        pending.retain(|item| item.strong_count() > 0);
        pending.push(Arc::downgrade(&pin));
        Ok(pin)
    }

    pub(crate) fn protected(&self) -> Option<Vec<String>> {
        // The permit can release its reference as soon as SQLite records the manifest.
        // Read pending references first to cover that transition.
        let mut ids: Vec<_> = self
            .pending
            .lock()
            .ok()?
            .iter()
            .filter_map(Weak::upgrade)
            .map(|id| (*id).clone())
            .collect();
        let saved = crate::admission::maintenance::repository_references(&self.database).ok()?;
        ids.extend(saved.manifests);
        ids.sort_unstable();
        ids.dedup();
        (ids.len() <= super::MAX_PROTECTED
            && ids.iter().all(|id| crate::config::repository::digest(id)))
        .then_some(ids)
    }

    pub(super) fn observe(&self, reply: &Reply) {
        let report = match reply {
            Ok(checkout) => checkout.cleanup,
            Err(failure) => {
                let d = failure.diagnostic();
                d.cleanup.map(|result| CleanupReport {
                    result,
                    reclaimed_bytes: d.reclaimed_bytes,
                })
            }
        };
        if let (Some(report), Some(telemetry)) = (report, self.safety.telemetry()) {
            telemetry.repository_cleanup(report.result, report.reclaimed_bytes);
        }
    }
}
