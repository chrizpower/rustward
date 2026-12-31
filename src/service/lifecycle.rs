use std::{fs, io::Write, path::Path};

use rusqlite::Connection;
use rustix::fs::{Access, AtFlags, CWD, accessat, statvfs};
use serde_json::json;

use super::{maintenance::recovery, state_error, verification};
use crate::{
    admission::{
        Error,
        maintenance::{self, cleanup},
        schema,
    },
    config, dispatch, installation,
    telemetry::Event,
};

const MIB: u64 = 1 << 20;
pub(super) const MAX_DATABASE: u64 = 64 * MIB;
const MAX_RECORDS: u64 = 25_000;
const HOLD: &str = "Closed. Finish restore review with rustward state reviews, decide and release.";
const PREVIOUS: &str =
    "Recover unfinished work with the previous release and its supervisor. Drain before upgrade.";

fn progress(stage: &'static str) {
    let event = Event::new("state_preparation", "maintenance").reason(stage);
    if let Ok(line) = serde_json::to_string(&event) {
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

fn capacity(bytes: u64, records: u64, available: u64) -> Result<(), String> {
    if bytes > MAX_DATABASE || records > MAX_RECORDS {
        return Err(format!(
            "Upgrade exceeds the tested limit of {MAX_DATABASE} bytes or {MAX_RECORDS} runs and acknowledgements. Keep the previous release."
        ));
    }
    let required = 4 * bytes + 16 * MIB;
    if available < required {
        return Err(format!(
            "Free at least {required} bytes for recovery and conversion, then retry."
        ));
    }
    Ok(())
}

fn resources(path: &Path, db: &Connection, installed: bool) -> Result<(), String> {
    let root = path.parent().ok_or("Missing state directory")?;
    let writable = |p: &Path| {
        accessat(CWD, p, Access::WRITE_OK, AtFlags::EACCESS)
            .map_err(|_| "Check state ownership, write permissions and mount options.")
    };
    writable(path)?;
    writable(root)?;
    if installed {
        writable(&root.join("recovery"))?;
        writable(&root.join("maintenance"))?;
    }
    let bytes = fs::metadata(path).map_err(|e| e.to_string())?.len();
    let stat = statvfs(root).map_err(|e| e.to_string())?;
    let available = stat.f_bavail.saturating_mul(stat.f_frsize);
    capacity(bytes, 0, available)?;
    let records = db
        .query_row(
            "SELECT (SELECT count(*) FROM runs)+(SELECT count(*) FROM acknowledgements)",
            [],
            |r| r.get::<_, u32>(0),
        )
        .map_err(|_| "Cannot count saved records")?;
    capacity(bytes, records.into(), available)
}

fn verification_error(error: Error) -> String {
    match error {
        Error::Storage => "Storage. Cannot verify saved records. Check storage and preserve the database and recovery files for inspection.".into(),
        Error::UnsupportedSchema => "UnsupportedSchema. Check the release, catalog and migration history. Keep the original files.".into(),
        other => state_error(other),
    }
}

fn verify_database(db: &Connection) -> Result<(), String> {
    progress("integrity");
    maintenance::check_database(db).map_err(verification_error)?;
    progress("records");
    maintenance::verify_all(db).map_err(verification_error)
}

fn verify(path: &Path, db: &Connection) -> Result<(), String> {
    verify_database(db)?;
    progress("output");
    recovery::verify_output(path, db)
}

pub(super) fn convert_copy(path: &Path, id: &[u8; 32]) -> Result<(), String> {
    let (db, prefix) = schema::supported(path, id).map_err(state_error)?;
    if !schema::pending(prefix).is_empty() {
        resources(path, &db, false)?;
        drop(db);
        schema::upgrade(path, id, prefix).map_err(state_error)?;
    }
    Ok(())
}

struct State {
    id: [u8; 32],
    prefix: usize,
    db: Connection,
    held: bool,
}

impl State {
    fn read(path: &Path, write: bool) -> Result<Self, String> {
        let id = installation::identity(path).map_err(state_error)?;
        let journal = installation::check_journal(path)?;
        if journal && write {
            progress("journal_recovery");
            drop(schema::writer(path).map_err(state_error)?);
        }
        let (db, prefix) = schema::supported(path, &id).map_err(|error| {
            if journal && !write {
                "Cannot inspect SQLite with a journal present. Stop the service and run rustward state upgrade <rustward.toml> for recovery.".into()
            } else {
                verification_error(error)
            }
        })?;
        let phase: String = db
            .query_row("SELECT phase FROM restore_control WHERE id=1", [], |r| {
                r.get(0)
            })
            .map_err(|_| "Cannot read restore state")?;
        if phase == "backup" {
            return Err("Use rustward state restore to install a backup.".into());
        }
        Ok(Self {
            id,
            prefix,
            db,
            held: phase == "review",
        })
    }

    fn check(
        &self,
        path: &Path,
        settings: &config::Service,
        interrupted: bool,
    ) -> Result<Option<usize>, String> {
        if interrupted {
            if self.held {
                return Err("Unexpected output cleanup during restore. Preserve this installation for inspection.".into());
            }
            recovery::require_empty(path)?;
        }
        if self.held {
            maintenance::verify_hold(&self.db).map_err(state_error)?;
        } else {
            dispatch::owner::check(&self.db, settings.execution.supervisor).map_err(state_error)?;
        }
        if !schema::pending(self.prefix).is_empty() {
            let active: bool = self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE dispatched=1 AND phase!='completed')",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(|_| "Cannot check active work")?;
            if active && !self.held {
                return Err(PREVIOUS.into());
            }
            resources(path, &self.db, true)?;
        }
        recovery::inspect(path, &self.id)
    }
}

pub(super) struct Preparation {
    state: State,
    verify_current: bool,
    recovery_point: bool,
    interrupted: bool,
}

pub(super) fn preflight(settings: &config::Service, startup: bool) -> Result<Preparation, String> {
    let path = &settings.storage.state_database();
    let state = State::read(path, true)?;
    let pending = schema::pending(state.prefix);
    let interrupted = cleanup::pending(path).map_err(state_error)?;
    if startup && state.held && !interrupted {
        if !pending.is_empty() {
            return Err("Closed. Run rustward state upgrade <rustward.toml> before completing restore review.".into());
        }
        return Err(HOLD.into());
    }
    if startup && !pending.is_empty() && !settings.storage.automatic_upgrade {
        return Err("Automatic upgrade disabled. Stop the service, then run rustward state upgrade <rustward.toml>.".into());
    }
    let recovery_point = state.check(path, settings, interrupted)?.is_some();
    let verify_current = verification::requires_check(path)? || recovery_point || !startup;
    Ok(Preparation {
        state,
        verify_current,
        recovery_point,
        interrupted,
    })
}

impl Preparation {
    pub(super) fn apply(self, path: &Path) -> Result<Vec<&'static str>, String> {
        let state = self.state;
        let pending = schema::pending(state.prefix);
        if self.interrupted {
            progress("output_cleanup");
            verify_database(&state.db)?;
            cleanup::recover(path, |tx, authorized| {
                recovery::verify_other_output(path, tx, authorized)
                    .map_err(|_| Error::OutputUnavailable)
            }).map_err(|error| format!("Cannot recover retained output. {} Preserve state and check storage before retrying.", state_error(error)))?;
        }
        if pending.is_empty() {
            if self.verify_current || self.interrupted {
                verify(path, &state.db)?;
            }
            if self.recovery_point {
                drop(state);
                recovery::cleanup(path)?;
            }
            return Ok(pending);
        }
        let State { id, prefix, db, .. } = state;
        verify(path, &db)?;
        drop(db);
        progress("recovery_point");
        recovery::ensure(path, &id, prefix)?;
        for step in &pending {
            progress(step);
        }
        let result = schema::upgrade(path, &id, prefix);
        let target = State::read(path, true)?;
        if target.id != id || !schema::pending(target.prefix).is_empty() {
            let reason = result
                .err()
                .map(verification_error)
                .unwrap_or_else(|| "Unexpected history or identity.".into());
            return Err(format!(
                "Upgrade not confirmed. {reason} Check storage and retry with the same release. Keep the recovery point."
            ));
        }
        if result.is_err() {
            progress("commit_reply_uncertain");
        }
        verify(path, &target.db)?;
        drop(target);
        recovery::cleanup(path)?;
        progress("upgrade_complete");
        Ok(pending)
    }
}

pub(super) fn command(action: &str, config: &Path) -> Result<(), String> {
    let config = config::load(config)?;
    let settings = config.service();
    let path = &settings.storage.state_database();
    let owner = match installation::lock(path) {
        Ok(owner) => Some(owner),
        Err(Error::OwnerBusy) if action == "status" => None,
        Err(Error::OwnerBusy) => return Err("OwnerBusy. Stop the service and retry.".into()),
        Err(_) => {
            return Err(
                "Cannot verify the installation. Check the path, mount and permissions.".into(),
            );
        }
    };
    if action == "upgrade" {
        let steps = preflight(settings, false)?.apply(path)?;
        println!("{}", json!({"completed":steps,"verified":true}));
        return Ok(());
    }
    let state = State::read(path, false).inspect_err(|error| {
        if action == "status" {
            println!(
                "{}",
                json!({
                    "identity":installation::identity(path).ok().map(hex::encode),
                    "compatible": serde_json::Value::Null,
                    "output_cleanup_pending":cleanup::pending(path).ok(),
                    "upgrade_ready":false, "blocker":error,
                    "verification":verification::status(path).ok()
                })
            );
        }
    })?;
    if action == "verify" {
        super::maintenance::require_clean_output(path)?;
        verify(path, &state.db)?;
        println!(
            "{}",
            json!({"verified":true, "pending":schema::pending(state.prefix)})
        );
        return Ok(());
    }
    let interrupted = cleanup::pending(path).ok();
    let readiness = if owner.is_none() {
        Err("OwnerBusy. Stop the service before offline maintenance.".to_string())
    } else if let Some(interrupted) = interrupted {
        state.check(path, settings, interrupted)
    } else {
        Err("Cannot inspect output cleanup. Check maintenance files.".into())
    };
    println!(
        "{}",
        json!({
            "identity":hex::encode(state.id), "compatible":true,
            "pending":schema::pending(state.prefix),
            "output_cleanup_pending":interrupted,
            "automatic_upgrade":settings.storage.automatic_upgrade,
            "upgrade_ready":readiness.is_ok(), "blocker":readiness.as_ref().err(),
            "recovery_point":readiness.ok().flatten(),
            "restore_hold":state.held, "verification":verification::status(path)?,
        })
    );
    Ok(())
}

#[test]
fn offline_limits_include_the_boundary_and_space_for_retry() {
    let space = 4 * MAX_DATABASE + 16 * MIB;
    assert!(capacity(MAX_DATABASE, MAX_RECORDS, space).is_ok());
    assert!(capacity(MAX_DATABASE + 1, 0, u64::MAX).is_err());
    assert!(capacity(0, MAX_RECORDS + 1, u64::MAX).is_err());
    assert!(capacity(MAX_DATABASE, 0, space - 1).is_err());
}
