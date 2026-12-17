use crate::{
    capture::Monitor,
    safety::Safety,
    supervision::{Cleanup, ExecutionIdentity, Observation, RunId, StopState, Supervisor},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(super) struct Entry {
    pub id: RunId,
    pub identity: Option<ExecutionIdentity>,
    pub cleaned: bool,
    pub called: bool,
    pub grace_period: Duration,
    pub stop: StopState,
    pub uncertain: bool,
    pub monitor: Option<Monitor>,
}
#[derive(Clone)]
pub(super) struct Registry {
    entries: Arc<Mutex<BTreeMap<String, Entry>>>,
    pub safety: Safety,
}
impl Registry {
    pub fn new(safety: Safety) -> Self {
        Self {
            entries: Arc::default(),
            safety,
        }
    }
    pub fn insert(
        &self,
        id: RunId,
        identity: Option<ExecutionIdentity>,
        cleaned: bool,
        called: bool,
        grace_period: Duration,
    ) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                id.as_str().into(),
                Entry {
                    id,
                    identity,
                    cleaned,
                    called,
                    grace_period,
                    stop: StopState::default(),
                    uncertain: false,
                    monitor: None,
                },
            );
    }
    pub fn update(&self, id: &str, apply: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(id)
        {
            apply(entry);
        }
    }
    pub fn monitor(&self, id: &str, monitor: Monitor) {
        self.update(id, |entry| entry.monitor = Some(monitor));
    }
    pub fn stop_requested(&self, id: &str) -> bool {
        self.safety.failed()
            || self
                .entries
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(id)
                .is_some_and(|entry| entry.stop.started().is_some())
    }
    pub fn snapshots(&self) -> Vec<Entry> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect()
    }
    pub fn remove(&self, id: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id);
    }
    pub fn step(&self, supervisor: &mut impl Supervisor, now: Instant) {
        let entries = self.snapshots();
        if entries
            .iter()
            .any(|entry| entry.monitor.as_ref().is_some_and(Monitor::storage_failed))
        {
            self.safety.fail();
        }
        for mut entry in entries {
            let capture_fault = entry.monitor.as_ref().and_then(Monitor::failure).is_some();
            if self.safety.failed() || capture_fault {
                entry.stop.request(now);
                self.update(entry.id.as_str(), |state| {
                    state.stop.request(now);
                });
            }
            if !entry.called || entry.cleaned {
                continue;
            }
            let Some(mode) = entry
                .stop
                .due(now, entry.grace_period, entry.identity.is_some())
            else {
                continue;
            };
            if entry.identity.is_none() {
                match supervisor.observe(&entry.id, None) {
                    Ok(Observation::Known {
                        identity,
                        cleanup,
                        state,
                        exit,
                    }) if identity.valid() && state.accepts(exit.as_ref(), cleanup) => {
                        entry.identity = Some(identity.clone());
                        entry.cleaned = cleanup == Cleanup::Confirmed;
                        self.update(entry.id.as_str(), |state| {
                            if state.identity.is_none() {
                                state.identity = Some(identity);
                            }
                            state.cleaned |= entry.cleaned;
                        });
                    }
                    _ => {
                        self.update(entry.id.as_str(), |state| {
                            state.uncertain = true;
                            state.stop.discovery_failed(now, mode);
                        });
                        continue;
                    }
                }
            }
            if entry.cleaned {
                continue;
            }
            let outcome = supervisor.stop(&entry.id, entry.identity.as_ref().unwrap(), mode);
            self.update(entry.id.as_str(), |state| {
                state.uncertain |= !state.stop.record_stop(now, mode, outcome);
            });
        }
    }
}
pub(super) struct Guard {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    registry: Registry,
}
impl Guard {
    pub fn start<S: Supervisor + Send + 'static>(
        mut supervisor: S,
        registry: Registry,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let quitting = stop.clone();
        let shared = registry.clone();
        let worker = thread::Builder::new()
            .name("rustward-emergency".into())
            .spawn(move || {
                loop {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        shared.step(&mut supervisor, Instant::now())
                    }));
                    if result.is_err() {
                        shared.safety.fail();
                        break;
                    }
                    if quitting.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
            registry,
        })
    }
    pub fn failed(&self) -> bool {
        self.worker.as_ref().is_some_and(JoinHandle::is_finished)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if !self.registry.snapshots().is_empty() {
            self.registry.safety.fail();
        }
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
