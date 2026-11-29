#![cfg(target_os = "linux")]
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

#[test]
fn preparer_rejects_invalid_activation_and_reports_bounded_policy_errors() {
    let bin = env!("CARGO_BIN_EXE_rustward");
    for args in [
        vec!["repository-prepare"],
        vec!["repository-prepare", "/", "invalid"],
        vec!["repository-prepare", "/", "0"],
    ] {
        assert!(
            !Command::new(bin)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sources")).unwrap();
    let source = "url='https://example.invalid/repo'\nidentity='deploy'\nknown_hosts='hosts'\n";
    let digest = hex::encode(Sha256::digest(source));
    fs::write(root.join("sources").join(&digest), source).unwrap();
    let export = |branch: &str| {
        let result = Command::new(bin)
            .arg("repository-export")
            .arg(root)
            .arg(&digest)
            .arg(branch)
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap(),
            serde_json::json!({"Err":"access"})
        );
    };
    export("main");
    export("-a");
    fs::write(root.join("sources").join(&digest), vec![b'a'; 4097]).unwrap();
    export("main");
    let source = "url='ssh://git@127.0.0.1:1/repo'\nidentity='deploy'\nknown_hosts='hosts'\n";
    let digest = hex::encode(Sha256::digest(source));
    fs::write(root.join("sources").join(&digest), source).unwrap();
    let creds = root.join("credentials");
    fs::create_dir(&creds).unwrap();
    for mode in [0o755, 0o700] {
        fs::set_permissions(&creds, fs::Permissions::from_mode(mode)).unwrap();
        let result = Command::new(bin)
            .arg("repository-export")
            .arg(root)
            .arg(&digest)
            .arg("main")
            .output()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap(),
            serde_json::json!({"Err":"access"})
        );
    }
}
