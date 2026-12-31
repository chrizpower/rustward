use std::{
    num::{NonZeroU32, NonZeroU64},
    path::{Component, Path, PathBuf},
};

use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub version: u32,
    #[serde(default)]
    pub definitions: Definitions,
    pub storage: Storage,
    #[serde(default)]
    pub execution: Execution,
    #[serde(default)]
    pub repository_sources: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) credentials: super::Credentials,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub retention: Retention,
    #[serde(default)]
    pub run_resources: RunResources,
    #[serde(default)]
    pub telemetry: Telemetry,
    pub email: Option<Email>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Execution {
    pub supervisor: SupervisorKind,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SupervisorKind {
    #[default]
    Systemd,
    Native,
}

impl SupervisorKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Native => "native",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Email {
    pub relay: String,
    #[serde(default = "smtp_port")]
    pub port: std::num::NonZeroU16,
    #[serde(deserialize_with = "address")]
    pub from: lettre::Address,
    #[serde(deserialize_with = "address")]
    pub to: lettre::Address,
}

fn smtp_port() -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(25).unwrap()
}

fn address<'de, D: serde::Deserializer<'de>>(source: D) -> Result<lettre::Address, D::Error> {
    let value = String::deserialize(source)?;
    if value.is_ascii()
        && !value.contains(char::is_control)
        && let Ok(address) = value.parse()
    {
        return Ok(address);
    }
    Err(serde::de::Error::custom("expected one ASCII email address"))
}

fn valid_relay(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
        || (host.len() <= 253
            && host
                .strip_suffix('.')
                .unwrap_or(host)
                .split('.')
                .all(|label| {
                    (1..=63).contains(&label.len())
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }))
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct RunResources {
    pub memory_max_bytes: Option<NonZeroU64>,
    pub tasks_max: Option<NonZeroU32>,
    pub cpu_quota_percent: Option<NonZeroU32>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Definitions {
    pub tasks: PathBuf,
    pub schedules: PathBuf,
}

impl Default for Definitions {
    fn default() -> Self {
        Self {
            tasks: "tasks".into(),
            schedules: "schedules".into(),
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    pub state_directory: PathBuf,
    #[serde(default = "automatic_upgrade")]
    pub automatic_upgrade: bool,
}

fn automatic_upgrade() -> bool {
    true
}

impl Storage {
    pub fn state_database(&self) -> PathBuf {
        self.state_directory.join("state.db")
    }
    pub fn log_directory(&self) -> PathBuf {
        self.state_directory.join("output")
    }

    pub(crate) fn check_separate(&self, name: &str, path: &Path) -> Result<(), String> {
        let state = &self.state_directory;
        let other = normalized_path(path);
        if state.starts_with(&other) || other.starts_with(state) {
            return Err(format!(
                "Keep {name} separate from the application-state directory"
            ));
        }
        Ok(())
    }
}

pub(super) fn normalized_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            result.pop();
        } else {
            result.push(component);
        }
    }
    result
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub active_runs: u32,
    pub queued_runs: u32,
    pub checkout_cleanup_start_percent: u8,
    pub checkout_cleanup_stop_percent: u8,
    pub log_bytes_per_run: u64,
    pub retained_log_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            active_runs: 1,
            queued_runs: 100,
            checkout_cleanup_start_percent: 80,
            checkout_cleanup_stop_percent: 65,
            log_bytes_per_run: 10 * 1024 * 1024,
            retained_log_bytes: 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Retention {
    pub days: u32,
}

impl Default for Retention {
    fn default() -> Self {
        Self { days: 30 }
    }
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Telemetry {
    pub metrics: bool,
}

impl Service {
    pub(super) fn parse(source: &str, base: &Path) -> Result<Self, String> {
        let mut service: Self = toml::from_str(source).map_err(|e| e.to_string())?;
        if service
            .email
            .as_ref()
            .is_some_and(|email| !valid_relay(&email.relay))
        {
            return Err("email.relay must be a host name or IP address".into());
        }
        if service.limits.checkout_cleanup_start_percent > 100
            || service.limits.checkout_cleanup_stop_percent
                >= service.limits.checkout_cleanup_start_percent
        {
            return Err("Checkout cleanup requires 0 <= stop < start <= 100 percent".into());
        }
        if service.version != 2 {
            return Err(
                "version: only version 2 is supported; split legacy task lists into files".into(),
            );
        }
        if !service
            .repository_sources
            .iter()
            .all(|(name, id)| super::valid_credential_name(name) && super::repository::digest(id))
        {
            return Err("invalid repository source name or policy digest".into());
        }
        for path in [
            &mut service.definitions.tasks,
            &mut service.definitions.schedules,
            &mut service.storage.state_directory,
        ] {
            if path.as_os_str().is_empty() || path.as_os_str().as_encoded_bytes().contains(&0) {
                return Err("service paths must be nonempty and contain no NUL".into());
            }
            if path.is_relative() {
                *path = base.join(&path);
            }
        }
        let state = &service.storage.state_directory;
        if state.as_os_str() != normalized_path(state).as_os_str() {
            return Err("Use a normalized path for storage.state_directory".into());
        }
        service
            .storage
            .check_separate("definitions.tasks", &service.definitions.tasks)?;
        service
            .storage
            .check_separate("definitions.schedules", &service.definitions.schedules)?;
        Ok(service)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supervisor_selection_requires_an_explicit_supported_name() {
        let parse = |extra: &str| {
            Service::parse(
                &format!("version=2\n[storage]\nstate_directory='state'\n{extra}"),
                Path::new("/"),
            )
        };
        assert_eq!(
            parse("").unwrap().execution.supervisor,
            SupervisorKind::Systemd
        );
        for kind in [SupervisorKind::Systemd, SupervisorKind::Native] {
            assert_eq!(
                parse(&format!("[execution]\nsupervisor='{}'", kind.name()))
                    .unwrap()
                    .execution
                    .supervisor,
                kind
            );
        }
        for extra in ["supervisor='auto'", "supervisor='Native'", "supervisors=[]"] {
            assert!(parse(&format!("[execution]\n{extra}")).is_err());
        }
    }

    #[test]
    fn checkout_cleanup_percentages_must_be_ordered() {
        let parse = |start, stop| {
            Service::parse(
                &format!(
                    "version=2\n[storage]\nstate_directory='state'\n[limits]\ncheckout_cleanup_start_percent={start}\ncheckout_cleanup_stop_percent={stop}"
                ),
                Path::new("/"),
            )
        };
        for (start, stop) in [(0, 0), (80, 80), (101, 65), (40, 60)] {
            assert!(parse(start, stop).is_err());
        }
        assert!(parse(100, 0).is_ok());
    }

    #[test]
    fn run_resource_limits_are_optional_positive_integers() {
        let source = "version=2\n[storage]\nstate_directory='state'\n";
        let parse = |extra: &str| Service::parse(&format!("{source}{extra}"), Path::new("/"));
        assert_eq!(parse("").unwrap().run_resources, RunResources::default());
        let limits = parse(
            "[run_resources]\nmemory_max_bytes=67108864\ntasks_max=32\ncpu_quota_percent=150",
        )
        .unwrap()
        .run_resources;
        assert_eq!(limits.memory_max_bytes.unwrap().get(), 67_108_864);
        assert_eq!(limits.tasks_max.unwrap().get(), 32);
        assert_eq!(limits.cpu_quota_percent.unwrap().get(), 150);
        for invalid in [
            "memory_max_bytes=0",
            "tasks_max=-1",
            "cpu_quota_percent=0",
            "unknown=1",
        ] {
            assert!(parse(&format!("[run_resources]\n{invalid}")).is_err());
        }
    }
    #[test]
    fn validate_email_settings() {
        let parse = |extra: &str| {
            Service::parse(
                &format!(
                    "version=2\n[storage]\nstate_directory='state'\n[email]\nfrom='rustward@example.org'\n{extra}"
                ),
                Path::new("/"),
            )
        };
        let valid = "relay='mail.example.org'\nto='admin@example.org'";
        assert_eq!(parse(valid).unwrap().email.unwrap().port.get(), 25);
        for invalid in [
            "relay='host:25'\nto='admin@example.org'",
            "relay='localhost'",
            "relay='localhost'\nto='bad'",
            "relay='localhost'\nto=\"a@example.org\\r\\nBcc: b@example.org\"",
        ] {
            assert!(parse(invalid).is_err());
        }
        assert!(parse(&format!("{valid}\nport=0")).is_err());
    }
}
