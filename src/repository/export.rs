use super::{Failure, Stage, Storage, worker::mode};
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

fn checkout_io(stage: Stage) -> impl Fn(std::io::Error) -> Failure {
    move |error| Failure::io(stage, Storage::Checkout, error)
}

fn save(
    root: &Path,
    name: &str,
    bytes: &[u8],
    executable: bool,
    manifest: &mut Manifest,
) -> Result<(), Failure> {
    let path = root.join(name);
    let mut file = File::create_new(&path).map_err(checkout_io(Stage::CheckoutCreate))?;
    file.write_all(bytes)
        .map_err(checkout_io(Stage::CheckoutWrite))?;
    mode(&path, if executable { 0o555 } else { 0o444 })
        .map_err(checkout_io(Stage::CheckoutWrite))?;
    file.sync_all().map_err(checkout_io(Stage::CheckoutWrite))?;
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
        Err(e) => return Err(checkout_io(Stage::CheckoutCreate)(e)),
    }
    fs::create_dir(&pending).map_err(checkout_io(Stage::CheckoutCreate))?;
    mode(&pending, 0o700).map_err(checkout_io(Stage::CheckoutCreate))?;
    let stage = tempfile::tempdir_in(&pending).map_err(checkout_io(Stage::CheckoutCreate))?;
    let tree = stage.path().join("tree");
    fs::create_dir(&tree).map_err(checkout_io(Stage::CheckoutCreate))?;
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
    let git_io = |error| Failure::io(Stage::Resolve, Storage::Cache, error);
    let mut listing = git()
        .args(["ls-tree", "-rlz", "--full-tree", commit])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(git_io)?;
    let mut entries = Vec::new();
    listing
        .stdout
        .take()
        .unwrap()
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut entries)
        .map_err(git_io)?;
    let status = listing.wait().map_err(git_io)?;
    if entries.len() > 16 * 1024 * 1024 {
        return Err(Failure::Limit.at(Stage::Resolve, Storage::Cache));
    }
    if !status.success() {
        return Err(Failure::Tree.at(Stage::Resolve, Storage::Cache));
    }
    let mut batch = git()
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(git_io)?;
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
            writeln!(input, "{oid}").map_err(git_io)?;
            let mut response = String::new();
            output.read_line(&mut response).map_err(git_io)?;
            if response != format!("{oid} blob {size}\n") {
                return Err(Failure::Tree);
            }
            let mut bytes = vec![0; size];
            output.read_exact(&mut bytes).map_err(git_io)?;
            let mut delimiter = [0];
            output.read_exact(&mut delimiter).map_err(git_io)?;
            if delimiter != *b"\n" || is_lfs_pointer(&bytes) {
                return Err(Failure::Tree);
            }
            let name = format!("tree/{name}");
            for (index, _) in name.match_indices('/') {
                let parent = &name[..index];
                if manifest.directories.insert(parent.into()) {
                    fs::create_dir(stage.path().join(parent))
                        .map_err(checkout_io(Stage::CheckoutCreate))?;
                }
            }
            save(stage.path(), &name, &bytes, executable, &mut manifest)?;
        }
        Ok(())
    })();
    drop(input);
    drop(output);
    let status = batch.wait().map_err(git_io)?;
    result.map_err(|error| error.at(Stage::Resolve, Storage::Cache))?;
    if !status.success() {
        return Err(Failure::Tree.at(Stage::Resolve, Storage::Cache));
    }
    let source = toml::to_string(&manifest)
        .map_err(|_| Failure::Tree.at(Stage::Manifest, Storage::Checkout))?;
    let id = crate::runtime::manifest_id(&source)
        .map_err(|_| Failure::Limit.at(Stage::Manifest, Storage::Checkout))?;
    let path = stage.path().join("runtime.toml");
    let mut file = File::create_new(&path).map_err(checkout_io(Stage::Manifest))?;
    file.write_all(source.as_bytes())
        .map_err(checkout_io(Stage::Manifest))?;
    mode(&path, 0o444).map_err(checkout_io(Stage::Manifest))?;
    file.sync_all().map_err(checkout_io(Stage::Manifest))?;
    for dir in manifest.directories.iter().rev() {
        let path = stage.path().join(dir);
        mode(&path, 0o755).map_err(checkout_io(Stage::Publish))?;
        File::open(path)
            .map_err(checkout_io(Stage::Publish))?
            .sync_all()
            .map_err(checkout_io(Stage::Publish))?;
    }
    mode(stage.path(), 0o755).map_err(checkout_io(Stage::Publish))?;
    File::open(stage.path())
        .map_err(checkout_io(Stage::Publish))?
        .sync_all()
        .map_err(checkout_io(Stage::Publish))?;
    let dest = catalog.join(&id);
    match dest.symlink_metadata() {
        Ok(meta) if meta.is_dir() => (),
        Ok(_) => return Err(Failure::Tree.at(Stage::Publish, Storage::Checkout)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::rename(stage.path(), dest).map_err(checkout_io(Stage::Publish))?;
        }
        Err(error) => return Err(checkout_io(Stage::Publish)(error)),
    }
    drop(stage);
    fs::remove_dir(&pending).map_err(checkout_io(Stage::Publish))?;
    File::open(catalog)
        .map_err(checkout_io(Stage::Publish))?
        .sync_all()
        .map_err(checkout_io(Stage::Publish))?;
    Ok(id)
}
