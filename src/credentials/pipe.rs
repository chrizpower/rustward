use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::ioctl_fionread,
    pipe::fcntl_getpipe_size,
};
use std::{
    io::{self, PipeReader, PipeWriter},
    process::ExitStatus,
};

pub const MAX_BYTES: usize = 4096;

pub struct Pending(PipeReader);
pub struct Input(PipeReader);

/// The provider must fit its entire response in the pipe before the first read.
pub fn channel() -> io::Result<(Pending, PipeWriter)> {
    let (reader, writer) = io::pipe()?;
    if fcntl_getpipe_size(&reader)? < MAX_BYTES {
        return Err(io::Error::other("Insufficient credential pipe capacity"));
    }
    Ok((Pending(reader), writer))
}

impl Pending {
    /// The caller must enforce the provider deadline and close its copy of stdout.
    /// Only the provider can confirm that the decrypted value is complete.
    pub fn finish(self, status: ExitStatus) -> io::Result<Input> {
        if !status.success() {
            return Err(io::Error::other("Credential provider failed"));
        }
        let mut descriptors = [PollFd::new(&self.0, PollFlags::empty())];
        // A concurrent fork holds close-on-exec descriptors until exec.
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: 250_000_000,
        };
        if poll(&mut descriptors, Some(&timeout))? != 1
            || descriptors[0].revents() != PollFlags::HUP
        {
            return Err(io::Error::other("Credential pipe still has a writer"));
        }
        if !(1..=MAX_BYTES as u64).contains(&ioctl_fionread(&self.0)?) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid credential size",
            ));
        }
        Ok(Input(self.0))
    }
}

impl Input {
    pub fn into_reader(self) -> PipeReader {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::process::ExitStatusExt,
        process::{Command, Stdio},
    };

    #[test]
    fn accepts_each_boundary_and_preserves_the_stream_until_eof() {
        for size in [1, MAX_BYTES] {
            let (pending, mut writer) = channel().unwrap();
            let data = vec![0xa5; size];
            writer.write_all(&data).unwrap();
            drop(writer);
            let mut input = pending
                .finish(ExitStatus::from_raw(0))
                .unwrap()
                .into_reader();
            let mut bytes = vec![0; size];
            input.read_exact(&mut bytes).unwrap();
            assert!(bytes == data);
            assert_eq!(input.read(&mut bytes).unwrap(), 0);
        }
    }

    #[test]
    fn rejects_empty_and_oversize_responses() {
        for size in [0, MAX_BYTES + 1] {
            let (pending, mut writer) = channel().unwrap();
            assert!(fcntl_getpipe_size(&writer).unwrap() >= size);
            writer.write_all(&vec![0; size]).unwrap();
            drop(writer);
            assert!(matches!(
                pending.finish(ExitStatus::from_raw(0)),
                Err(error) if error.kind() == io::ErrorKind::InvalidData
            ));
        }
    }

    #[test]
    fn rejects_an_open_writer_and_discards_the_reader() {
        // A concurrent fork in another test can temporarily retain the reader.
        const CHILD: &str = "RUSTWARD_TEST_PIPE_CLOSE";
        if std::env::var_os(CHILD).is_none() {
            assert!(
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "credentials::pipe::tests::rejects_an_open_writer_and_discards_the_reader"
                    ])
                    .env(CHILD, "1")
                    .status()
                    .unwrap()
                    .success()
            );
            return;
        }
        let (pending, mut writer) = channel().unwrap();
        writer.write_all(&[1]).unwrap();
        assert!(pending.finish(ExitStatus::from_raw(0)).is_err());
        assert_eq!(
            writer.write(&[2]).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn dropping_a_pending_delivery_stops_a_full_pipe_writer() {
        let (pending, mut writer) = channel().unwrap();
        let capacity = fcntl_getpipe_size(&writer).unwrap();
        writer.write_all(&vec![0; capacity]).unwrap();
        let mut child = Command::new("/usr/bin/head")
            .env_clear()
            .args(["-c", "1", "/dev/zero"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(writer)
            .spawn()
            .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        drop(pending);
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn rejects_partial_output_after_failure_or_signal() {
        for status in [1 << 8, 9] {
            let (pending, mut writer) = channel().unwrap();
            writer.write_all(&[1]).unwrap();
            drop(writer);
            assert!(pending.finish(ExitStatus::from_raw(status)).is_err());
        }
    }

    #[test]
    fn passes_provider_output_directly_to_consumer_stdin() {
        let (pending, writer) = channel().unwrap();
        let status = Command::new("/usr/bin/head")
            .env_clear()
            .args(["-c", "32", "/dev/zero"])
            .stdin(Stdio::null())
            .stdout(writer)
            .status()
            .unwrap();
        let input = pending.finish(status).unwrap();
        let count = Command::new("/usr/bin/wc")
            .env_clear()
            .arg("-c")
            .stdin(input.into_reader())
            .output()
            .unwrap();
        assert!(count.status.success());
        assert_eq!(count.stdout, b"32\n");
    }
}
