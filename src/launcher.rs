//! The launcher preserves the admitted command arguments. For a credential run,
//! the controller prefixes the credential name, source, and unit directory.
use crate::supervision::{Error, Profile};
use std::{
    ffi::OsString,
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::Path,
    process::Command,
};

fn command(
    arguments: impl Iterator<Item = OsString>,
    credential_directory: Option<&Path>,
) -> Result<Command, Error> {
    let mut arguments = arguments.peekable();
    let credential = if arguments
        .next_if(|arg| arg == "--credential-file")
        .is_some()
    {
        let name = arguments.next().ok_or(Error::InvalidRequest)?;
        let name = name
            .to_str()
            .filter(|name| crate::config::valid_credential_name(name))
            .ok_or(Error::InvalidRequest)?;
        let source = arguments.next().ok_or(Error::InvalidRequest)?;
        let expected = arguments.next().ok_or(Error::InvalidRequest)?;
        let directory = credential_directory
            .filter(|path| path.as_os_str() == expected)
            .ok_or(Error::Credential)?;
        if !crate::runtime::normal_absolute(directory)
            || !crate::runtime::normal_absolute(Path::new(&source))
        {
            return Err(Error::InvalidRequest);
        }
        Some((name.to_owned(), source, directory.join(name)))
    } else {
        None
    };
    let python = arguments
        .next_if(|arg| arg == "--python-environment")
        .map(|_| arguments.next().ok_or(Error::InvalidRequest))
        .transpose()?;
    let runtime = arguments.next().ok_or(Error::InvalidRequest)?;
    let work = arguments.next().ok_or(Error::InvalidRequest)?;
    let executable = arguments.next().ok_or(Error::InvalidRequest)?;
    if !crate::runtime::normal_absolute(Path::new(&executable)) {
        return Err(Error::InvalidRequest);
    }
    let mut profile = Profile::for_run(
        rustix::process::geteuid().as_raw(),
        Path::new(&runtime),
        Path::new(&work),
    )?;
    if let Some(path) = &python {
        profile = profile.with_python_environment(Path::new(path))?;
    }
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .env_clear()
        .envs(profile.environment());
    if let Some((name, source, path)) = credential {
        let output = std::fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(&path)
            .map_err(|_| Error::Credential)?;
        let status = Command::new(Path::new(&runtime).join("bin/systemd-creds"))
            .env_clear()
            .args(["--user", "--newline=no", "decrypt"])
            .arg(format!("--name={name}"))
            .arg(source)
            .arg("-")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .stdout(output)
            .status()
            .map_err(|_| Error::Credential)?;
        if !status.success() {
            return Err(Error::Credential);
        }
        command.env("RUSTWARD_CREDENTIAL_FILE", path);
    }
    Ok(command)
}
pub fn execute(
    arguments: impl Iterator<Item = OsString>,
) -> Result<std::convert::Infallible, Error> {
    let directory = std::env::var_os("RUNTIME_DIRECTORY");
    let _ = command(arguments, directory.as_deref().map(Path::new))?.exec();
    Err(Error::Unavailable)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clears_environment_and_preserves_paths_and_every_argument() {
        let args = [
            "/runtime=a",
            "/work dir",
            "/runtime=a/bin/task=b",
            "--name",
            "two words",
            "$HOME %i; *",
            "",
            "a=b",
        ];
        let cmd = command(args.map(OsString::from).into_iter(), None).unwrap();
        assert_eq!(cmd.get_program(), args[2]);
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), &args[3..]);
        let env = cmd
            .get_envs()
            .map(|(key, value)| (key.to_str().unwrap(), value.unwrap().to_str().unwrap()))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(env.len(), 7);
        assert_eq!(env["PATH"], "/runtime=a/bin");
        assert_eq!(env["HOME"], "/work dir");
        assert_eq!(env["TMPDIR"], "/work dir");
        assert_eq!(env["TZ"], "UTC");
        assert_eq!(env["LANG"], "C.UTF-8");
    }
    #[test]
    fn credential_setup_fails_closed_on_missing_or_invalid_sources() {
        let root = tempfile::tempdir().unwrap();
        for (name, source, directory) in [
            ("sample", "/source", None),
            ("sample", "relative", Some(root.path())),
            ("../sample", "/source", Some(root.path())),
            ("sample", "/source", Some(Path::new("relative"))),
            ("sample", "/source", Some(root.path())),
        ] {
            let args = [
                "--credential-file",
                name,
                source,
                root.path().to_str().unwrap(),
                "/runtime",
                "/work",
                "/task",
            ];
            assert!(command(args.map(OsString::from).into_iter(), directory).is_err());
        }
    }
    #[test]
    fn credential_helper_must_finish_successfully_before_exec() {
        let directory = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let bin = runtime.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let helper = bin.join("systemd-creds");
        for (name, program, succeeds) in [
            ("first", "/bin/false", false),
            ("second", "/bin/true", true),
        ] {
            std::fs::copy(program, &helper).unwrap();
            let args = [
                "--credential-file",
                name,
                "/source",
                directory.path().to_str().unwrap(),
                runtime.path().to_str().unwrap(),
                "/work",
                "/task",
            ];
            let result = command(args.map(OsString::from).into_iter(), Some(directory.path()));
            assert_eq!(result.is_ok(), succeeds);
            if let Ok(cmd) = result {
                let env = cmd.get_envs().collect::<std::collections::BTreeMap<_, _>>();
                assert_eq!(
                    env[std::ffi::OsStr::new("RUSTWARD_CREDENTIAL_FILE")],
                    Some(directory.path().join(name).as_os_str())
                );
            }
            assert!(command(args.map(OsString::from).into_iter(), Some(directory.path())).is_err());
        }
    }
    #[test]
    fn rejects_incomplete_or_unsafe_launcher_profiles() {
        for args in [
            vec![],
            vec!["/runtime"],
            vec!["/runtime", "/work"],
            vec!["relative", "/work", "/task"],
            vec!["/runtime", "/work", "relative"],
            vec!["/runtime:other", "/work", "/task"],
        ] {
            assert!(command(args.into_iter().map(OsString::from), None).is_err());
        }
        for (uid, runtime, work, launcher) in [
            (0, "/runtime", "/work", "/launcher"),
            (1000, "/runtime", "relative", "/launcher"),
            (1000, "/runtime", "/work", "relative"),
            (1000, "/runtime", "/work", "/bad\0launcher"),
            (1000, "/bad\0runtime", "/work", "/launcher"),
        ] {
            assert!(
                Profile::with_launcher(
                    uid,
                    Path::new(runtime),
                    Path::new(work),
                    Path::new(launcher)
                )
                .is_err()
            );
        }
    }
}
