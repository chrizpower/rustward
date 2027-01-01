use super::{Catalog, Error, Limits, Protection, catalog, lock, publish, storage};
use crate::runtime::{
    manifest::{FileSpec, Manifest},
    normal_absolute,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, File},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) const INPUTS_FILE: &str = ".rustward-python-inputs";

pub(super) struct Inputs<'a> {
    host: &'a str,
    python: &'a Path,
    requirements: String,
    wheels: PathBuf,
}

impl<'a> Inputs<'a> {
    pub(super) fn read(
        host: &'a str,
        python: &'a Path,
        requirements: &Path,
        wheels: &Path,
    ) -> Result<Self, Error> {
        if !normal_absolute(python)
            || !python
                .to_str()
                .is_some_and(|s| !s.chars().any(char::is_control))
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
        Ok(Self {
            host,
            python,
            requirements,
            wheels,
        })
    }

    pub(super) fn fingerprint(&self) -> Result<String, Error> {
        let mut file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(self.python)
            .map_err(storage)?;
        let metadata = file.metadata().map_err(storage)?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return Err(Error::Invalid);
        }
        let interpreter = hash_file(&mut file, &mut [0; 64 * 1024])?;
        let inputs = serde_json::to_vec(&(
            "rustward-python-v1",
            self.host,
            self.python,
            interpreter,
            &self.requirements,
        ))
        .map_err(storage)?;
        Ok(hex::encode(Sha256::digest(inputs)))
    }
}

pub(super) fn open(
    root: &Path,
    name: &str,
    protection: Protection,
) -> Result<(Catalog, File), Error> {
    if !crate::config::valid_environment_name(name) || !catalog_path(root) {
        return Err(Error::Invalid);
    }
    let parent = Catalog::open(root, protection, Limits::default())?;
    let directory = lock(&parent)?;
    let path = root.join(name);
    match DirBuilder::new().mode(0o755).create(&path) {
        Ok(()) => permissions(&path, 0o755)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(storage(error)),
    }
    directory.sync_all().map_err(storage)?;
    drop(directory);
    let catalog = catalog(root, name, protection)?;
    let guard = lock(&catalog)?;
    Ok((catalog, guard))
}

pub(super) fn create(
    catalog: &Catalog,
    inputs: &Inputs<'_>,
    fingerprint: &str,
) -> Result<String, Error> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(storage)?;
    let version = hex::encode(random);
    let dest = catalog.path().join(&version);
    DirBuilder::new()
        .mode(0o700)
        .create(&dest)
        .map_err(storage)?;
    if let Err(error) = build(catalog, &dest, &version, inputs, fingerprint) {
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
    inputs: &Inputs<'_>,
    fingerprint: &str,
) -> Result<(), Error> {
    let python = inputs.python;
    let scratch = tempfile::tempdir_in(catalog.path()).map_err(storage)?;
    let lock = scratch.path().join("requirements.txt");
    fs::write(&lock, &inputs.requirements).map_err(storage)?;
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
        .arg(&inputs.wheels)
        .arg("-r")
        .arg(&lock))?;
    run(pip().arg("check"))?;

    if inputs.fingerprint()? != fingerprint {
        return Err(Error::Changed);
    }
    File::create_new(dest.join(INPUTS_FILE))
        .and_then(|mut file| file.write_all(fingerprint.as_bytes()))
        .map_err(storage)?;
    let mut manifest = Manifest {
        version: 1,
        host: Some(inputs.host.to_owned()),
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
            let sha256 = hash_file(&mut file, &mut buffer)?;
            file.sync_all().map_err(storage)?;
            manifest
                .files
                .insert(name.to_owned(), FileSpec { executable, sha256 });
        } else {
            return Err(Error::Unsafe);
        }
    }
    Ok(())
}

fn hash_file(file: &mut File, buffer: &mut [u8]) -> Result<String, Error> {
    let mut hash = Sha256::new();
    let mut remaining = Limits::default().content_bytes;
    loop {
        let count = file.read(buffer).map_err(storage)?;
        if count == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        remaining = remaining.checked_sub(count as u64).ok_or(Error::Limit)?;
        hash.update(&buffer[..count]);
    }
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
    let mut result = Vec::new();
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
        let mut hashes: Vec<_> = tokens.collect();
        if hashes.is_empty()
            || !hashes.iter().all(|hash| {
                hash.strip_prefix("--hash=sha256:")
                    .is_some_and(super::valid_id)
            })
        {
            return Err(Error::Invalid);
        }
        hashes.sort_unstable();
        hashes.dedup();
        result.push(format!("{requirement} {}\n", hashes.join(" ")));
        entry.clear();
    }
    if !entry.is_empty() || result.is_empty() {
        return Err(Error::Invalid);
    }
    result.sort_unstable();
    Ok(result.concat())
}

#[cfg(test)]
mod tests {
    use super::{Error, Inputs, fs, lock_text, permissions};

    #[test]
    fn fingerprint_includes_interpreter_path_and_content() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("python");
        let second = temp.path().join("python3");
        fs::write(&first, b"synthetic interpreter").unwrap();
        permissions(&first, 0o755).unwrap();
        fs::copy(&first, &second).unwrap();
        let mut inputs = Inputs {
            python: &first,
            host: &"a".repeat(64),
            requirements: format!("sample==1 --hash=sha256:{}", "b".repeat(64)),
            wheels: temp.path().to_owned(),
        };
        let original = inputs.fingerprint().unwrap();
        inputs.python = &second;
        assert_ne!(inputs.fingerprint().unwrap(), original);
        inputs.python = &first;
        fs::write(&first, b"replacement").unwrap();
        assert_ne!(inputs.fingerprint().unwrap(), original);
        permissions(&first, 0o644).unwrap();
        assert_eq!(inputs.fingerprint(), Err(Error::Invalid));
    }

    #[test]
    fn normalized_requirements_keep_each_hash_with_its_pin() {
        let a = format!("--hash=sha256:{}", "a".repeat(64));
        let b = format!("--hash=sha256:{}", "b".repeat(64));
        let pins = lock_text(&format!("one==1 {a} {b}\ntwo==1 {a}")).unwrap();
        let reordered = format!("two==1  {a}  # note\none==1 {b} \\\n {a} {b}");
        assert_eq!(lock_text(&reordered).unwrap(), pins);
        let changed = format!("one==1 {a}\ntwo==1 {b} {a}");
        assert_ne!(lock_text(&changed).unwrap(), pins);
        let invalid = format!("one==1 {a} --hash=sha256:invalid");
        assert_eq!(lock_text(&invalid), Err(Error::Invalid));
    }
}
