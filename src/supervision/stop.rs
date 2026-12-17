use super::{Error, StopMode, StopOutcome};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default)]
pub(crate) struct Retry {
    last: Option<Instant>,
    delay: Duration,
}

impl Retry {
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|last| now.saturating_duration_since(last) >= self.delay)
    }

    pub(crate) fn record(&mut self, now: Instant) {
        self.last = Some(now);
        self.delay = (self.delay * 2).clamp(Duration::from_millis(100), Duration::from_secs(5));
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) enum StopState {
    #[default]
    Idle,
    Requested {
        first: Instant,
    },
    GracefulAccepted {
        first: Instant,
    },
    Retrying {
        first: Instant,
        mode: StopMode,
        discovery: bool,
        retry: Retry,
    },
}

impl StopState {
    pub(crate) fn request(&mut self, now: Instant) {
        if matches!(self, Self::Idle) {
            *self = Self::Requested { first: now };
        }
    }

    pub(crate) fn started(&self) -> Option<Instant> {
        match *self {
            Self::Idle => None,
            Self::Requested { first }
            | Self::GracefulAccepted { first }
            | Self::Retrying { first, .. } => Some(first),
        }
    }

    pub(crate) fn progress(&mut self) {
        if let Self::Retrying { first, .. } = *self {
            *self = Self::Requested { first };
        }
    }

    pub(crate) fn due(
        &self,
        now: Instant,
        grace_period: Duration,
        known: bool,
    ) -> Option<StopMode> {
        let mode = if now.saturating_duration_since(self.started()?) >= grace_period {
            StopMode::Force
        } else {
            StopMode::Graceful
        };
        match *self {
            Self::GracefulAccepted { .. } if mode == StopMode::Graceful => None,
            Self::Retrying {
                mode: previous,
                discovery,
                retry,
                ..
            } if previous == mode && !(discovery && known) && !retry.due(now) => None,
            _ => Some(mode),
        }
    }

    pub(crate) fn discovery_failed(&mut self, now: Instant, mode: StopMode) {
        self.retry(now, mode, true);
    }

    pub(crate) fn record_stop(
        &mut self,
        now: Instant,
        mode: StopMode,
        outcome: Result<StopOutcome, Error>,
    ) -> bool {
        let accepted = outcome == Ok(StopOutcome::Accepted);
        if accepted && mode == StopMode::Graceful {
            *self = Self::GracefulAccepted {
                first: self.started().unwrap(),
            };
        } else {
            self.retry(now, mode, false);
        }
        accepted
    }

    fn retry(&mut self, now: Instant, mode: StopMode, discovery: bool) {
        let mut retry = match *self {
            Self::Retrying {
                mode: previous,
                discovery: prior,
                retry,
                ..
            } if previous == mode && prior == discovery => retry,
            _ => Retry::default(),
        };
        retry.record(now);
        *self = Self::Retrying {
            first: self.started().unwrap(),
            mode,
            discovery,
            retry,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use StopMode::{Force, Graceful};

    #[test]
    fn force_retries_continue_at_the_limit_after_acceptance_or_failure() {
        for outcome in [
            Ok(StopOutcome::Accepted),
            Ok(StopOutcome::Missing),
            Ok(StopOutcome::Uncertain),
            Err(Error::Unavailable),
        ] {
            let grace_period = Duration::from_secs(1);
            let mut stop = StopState::default();
            let start = Instant::now();
            assert_eq!(stop.due(start, grace_period, true), None);
            stop.request(start);
            assert_eq!(stop.due(start, grace_period, true), Some(Graceful));
            assert!(stop.record_stop(start, Graceful, Ok(StopOutcome::Accepted)));
            stop.progress();
            assert_eq!(
                stop.due(start + Duration::from_millis(999), grace_period, true),
                None
            );
            let mut now = start + grace_period;
            for delay in [100, 200, 400, 800, 1600, 3200, 5000, 5000] {
                stop.request(now);
                assert_eq!(stop.due(now, grace_period, true), Some(Force));
                assert_eq!(
                    stop.record_stop(now, Force, outcome),
                    outcome == Ok(StopOutcome::Accepted)
                );
                now += Duration::from_millis(delay);
                assert_eq!(
                    stop.due(now - Duration::from_millis(1), grace_period, true),
                    None
                );
            }
            assert_eq!(stop.due(now, grace_period, true), Some(Force));
            stop.record_stop(now, Force, outcome);
            stop.progress();
            assert_eq!(stop.due(now, grace_period, true), Some(Force));
            assert_eq!(stop.started(), Some(start));
        }
    }

    #[test]
    fn identity_and_grace_deadline_override_discovery_delay() {
        let start = Instant::now();
        let grace_period = Duration::from_millis(150);
        let mut stop = StopState::default();
        stop.request(start);
        stop.discovery_failed(start, Graceful);
        assert_eq!(stop.due(start, grace_period, false), None);
        assert_eq!(stop.due(start, grace_period, true), Some(Graceful));
        let next = start + Duration::from_millis(100);
        assert_eq!(stop.due(next, grace_period, false), Some(Graceful));
        stop.discovery_failed(next, Graceful);
        assert_eq!(
            stop.due(start + grace_period, grace_period, false),
            Some(Force)
        );
    }
}
