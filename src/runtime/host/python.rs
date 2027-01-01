use super::{FileSpec, Limits, Manifest, path_valid};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

const DISCOVER: &str = r#"
import json, sysconfig
print(json.dumps([sysconfig.get_path(key) for key in ("stdlib", "platstdlib")]))
"#;

pub(in crate::runtime) fn generate(python: &Path, extra: &[OsString]) -> Result<(), String> {
    let mut scan = Scan::new();
    scan.file(python, true)?;
    // Pip uses a shell wrapper when a console script needs a long interpreter path.
    scan.file(Path::new("/bin/sh"), true)?;
    for path in extra {
        scan.file(Path::new(path), true)?;
    }
    let paths = run(
        python,
        Command::new(python).args(["-I", "-B", "-S", "-c", DISCOVER]),
    )?;
    let roots: [PathBuf; 2] = serde_json::from_str(&paths).map_err(|_| {
        format!(
            "Cannot identify the standard library for {}",
            python.display()
        )
    })?;
    for root in roots {
        scan.directory(&root, 0)?;
    }
    let source = toml::to_string(&scan.manifest).map_err(|e| e.to_string())?;
    Manifest::parse(&source, scan.limits)
        .map_err(|e| format!("Cannot generate a valid host manifest: {e:?}"))?;
    eprintln!(
        "Review dynamic imports and subprocesses. Supply additional absolute file paths for workload dependencies and programs selected through PATH."
    );
    print!("{source}");
    Ok(())
}

struct Scan {
    manifest: Manifest,
    limits: Limits,
    remaining: u64,
    directories: BTreeSet<PathBuf>,
    launchers: BTreeSet<PathBuf>,
    buffer: Vec<u8>,
}

impl Scan {
    fn new() -> Self {
        let limits = Limits::default();
        Self {
            manifest: Manifest {
                version: 2,
                launcher: None,
                files: Default::default(),
                links: Default::default(),
            },
            limits,
            remaining: limits.content_bytes,
            directories: BTreeSet::new(),
            launchers: BTreeSet::new(),
            buffer: vec![0; 64 * 1024],
        }
    }

    fn resolve(&mut self, path: &Path) -> Result<PathBuf, String> {
        if !path.to_str().is_some_and(|s| path_valid(s, self.limits)) {
            return Err(format!(
                "Expected a normal absolute path: {}",
                path.display()
            ));
        }
        'resolve: loop {
            if self.manifest.links.len() + self.manifest.files.len() + self.directories.len()
                >= self.limits.entries
            {
                return Err("Too many host dependencies".into());
            }
            let resolved = self
                .manifest
                .resolve(path, self.limits)
                .map_err(|e| format!("Cannot resolve {}: {e:?}", path.display()))?;
            let mut prefix = PathBuf::new();
            for component in resolved.components() {
                prefix.push(component);
                if prefix.is_symlink() {
                    let target = fs::read_link(&prefix).map_err(|e| problem(&prefix, e))?;
                    self.manifest.links.insert(text(&prefix)?, text(&target)?);
                    continue 'resolve;
                }
            }
            let actual = fs::canonicalize(path).map_err(|e| problem(path, e))?;
            if resolved != actual {
                return Err(format!("Inconsistent link target for {}", path.display()));
            }
            return Ok(resolved);
        }
    }

    fn directory(&mut self, root: &Path, depth: usize) -> Result<(), String> {
        if depth >= self.limits.depth {
            return Err(problem(root, "directory depth limit exceeded"));
        }
        let root = self.resolve(root)?;
        if !self.directories.insert(root.clone()) {
            return Ok(());
        }
        for entry in fs::read_dir(&root).map_err(|e| problem(&root, e))? {
            let path = entry.map_err(|e| problem(&root, e))?.path();
            if path.is_dir() {
                if !matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("site-packages" | "dist-packages")
                ) {
                    self.directory(&path, depth + 1)?;
                }
            } else {
                self.file(&path, true)?;
            }
        }
        Ok(())
    }

    fn library(&mut self, path: &Path) -> Result<(), String> {
        if super::normal_absolute(path) {
            return self.file(path, false);
        }
        let mut normalized = PathBuf::new();
        for component in path.components() {
            match component {
                Component::ParentDir => {
                    normalized = self.resolve(&normalized)?;
                    normalized.pop();
                }
                _ => normalized.push(component),
            }
        }
        let actual = fs::canonicalize(path).map_err(|e| problem(path, e))?;
        if self.resolve(&normalized)? != actual {
            return Err(problem(path, "inconsistent library path"));
        }
        self.file(&normalized, false)
    }

    fn file(&mut self, path: &Path, discover: bool) -> Result<(), String> {
        if self.launchers.len() >= self.limits.depth {
            return Err(problem(path, "launcher depth limit exceeded"));
        }
        let path = self.resolve(path)?;
        if self.launchers.contains(&path) {
            return Err(problem(&path, "script launcher cycle"));
        }
        let name = text(&path)?;
        if self.manifest.files.contains_key(&name) {
            return Ok(());
        }
        let metadata = fs::metadata(&path).map_err(|e| problem(&path, e))?;
        if !metadata.is_file() || metadata.len() > self.remaining {
            return Err(format!("Invalid or oversized host file: {name}"));
        }
        let executable = metadata.mode() & 0o111 != 0;
        let mut file = File::open(&path).map_err(|e| problem(&path, e))?;
        let mut hash = Sha256::new();
        let mut header = Vec::new();
        loop {
            let n = file.read(&mut self.buffer).map_err(|e| problem(&path, e))?;
            if n == 0 {
                break;
            }
            self.remaining = self
                .remaining
                .checked_sub(n as u64)
                .ok_or_else(|| "Host dependencies exceed the content limit".to_string())?;
            header.extend_from_slice(&self.buffer[..n.min(256 - header.len())]);
            hash.update(&self.buffer[..n]);
        }
        self.manifest.files.insert(
            name,
            FileSpec {
                sha256: hex::encode(hash.finalize()),
                executable,
            },
        );
        if discover && header.starts_with(b"\x7fELF") {
            let output = dependencies(&path)?;
            for library in libraries(&output).map_err(|e| problem(&path, e))? {
                self.library(library)?;
            }
        } else if executable && let Some(script) = header.strip_prefix(b"#!") {
            let launcher = script
                .split(|b| *b == b'\n')
                .next()
                .unwrap_or_default()
                .split(u8::is_ascii_whitespace)
                .find(|word| !word.is_empty())
                .and_then(|word| std::str::from_utf8(word).ok())
                .ok_or_else(|| format!("Invalid script launcher for {}", path.display()))?;
            let launcher = Path::new(launcher);
            let mode = fs::metadata(launcher)
                .map_err(|e| problem(launcher, e))?
                .mode();
            if mode & 0o111 == 0 {
                return Err(problem(launcher, "script launcher is not executable"));
            }
            self.launchers.insert(path.clone());
            self.file(launcher, true)?;
            self.launchers.remove(&path);
        }
        Ok(())
    }
}

fn text(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("Invalid UTF-8 path: {}", path.display()))
}

fn problem(path: &Path, error: impl std::fmt::Display) -> String {
    format!("Cannot inspect {}: {error}", path.display())
}

fn run(path: &Path, command: &mut Command) -> Result<String, String> {
    let mut child = command
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| problem(path, e))?;
    let limit = Limits::default().manifest_bytes;
    let mut output = String::new();
    let read = child
        .stdout
        .take()
        .expect("piped output")
        .take(limit + 1)
        .read_to_string(&mut output);
    let status = child.wait().map_err(|e| problem(path, e))?;
    if read.map_err(|e| problem(path, e))? as u64 > limit {
        return Err(problem(path, "dependency list exceeds the manifest limit"));
    }
    if !status.success() {
        return Err(problem(path, status));
    }
    Ok(output)
}

fn dependencies(path: &Path) -> Result<String, String> {
    match run(
        path,
        Command::new("/usr/bin/ldd").arg(path).stderr(Stdio::null()),
    ) {
        Ok(output) => Ok(output),
        Err(error) => {
            // GNU ldd also exits with failure for a statically linked executable.
            let headers = run(path, Command::new("/usr/bin/readelf").arg("-lW").arg(path))?;
            let mut types = headers
                .lines()
                .filter_map(|line| line.split_whitespace().next());
            if headers.contains("Elf file type is EXEC")
                && types.clone().any(|t| t == "LOAD")
                && !types.any(|t| matches!(t, "DYNAMIC" | "INTERP"))
            {
                Ok(String::new())
            } else {
                Err(error)
            }
        }
    }
}

fn libraries(output: &str) -> Result<Vec<&Path>, String> {
    let mut paths = Vec::new();
    for line in output.lines().map(str::trim) {
        let path = match line.split_once(" => ") {
            Some((requested, resolved)) => {
                if requested.starts_with('/') {
                    paths.push(Path::new(requested));
                }
                resolved
            }
            None => line,
        };
        if let Some((file, _)) = path.rsplit_once(" (0x")
            && file.starts_with('/')
        {
            paths.push(Path::new(file));
        } else if !line.starts_with("linux-vdso.") && line != "statically linked" {
            return Err(format!("Unresolved library: {line}"));
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_paths_accept_parent_components_and_keep_library_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("bin")).unwrap();
        fs::write(root.join("library.1"), b"fixture").unwrap();
        std::os::unix::fs::symlink("library.1", root.join("library")).unwrap();
        let mut scan = Scan::new();
        scan.library(&root.join("bin/../library")).unwrap();
        assert_eq!(
            scan.manifest.links[&text(&root.join("library")).unwrap()],
            "library.1"
        );
        assert!(
            scan.manifest
                .files
                .contains_key(&text(&root.join("library.1")).unwrap())
        );
    }

    #[test]
    fn resolves_loader_and_library_paths_and_rejects_missing_dependencies() {
        let output =
            "linux-vdso.so.1 (0x1)\nlibz.so => /dir with spaces/libz.so (0x2)\n/lib/ld.so (0x3)";
        assert_eq!(
            libraries(output).unwrap(),
            [
                Path::new("/dir with spaces/libz.so"),
                Path::new("/lib/ld.so")
            ]
        );
        assert_eq!(
            libraries("/requested/loader => /lib/ld.so (0x3)").unwrap(),
            [Path::new("/requested/loader"), Path::new("/lib/ld.so")]
        );
        assert!(
            libraries("liblost.so => not found")
                .unwrap_err()
                .contains("liblost.so")
        );
    }
}
