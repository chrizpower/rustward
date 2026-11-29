//! Dispatch preparation for read-only task repositories.
mod batch;
pub(crate) use batch::fetch;
mod export;
mod worker;

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::config::repository::{digest, valid_branch};

pub use worker::command;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    policy: String,
    branch: String,
}

impl Request {
    fn valid(&self) -> bool {
        digest(&self.policy) && valid_branch(&self.branch)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checkout {
    pub commit: String,
    pub manifest: String,
}

impl Checkout {
    fn valid(&self) -> bool {
        matches!(self.commit.len(), 40 | 64)
            && self
                .commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && digest(&self.manifest)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Failure {
    Access,
    Fetch,
    MissingBranch,
    Tree,
    Limit,
    Storage,
    Timeout,
    Cancelled,
}

impl Failure {
    pub(crate) fn name(self) -> String {
        serde_json::to_value(self)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

type Reply = Result<Checkout, Failure>;

fn write_message(stream: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *stream, value)?;
    stream.write_all(b"\n")
}

fn read_message<T: serde::de::DeserializeOwned>(reader: impl Read) -> io::Result<T> {
    let mut bytes = Vec::new();
    let mut reader = reader.take(2049);
    let mut byte = [0];
    while reader.read(&mut byte)? == 1 {
        bytes.push(byte[0]);
        if byte == *b"\n" {
            break;
        }
    }
    if bytes.len() > 2048 || bytes.last() != Some(&b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn request(
    root: &Path,
    uid: u32,
    policy: &str,
    branch: &str,
    mut cancelled: impl FnMut() -> bool,
) -> Reply {
    let request = Request {
        policy: policy.into(),
        branch: branch.into(),
    };
    if !request.valid() {
        return Err(Failure::Access);
    }
    use rustix::net::{
        AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with,
    };
    let addr = SocketAddrUnix::new(root.join("prepare.sock")).map_err(|_| Failure::Access)?;
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .map_err(|_| Failure::Limit)?;
    connect(&socket, &addr).map_err(|e| {
        if e == rustix::io::Errno::AGAIN {
            Failure::Limit
        } else {
            Failure::Access
        }
    })?;
    let mut stream = UnixStream::from(socket);
    stream.set_nonblocking(false)?;
    let peer = rustix::net::sockopt::socket_peercred(&stream)
        .map_err(|_| Failure::Access)?
        .uid
        .as_raw();
    if peer != uid && peer != 0 {
        return Err(Failure::Access);
    }
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    write_message(&mut stream, &request)?;
    stream.set_read_timeout(Some(Duration::from_millis(100)))?;
    let deadline = Instant::now() + Duration::from_secs(305);
    let mut stopped = false;
    let mut reply = Vec::new();
    let mut buf = [0; 256];
    while reply.len() <= 2048 && Instant::now() < deadline {
        if !stopped && cancelled() {
            stream.write_all(b"!")?;
            stopped = true;
        }
        match stream.read(&mut buf) {
            Ok(0) => return Err(Failure::Fetch),
            Ok(n) => {
                reply.extend_from_slice(&buf[..n]);
                if reply.ends_with(b"\n") {
                    let result: Reply =
                        read_message(reply.as_slice()).map_err(|_| Failure::Fetch)?;
                    let checkout = result?;
                    return if stopped {
                        Err(Failure::Cancelled)
                    } else if checkout.valid() {
                        Ok(checkout)
                    } else {
                        Err(Failure::Tree)
                    };
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return Err(Failure::Fetch),
        }
    }
    Err(Failure::Timeout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn rejects_missing_or_untrusted_peers_and_invalid_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let uid = rustix::process::geteuid().as_raw();
        let request_tip =
            |uid, branch| request(temp.path(), uid, &"c".repeat(64), branch, || false);
        assert_eq!(request_tip(uid, "HEAD").unwrap_err(), Failure::Access);
        assert_eq!(request_tip(uid, "main").unwrap_err(), Failure::Access);
        let listener = UnixListener::bind(temp.path().join("prepare.sock")).unwrap();
        if uid != 0 {
            assert_eq!(request_tip(uid + 1, "main").unwrap_err(), Failure::Access);
            drop(listener.accept().unwrap());
        }
        for response in [
            vec![],
            b"{\"Ok\":{\"manifest\":\"short\",\"commit\":\"bad\"}}\n".to_vec(),
            vec![b'x'; 2050],
        ] {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let (mut stream, _) = listener.accept().unwrap();
                    assert!(read_message::<Request>(&stream).unwrap().valid());
                    stream.write_all(&response).unwrap();
                });
                assert!(request_tip(uid, "main").is_err());
            });
        }
    }

    #[test]
    fn client_authenticates_and_waits_for_a_complete_reply_or_stop() {
        for cancel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let listener = UnixListener::bind(dir.path().join("prepare.sock")).unwrap();
            let worker = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let req: Request = read_message(&stream).unwrap();
                assert_eq!(req.branch, "main");
                let reply = if cancel {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    assert_eq!(byte, *b"!");
                    Err(Failure::Cancelled)
                } else {
                    Ok(Checkout {
                        commit: "a".repeat(40),
                        manifest: "b".repeat(64),
                    })
                };
                write_message(&mut stream, &reply).unwrap();
            });
            let result = request(
                dir.path(),
                rustix::process::geteuid().as_raw(),
                &"c".repeat(64),
                "main",
                || cancel,
            );
            if cancel {
                assert_eq!(result.unwrap_err(), Failure::Cancelled);
            } else {
                assert!(result.unwrap().valid());
            }
            worker.join().unwrap();
        }
        assert!(read_message::<Request>(&[b'x'; 3000][..]).is_err());
    }
}
