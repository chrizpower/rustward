use super::{Failure, worker::mode};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
};

#[derive(serde::Serialize)]
struct Manifest {
    version: u8,
    directories: BTreeSet<String>,
    files: BTreeMap<String, Entry>,
}
#[derive(serde::Serialize)]
struct Entry {
    sha256: String,
    executable: bool,
}

fn is_lfs_pointer(content: &[u8]) -> bool {
    let version = content.split(|b| *b == b'\n').next().unwrap_or_default();
    let version = version.strip_suffix(b"\r").unwrap_or(version);
    matches!(
        version,
        b"version https://git-lfs.github.com/spec/v1"
            | b"version https://hawser.github.com/spec/v1"
    )
}

fn save(
    root: &Path,
    name: &str,
    bytes: &[u8],
    executable: bool,
    manifest: &mut Manifest,
) -> Result<(), Failure> {
    let path = root.join(name);
    let mut file = File::create_new(&path)?;
    file.write_all(bytes)?;
    mode(&path, if executable { 0o555 } else { 0o444 })?;
    file.sync_all()?;
    manifest.files.insert(
        name.into(),
        Entry {
            sha256: hex::encode(Sha256::digest(bytes)),
            executable,
        },
    );
    Ok(())
}

pub(super) fn publish(
    git: &impl Fn() -> Command,
    root: &Path,
    commit: &str,
    policy: &str,
) -> Result<String, Failure> {
    let catalog = root.join("checkouts");
    // Only this policy's lock holder can own its staging directory.
    let pending = catalog.join(format!(".pending-{policy}"));
    match fs::remove_dir_all(&pending) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    fs::create_dir(&pending)?;
    mode(&pending, 0o700)?;
    let stage = tempfile::tempdir_in(&pending)?;
    let tree = stage.path().join("tree");
    fs::create_dir(&tree)?;
    let mut manifest = Manifest {
        version: 1,
        directories: ["tree".into()].into(),
        files: BTreeMap::new(),
    };
    save(
        stage.path(),
        "selection",
        format!("{policy}\n{commit}\n").as_bytes(),
        false,
        &mut manifest,
    )?;
    let mut listing = git()
        .args(["ls-tree", "-rlz", "--full-tree", commit])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut entries = Vec::new();
    listing
        .stdout
        .take()
        .unwrap()
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut entries)?;
    if !listing.wait()?.success() || entries.len() > 16 * 1024 * 1024 {
        return Err(Failure::Limit);
    }
    let mut batch = git()
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = batch.stdin.take().unwrap();
    let mut output = BufReader::new(batch.stdout.take().unwrap());
    let mut total = 0usize;
    let result = (|| {
        for (i, entry) in entries
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .enumerate()
        {
            if i >= 100_000 {
                return Err(Failure::Limit);
            }
            let (header, name) = std::str::from_utf8(entry)
                .ok()
                .and_then(|s| s.split_once('\t'))
                .ok_or(Failure::Tree)?;
            let parts: Vec<_> = header.split_ascii_whitespace().collect();
            let [mode_bits, "blob", oid, len] = parts.as_slice() else {
                return Err(Failure::Tree);
            };
            let executable = match *mode_bits {
                "100644" => false,
                "100755" => true,
                _ => return Err(Failure::Tree),
            };
            if !crate::config::repository::valid_directory(name) || name.split('/').count() > 63 {
                return Err(Failure::Tree);
            }
            let size = len.parse::<usize>().map_err(|_| Failure::Tree)?;
            if size > 32 * 1024 * 1024 || total.saturating_add(size) > 512 * 1024 * 1024 {
                return Err(Failure::Limit);
            }
            total += size;
            writeln!(input, "{oid}")?;
            let mut response = String::new();
            output.read_line(&mut response)?;
            if response != format!("{oid} blob {size}\n") {
                return Err(Failure::Tree);
            }
            let mut bytes = vec![0; size];
            output.read_exact(&mut bytes)?;
            let mut delimiter = [0];
            output.read_exact(&mut delimiter)?;
            if delimiter != *b"\n" || is_lfs_pointer(&bytes) {
                return Err(Failure::Tree);
            }
            let name = format!("tree/{name}");
            for (index, _) in name.match_indices('/') {
                let parent = &name[..index];
                if manifest.directories.insert(parent.into()) {
                    fs::create_dir(stage.path().join(parent))?;
                }
            }
            save(stage.path(), &name, &bytes, executable, &mut manifest)?;
        }
        Ok(())
    })();
    drop(input);
    drop(output);
    let status = batch.wait()?;
    result?;
    if !status.success() {
        return Err(Failure::Tree);
    }
    let source = toml::to_string(&manifest).map_err(|_| Failure::Tree)?;
    let id = crate::runtime::manifest_id(&source).map_err(|_| Failure::Limit)?;
    let path = stage.path().join("runtime.toml");
    let mut file = File::create_new(&path)?;
    file.write_all(source.as_bytes())?;
    mode(&path, 0o444)?;
    file.sync_all()?;
    for dir in manifest.directories.iter().rev() {
        let path = stage.path().join(dir);
        mode(&path, 0o755)?;
        File::open(path)?.sync_all()?;
    }
    mode(stage.path(), 0o755)?;
    File::open(stage.path())?.sync_all()?;
    let dest = catalog.join(&id);
    if !dest.exists() {
        fs::rename(stage.path(), dest)?;
    }
    drop(stage);
    fs::remove_dir(&pending)?;
    File::open(catalog)?.sync_all()?;
    Ok(id)
}
