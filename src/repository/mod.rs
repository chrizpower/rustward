//! Dispatch preparation for read-only task repositories.
mod batch;
mod cleanup;
mod diagnostic;
mod export;
mod protection;
mod worker;

pub(crate) use batch::fetch;
pub use diagnostic::*;
pub(crate) use protection::Protection;

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::config::repository::{digest, valid_branch};

pub use worker::command;

const MAX_PROTECTED: usize = 4096;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    policy: String,
    branch: String,
    #[serde(default)]
    pressure: Option<Pressure>,
    #[serde(skip)]
    protected: Vec<String>,
    #[serde(default)]
    execution_uid: u32,
}

impl Request {
    fn valid(&self) -> bool {
        digest(&self.policy)
            && valid_branch(&self.branch)
            && self
                .pressure
                .is_none_or(|p| p.low < p.high && p.high <= 100)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checkout {
    pub commit: String,
    pub manifest: String,
    #[serde(default)]
    pub cleanup: Option<CleanupReport>,
    #[serde(skip)]
    pin: Option<std::sync::Arc<String>>,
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
    Detail(Diagnostic),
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
    protection: Option<&Protection>,
    mut cancelled: impl FnMut() -> bool,
) -> Reply {
    let request = Request {
        policy: policy.into(),
        branch: branch.into(),
        pressure: protection.map(|p| p.pressure),
        ..Request::default()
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
    let mut pin = None;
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
                    if reply == b"protect\n" {
                        if stopped {
                            return Err(Failure::Cancelled);
                        }
                        let ids = protection.and_then(Protection::protected);
                        write_message(&mut stream, &ids.as_ref().map(Vec::len))?;
                        for id in ids.into_iter().flatten() {
                            stream.write_all(id.as_bytes())?;
                        }
                        reply.clear();
                        continue;
                    }
                    if let Some(id) = reply.strip_prefix(b"pin ") {
                        if stopped {
                            return Err(Failure::Cancelled);
                        }
                        let id =
                            std::str::from_utf8(&id[..id.len() - 1]).map_err(|_| Failure::Tree)?;
                        if !digest(id) || pin.is_some() {
                            return Err(Failure::Tree);
                        }
                        pin = Some(protection.ok_or(Failure::Access)?.pin(id.into())?);
                        stream.write_all(b"+")?;
                        reply.clear();
                        continue;
                    }
                    let result: Reply =
                        read_message(reply.as_slice()).map_err(|_| Failure::Fetch)?;
                    if let Some(protection) = protection {
                        protection.observe(&result);
                    }
                    let mut checkout = result?;
                    if protection.is_some() && pin.as_deref() != Some(&checkout.manifest) {
                        return Err(Failure::Tree);
                    }
                    checkout.pin = pin;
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
            |uid, branch| request(temp.path(), uid, &"c".repeat(64), branch, None, || false);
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
                        cleanup: None,
                        pin: None,
                    })
                };
                write_message(&mut stream, &reply).unwrap();
            });
            let result = request(
                dir.path(),
                rustix::process::geteuid().as_raw(),
                &"c".repeat(64),
                "main",
                None,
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
