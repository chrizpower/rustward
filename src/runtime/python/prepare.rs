use super::{Catalog, Error, Limits, Protection, catalog, publish, storage};
use crate::runtime::{
    files,
    manifest::{FileSpec, Manifest},
    normal_absolute,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, File},
    io::Read,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
};

pub(super) fn prepare(
    root: &Path,
    name: &str,
    protection: Protection,
    host: &str,
    python: &Path,
    requirements: &Path,
    wheels: &Path,
) -> Result<String, Error> {
    if !crate::config::valid_environment_name(name)
        || !normal_absolute(python)
        || !python
            .to_str()
            .is_some_and(|s| !s.chars().any(char::is_control))
        || !catalog_path(root)
    {
        return Err(Error::Invalid);
    }
    let requirements = read_requirements(requirements)?;
    let wheels = wheels.canonicalize().map_err(storage)?;
    for entry in fs::read_dir(&wheels).map_err(storage)? {
        let entry = entry.map_err(storage)?;
        if entry
            .path()
            .extension()
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case("whl"))
            && !entry.file_type().map_err(storage)?.is_file()
        {
            return Err(Error::Invalid);
        }
    }
    Catalog::open(root, protection, Limits::default())?;
    let path = root.join(name);
    match DirBuilder::new().mode(0o755).create(&path) {
        Ok(()) => permissions(&path, 0o755)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(storage(error)),
    }
    files::protected_root(root, protection)?
        .sync_all()
        .map_err(storage)?;
    let catalog = catalog(root, name, protection)?;
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(storage)?;
    let version = hex::encode(random);
    let dest = catalog.path().join(&version);
    DirBuilder::new()
        .mode(0o700)
        .create(&dest)
        .map_err(storage)?;
    if let Err(error) = build(
        &catalog,
        &dest,
        &version,
        host,
        python,
        &requirements,
        &wheels,
    ) {
        // Only unpublished directories can be removed here.
        if !catalog.path().join(format!("ready-{version}")).exists() {
            let _ = fs::remove_dir_all(dest);
        }
        return Err(error);
    }
    Ok(version)
}

fn catalog_path(path: &Path) -> bool {
    // Pip can embed the path in a shell wrapper for a console script.
    normal_absolute(path)
        && path.to_str().is_some_and(|s| {
            s.chars()
                .all(|c| c.is_alphanumeric() || " /._-".contains(c))
        })
}

fn build(
    catalog: &Catalog,
    dest: &Path,
    version: &str,
    host: &str,
    python: &Path,
    requirements: &str,
    wheels: &Path,
) -> Result<(), Error> {
    let scratch = tempfile::tempdir_in(catalog.path()).map_err(storage)?;
    let lock = scratch.path().join("requirements.txt");
    fs::write(&lock, requirements).map_err(storage)?;
    let installer = scratch.path().join("installer");
    run(clean(python, scratch.path())
        .args(["-I", "-B", "-m", "venv", "--copies"])
        .arg(&installer))?;
    run(clean(python, scratch.path())
        .args(["-I", "-B", "-m", "venv", "--copies", "--without-pip"])
        .arg(dest))?;
    let lib64 = dest.join("lib64");
    match fs::symlink_metadata(&lib64) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(metadata)
            if metadata.is_symlink()
                && fs::read_link(&lib64).map_err(storage)? == Path::new("lib") =>
        {
            // Pip can create a real platform library directory when it needs one.
            fs::remove_file(lib64).map_err(storage)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(Error::Invalid),
    }
    let venv_python = dest.join("bin/python");
    let pip = || {
        let mut command = clean(&installer.join("bin/python"), scratch.path());
        command
            .args([
                "-I",
                "-B",
                "-m",
                "pip",
                "--isolated",
                "--disable-pip-version-check",
                "--no-cache-dir",
                "--python",
            ])
            .arg(&venv_python);
        command
    };
    run(pip()
        .args([
            "install",
            "--no-index",
            "--only-binary=:all:",
            "--no-deps",
            "--require-hashes",
            "--no-compile",
            "--find-links",
        ])
        .arg(wheels)
        .arg("-r")
        .arg(&lock))?;
    run(pip().arg("check"))?;

    let mut manifest = Manifest {
        version: 1,
        host: Some(host.to_owned()),
        directories: Vec::new(),
        files: BTreeMap::new(),
    };
    let mut bytes = Limits::default().content_bytes;
    scan(dest, dest, 0, &mut bytes, &mut manifest)?;
    let source = toml::to_string(&manifest).map_err(storage)?;
    let path = dest.join("runtime.toml");
    fs::write(&path, &source).map_err(storage)?;
    permissions(&path, 0o644)?;
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(storage)?;
    permissions(dest, 0o755)?;
    File::open(dest)
        .and_then(|file| file.sync_all())
        .map_err(storage)?;
    let id = super::super::manifest_id(&source)?;
    let verified = catalog.verify_version(version, &id)?;
    verified.check_executable(&venv_python)?;
    publish(catalog, &format!("ready-{version}"), &id)
}

fn clean(program: &Path, directory: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("HOME", directory)
        .env("TMPDIR", directory)
        .env("LANG", "C.UTF-8")
        // Python's installer children do not inherit the interpreter's -B flag.
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PIP_CONFIG_FILE", "/dev/null")
        .current_dir(directory)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit());
    command
}

fn run(command: &mut Command) -> Result<(), Error> {
    if command
        .stdout(std::io::stderr())
        .status()
        .map_err(storage)?
        .success()
    {
        Ok(())
    } else {
        Err(Error::Invalid)
    }
}

fn permissions(path: &Path, bits: u32) -> Result<(), Error> {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).map_err(storage)
}

fn scan(
    root: &Path,
    dir: &Path,
    depth: usize,
    bytes: &mut u64,
    manifest: &mut Manifest,
) -> Result<(), Error> {
    let limits = Limits::default();
    let mut buffer = vec![0; 64 * 1024];
    for entry in fs::read_dir(dir).map_err(storage)? {
        let entry = entry.map_err(storage)?;
        let path = entry.path();
        let kind = entry.file_type().map_err(storage)?;
        let name = path
            .strip_prefix(root)
            .map_err(storage)?
            .to_str()
            .ok_or(Error::Invalid)?;
        if depth >= limits.depth
            || name.len() > limits.path_bytes
            || manifest.directories.len() + manifest.files.len() + 1 >= limits.entries
        {
            return Err(Error::Limit);
        }
        if name == "runtime.toml" {
            return Err(Error::Invalid);
        }
        if kind.is_dir() {
            manifest.directories.push(name.to_owned());
            scan(root, &path, depth + 1, bytes, manifest)?;
            permissions(&path, 0o755)?;
            File::open(path)
                .and_then(|file| file.sync_all())
                .map_err(storage)?;
        } else if kind.is_file() {
            let meta = entry.metadata().map_err(storage)?;
            *bytes = bytes.checked_sub(meta.len()).ok_or(Error::Limit)?;
            let executable = meta.permissions().mode() & 0o111 != 0;
            permissions(&path, if executable { 0o755 } else { 0o644 })?;
            let mut file = File::open(&path).map_err(storage)?;
            let mut hash = Sha256::new();
            loop {
                let count = file.read(&mut buffer).map_err(storage)?;
                if count == 0 {
                    break;
                }
                hash.update(&buffer[..count]);
            }
            file.sync_all().map_err(storage)?;
            manifest.files.insert(
                name.to_owned(),
                FileSpec {
                    executable,
                    sha256: hex::encode(hash.finalize()),
                },
            );
        } else {
            return Err(Error::Unsafe);
        }
    }
    Ok(())
}

fn read_requirements(path: &Path) -> Result<String, Error> {
    let limit = 1024 * 1024;
    let mut source = String::new();
    File::open(path)
        .map_err(storage)?
        .take(limit + 1)
        .read_to_string(&mut source)
        .map_err(storage)?;
    if source.len() as u64 > limit {
        return Err(Error::Limit);
    }
    lock_text(&source)
}

fn lock_text(source: &str) -> Result<String, Error> {
    let mut result = String::new();
    let mut entry = String::new();
    for line in source.lines() {
        let line = line.trim();
        let line = line
            .match_indices('#')
            .find(|(index, _)| *index == 0 || line.as_bytes()[index - 1].is_ascii_whitespace())
            .map_or(line, |(index, _)| line[..index].trim_end());
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(part) = line.strip_suffix('\\') {
            entry.push_str(part);
            entry.push(' ');
            continue;
        }
        entry.push_str(line);
        let mut tokens = entry.split_ascii_whitespace();
        let requirement = tokens.next().ok_or(Error::Invalid)?;
        let (name, version) = requirement.split_once("==").ok_or(Error::Invalid)?;
        if !name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-[],".contains(&b))
            || !version.as_bytes().first().is_some_and(u8::is_ascii_digit)
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-+!".contains(&b))
        {
            return Err(Error::Invalid);
        }
        let mut hashes = tokens.peekable();
        if hashes.peek().is_none() {
            return Err(Error::Invalid);
        }
        result.push_str(requirement);
        for hash in hashes {
            let digest = hash
                .strip_prefix("--hash=sha256:")
                .filter(|hash| super::valid_id(hash))
                .ok_or(Error::Invalid)?;
            result.push_str(" --hash=sha256:");
            result.push_str(digest);
        }
        result.push('\n');
        entry.clear();
    }
    if !entry.is_empty() || result.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(result)
}
