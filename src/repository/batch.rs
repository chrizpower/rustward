use super::{Failure, Reply};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

#[derive(Hash, PartialEq, Eq, Clone)]
struct Key {
    root: PathBuf,
    uid: u32,
    policy: String,
    branch: String,
}
struct Reader {
    stop: Arc<AtomicBool>,
    reply: mpsc::Sender<Reply>,
}
#[derive(Default)]
pub(super) struct Waiting(Mutex<HashMap<Key, Vec<Reader>>>);

pub(crate) fn fetch(
    root: &Path,
    uid: u32,
    policy: &str,
    branch: &str,
    protection: Arc<super::Protection>,
    cancelled: impl Fn() -> bool,
) -> Reply {
    let waiting = &protection.waiting.0;
    let key = Key {
        root: root.into(),
        uid,
        policy: policy.into(),
        branch: branch.into(),
    };
    let (reply, receive) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(cancelled()));
    let reader = Reader {
        stop: stop.clone(),
        reply,
    };
    {
        let mut requests = waiting.lock().map_err(|_| Failure::Storage)?;
        if let Some(queue) = requests.get_mut(&key) {
            queue.push(reader);
        } else {
            requests.insert(key.clone(), vec![reader]);
            let owned = key.clone();
            let protection = protection.clone();
            if std::thread::Builder::new()
                .name("rustward-fetch".into())
                .spawn(move || work(&owned, protection))
                .is_err()
            {
                requests.remove(&key);
                return Err(Failure::Limit);
            }
        }
    }
    loop {
        if cancelled() {
            stop.store(true, Ordering::Release);
            let mut requests = waiting.lock().map_err(|_| Failure::Storage)?;
            if let Some(queue) = requests.get_mut(&key)
                && let Some(i) = queue.iter().position(|r| Arc::ptr_eq(&stop, &r.stop))
            {
                queue.swap_remove(i);
                return Err(Failure::Cancelled);
            }
        }
        match receive.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => {
                return if stop.load(Ordering::Acquire) {
                    Err(Failure::Cancelled)
                } else {
                    result
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(_) => return Err(Failure::Fetch),
        }
    }
}

fn work(key: &Key, protection: Arc<super::Protection>) {
    let waiting = &protection.waiting.0;
    loop {
        let mut readers = {
            let mut requests = waiting.lock().unwrap_or_else(|e| e.into_inner());
            let list = requests.get_mut(key).unwrap();
            if list.is_empty() {
                requests.remove(key);
                return;
            }
            std::mem::take(list)
        };
        let all_stopped = |readers: &mut Vec<Reader>| {
            let Some(keep) = readers
                .iter()
                .find(|r| !r.stop.load(Ordering::Acquire))
                .map(|r| r.stop.clone())
            else {
                return true;
            };
            readers.retain(|r| {
                if !Arc::ptr_eq(&keep, &r.stop) && r.stop.load(Ordering::Acquire) {
                    let _ = r.reply.send(Err(Failure::Cancelled));
                    false
                } else {
                    true
                }
            });
            false
        };
        let reply = if all_stopped(&mut readers) {
            Err(Failure::Cancelled)
        } else {
            if readers.len() > 1 {
                eprintln!("repository shared_fetch");
            }
            super::request(
                &key.root,
                key.uid,
                &key.policy,
                &key.branch,
                Some(&protection),
                || all_stopped(&mut readers),
            )
        };
        for reader in readers {
            let _ = reader.reply.send(reply.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::{Checkout, Request, read_message, write_message};
    use std::{
        io::{Read, Write},
        os::unix::net::UnixListener,
    };

    #[test]
    fn groups_pending_readers_and_detaches_cancelled_runs() {
        let temp = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(temp.path().join("prepare.sock")).unwrap();
        let (seen, ready) = mpsc::channel();
        let (release, go) = mpsc::channel();
        let uid = rustix::process::geteuid().as_raw();
        let cancel = AtomicBool::new(false);
        let (registered, wait) = mpsc::channel();
        let protection = Arc::new(crate::repository::Protection::new(
            temp.path().join("db"),
            crate::safety::Safety::default(),
        ));
        let fetch_one = |watch: bool| {
            let calls = std::cell::Cell::new(0);
            fetch(
                temp.path(),
                uid,
                &"a".repeat(64),
                "main",
                protection.clone(),
                || {
                    calls.set(calls.get() + 1);
                    if calls.get() == 2 {
                        registered.send(()).unwrap();
                    }
                    watch && cancel.load(Ordering::Acquire)
                },
            )
        };
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for commit in ["1", "2"] {
                    let (mut stream, _) = listener.accept().unwrap();
                    let req: Request = read_message(&stream).unwrap();
                    assert!(req.valid());
                    seen.send(()).unwrap();
                    go.recv_timeout(Duration::from_secs(5)).unwrap();
                    writeln!(stream, "pin {}", "a".repeat(64)).unwrap();
                    let mut ack = [0];
                    stream.read_exact(&mut ack).unwrap();
                    assert_eq!(&ack, b"+");
                    write_message(
                        &mut stream,
                        &Ok::<_, Failure>(Checkout {
                            commit: commit.repeat(40),
                            manifest: "a".repeat(64),
                            cleanup: None,
                            pin: None,
                        }),
                    )
                    .unwrap();
                }
            });
            let first = scope.spawn(|| fetch_one(false));
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let second = scope.spawn(|| fetch_one(false));
            let cancelled = scope.spawn(|| fetch_one(true));
            for _ in 0..2 {
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            release.send(()).unwrap();
            assert_eq!(first.join().unwrap().unwrap().commit, "1".repeat(40));
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            cancel.store(true, Ordering::Release);
            assert_eq!(cancelled.join().unwrap().unwrap_err(), Failure::Cancelled);
            release.send(()).unwrap();
            assert_eq!(second.join().unwrap().unwrap().commit, "2".repeat(40));
        });
    }
}
