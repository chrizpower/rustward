use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

fn write(path: &Path, bytes: impl AsRef<[u8]>, mode: u32) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn fixture() -> (tempfile::TempDir, Catalog) {
    let base = std::env::var_os("RUSTWARD_TEST_FIXTURE_ROOT")
        .unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let root = tempfile::tempdir_in(base).unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let uid = rustix::process::geteuid().as_raw();
    let policy = Protection {
        preparation_uid: uid,
        execution_uid: uid + 1,
    };
    let catalog = Catalog::open(root.path(), policy, Limits::default()).unwrap();
    (root, catalog)
}

fn launcher(path: &Path, content: &[u8]) -> String {
    format!(
        "version=1\nlauncher='{0}'\n[files.'{0}']\nsha256='{1}'\nexecutable=true\n",
        path.display(),
        hex::encode(Sha256::digest(content))
    )
}

fn publish(catalog: &Catalog, source: &str) -> String {
    let id = manifest_id(source).unwrap();
    write(&catalog.path().join(format!("{id}.toml")), source, 0o644);
    id
}

#[test]
fn preserves_legacy_hash_and_rejects_mixed_formats() {
    let legacy = format!(
        "version=1\nlauncher='/opt/launcher'\n[files.'/opt/launcher']\nsha256='{}'\nexecutable=true\n",
        "0".repeat(64)
    );
    assert_eq!(
        manifest_id(&legacy).unwrap(),
        "0058ef83d24099308f8e3802147fa109d6b6b03efd0c0be932a5fe160b664e33"
    );
    assert_eq!(
        manifest_id("version=2\n[files]").unwrap(),
        "1f05adaac8cb1aa7bc306d55be63f146facdcea89143c02963bd09877eda0b2f"
    );
    assert_eq!(
        manifest_id(&legacy.replace("version=1", "version=2")),
        Err(Error::Invalid)
    );
    assert_eq!(manifest_id("version=1\n[files]"), Err(Error::Invalid));
    assert_eq!(manifest_id("version=3\n[files]"), Err(Error::Invalid));
}

#[test]
fn native_skips_only_the_legacy_launcher() {
    let (root, catalog) = fixture();
    let path = root.path().join("launcher");
    let data = root.path().join("data");
    let source = format!(
        "{}[files.'{}']\nsha256='{}'\n",
        launcher(&path, b"launcher"),
        data.display(),
        hex::encode(Sha256::digest(b"data"))
    );
    let id = publish(&catalog, &source);
    write(&data, b"data", 0o644);
    catalog.verify_native(&id).unwrap();
    assert!(matches!(catalog.verify(&id), Err(Error::Missing)));
    write(&path, b"launcher", 0o755);
    assert_eq!(catalog.verify(&id).unwrap().launcher(), path);
    write(&data, b"changed", 0o644);
    assert_eq!(catalog.verify_native(&id), Err(Error::Changed));
    assert!(matches!(catalog.verify(&id), Err(Error::Changed)));
}

#[test]
fn portable_selection_survives_switches_and_rechecks_systemd_dependencies() {
    let (root, catalog) = fixture();
    let data = root.path().join("library");
    write(&data, b"fixed", 0o644);
    let source = format!(
        "version=2\n[files.'{}']\nsha256='{}'\n",
        data.display(),
        hex::encode(Sha256::digest(b"fixed"))
    );
    let id = publish(&catalog, &source);
    let systemd = root.path().join("systemd.toml");
    let path = root.path().join("launcher");
    catalog.verify_native(&id).unwrap();
    assert!(matches!(catalog.verify(&id), Err(Error::Missing)));
    write(&systemd, "version=2\n[files]", 0o644);
    assert!(matches!(catalog.verify(&id), Err(Error::Invalid)));
    write(&systemd, launcher(&path, b"launcher"), 0o666);
    write(&path, b"launcher", 0o755);
    assert!(matches!(catalog.verify(&id), Err(Error::Unsafe)));
    write(&systemd, launcher(&path, b"launcher"), 0o644);
    let verified = catalog.verify(&id).unwrap();
    assert_eq!(verified.id(), id);
    assert_eq!(verified.launcher(), path);
    assert!(matches!(catalog.verify("systemd"), Err(Error::Invalid)));
    assert!(matches!(
        catalog.verify(&manifest_id(&launcher(&path, b"launcher")).unwrap()),
        Err(Error::Missing)
    ));
    write(&data, b"changed", 0o644);
    assert_eq!(catalog.verify_native(&id), Err(Error::Changed));
    assert!(matches!(catalog.verify(&id), Err(Error::Changed)));
    write(&data, b"fixed", 0o644);
    write(&path, b"replacement", 0o755);
    assert!(matches!(catalog.verify(&id), Err(Error::Changed)));
    write(&systemd, launcher(&path, b"replacement"), 0o644);
    assert!(matches!(catalog.clone().verify(&id), Err(Error::Changed)));
    fs::remove_file(systemd).unwrap();
    catalog.verify_native(&id).unwrap();
}
