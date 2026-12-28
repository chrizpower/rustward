use super::*;
use crate::supervision::Error as ProviderError;

#[test]
fn cancelled_and_expired_pipe_requests_stop_before_delivery() {
    for reason in ["cancel", "deadline", "provider_cleanup"] {
        let n = Native::with_client(true, true);
        let (_session, mut permit) = n.permit();
        let id = permit.launch().run_id.clone();
        permit.pipe = Some(Box::new(CredentialFile::new("fixture", "sample").unwrap()));
        let registry = Registry::new(Safety::default());
        registry.insert(id.clone(), None, false, false, Duration::ZERO);
        if reason == "deadline" {
            permit.deadline = Some(Instant::now());
        }
        let mut attempted = false;
        let mut prepared =
            n.roots
                .prepare_with(permit, 128, &registry, |credential, profile, cancelled| {
                    assert_eq!(credential.name(), "sample");
                    assert_eq!(profile.runtime_directory(), n.path.to_str().unwrap());
                    attempted = true;
                    if reason == "cancel" {
                        assert!(!cancelled());
                        registry.update(id.as_str(), |entry| entry.stop.request(Instant::now()));
                    }
                    if reason == "provider_cleanup" {
                        assert!(!cancelled());
                        Err(ProviderError::CleanupPending)
                    } else {
                        assert!(cancelled());
                        Err(ProviderError::Credential)
                    }
                });
        assert!(attempted && prepared.permit.input.is_none());
        assert_eq!(registry.safety.failed(), reason == "provider_cleanup");
        drop(prepared.writers.take());
        assert_eq!(
            prepared
                .capture
                .take()
                .unwrap()
                .finish()
                .unwrap()
                .retained_bytes(),
            0
        );
    }
}

#[test]
fn changed_credential_client_blocks_the_provider() {
    let n = Native::with_client(true, true);
    let (_session, mut permit) = n.permit();
    permit.pipe = Some(Box::new(CredentialFile::new("fixture", "sample").unwrap()));
    fs::write(n.path.join("bin/systemd-creds"), b"changed").unwrap();
    let registry = Registry::new(Safety::default());
    let prepared = n.roots.prepare_with(permit, 128, &registry, |_, _, _| {
        panic!("delivery attempted")
    });
    assert!(matches!(prepared.failure, Some(Failure::Runtime(_))));
    assert!(prepared.work.is_none() && prepared.capture.is_none());
}

#[test]
fn workload_ownership_and_shared_roots_block_preparation() {
    let mut n = Native::new(true);
    let repo = n._outer.path().join("task-repositories");
    fs::create_dir_all(repo.join("checkouts")).unwrap();
    mode(&repo, 0o750);
    mode(&repo.join("checkouts"), 0o755);
    n.roots.runtimes.workload_uid = Some(n.roots.runtimes.preparation_uid());
    let (_session, permit) = n.task_permit(Some(&"a".repeat(64)));
    let prepared = n
        .roots
        .prepare(permit, 128, &Registry::new(Safety::default()));
    let failure = prepared.permit.repository.unwrap().failure.unwrap();
    assert!(
        matches!(failure,crate::repository::Failure::Detail(d) if d.stage==crate::repository::Stage::Verify)
    );
    assert!(prepared.work.is_none() && prepared.capture.is_none());
    let python = n._outer.path().join("python-environments");
    fs::create_dir(&python).unwrap();
    mode(&python, 0o700);
    n.roots.logs = WorkRoot::open(python).unwrap();
    assert!(matches!(
        n.roots.select_python("tools"),
        Err(runtime::Error::Unsafe)
    ));
    let fixture = Fixture::new();
    assert!(matches!(
        fixture.preparation.select_python("tools"),
        Err(runtime::Error::Missing)
    ));
}

#[test]
fn rejects_invalid_python_executable_before_creating_work_files() {
    let n = Native::new(true);
    let (_session, mut permit) = n.permit();
    let root = n._outer.path().join("python-environments/tools");
    fs::create_dir_all(&root).unwrap();
    mode(root.parent().unwrap(), 0o755);
    mode(&root, 0o755);
    let version = "a".repeat(64);
    for name in ["active".to_string(), format!("ready-{version}")] {
        fs::write(root.join(&name), &version).unwrap();
        mode(&root.join(name), 0o644);
    }
    let selection = n.roots.select_python("tools");
    assert!(selection.is_ok());
    permit.python_environment = Some(Box::new(dispatch::PythonEnvironmentRun {
        name: "tools".into(),
        selection,
    }));
    permit.set_executable("../escape".into());
    let prepared = n
        .roots
        .prepare(permit, 128, &Registry::new(Safety::default()));
    assert!(matches!(prepared.failure, Some(Failure::Runtime(_))));
    assert!(prepared.work.is_none());
}

#[test]
fn inherited_read_only_directories_fail_closed_before_launch() {
    use rustix::fs::{XattrFlags, fsetxattr};
    for output in [false, true] {
        if output && rustix::process::geteuid().is_root() {
            continue;
        }
        let n = Native::new(true);
        let (_session, permit) = n.permit();
        let root = if output { &n.roots.logs } else { &n.roots.work };
        let mut acl = 2_u32.to_le_bytes().to_vec();
        for (tag, permissions) in [(1_u16, 5_u16), (4, 0), (32, 0)] {
            acl.extend(tag.to_le_bytes());
            acl.extend(permissions.to_le_bytes());
            acl.extend(u32::MAX.to_le_bytes());
        }
        fsetxattr(
            root.checked_directory().unwrap(),
            "system.posix_acl_default",
            &acl,
            XattrFlags::CREATE,
        )
        .unwrap();
        let registry = Registry::new(Safety::default());
        let prepared = n.roots.prepare(permit, 128, &registry);
        assert!(registry.safety.failed());
        assert!(prepared.capture.is_none() && prepared.writers.is_none());
        if output {
            assert!(matches!(
                prepared.failure,
                Some(Failure::Capture(capture::SetupError::Storage))
            ));
        } else {
            assert!(matches!(
                prepared.failure,
                Some(Failure::Runtime(dispatch::LaunchFailure::WorkStorage))
            ));
        }
    }
}
