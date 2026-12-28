"""Activate the Git preparer in a disposable acceptance guest."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
import os
import socket
import struct
import subprocess
from threading import Event
import time

from service_case import require, wait_for


LIMITS = {"memory.max": "536870912", "pids.max": "64", "cpu.max": "100000 100000"}
CONNECTIONS = 2


def allow_traversal(repository, workload_uid):
    undefined = 0xffffffff
    entries = [(1, 7, undefined), (2, 1, workload_uid), (4, 5, undefined),
               (16, 5, undefined), (32, 0, undefined)]
    acl = struct.pack("<I", 2) + b"".join(struct.pack("<HHI", *entry) for entry in entries)
    name = "system.posix_acl_access"
    os.setxattr(repository, name, acl, os.XATTR_CREATE)
    require(os.getxattr(repository, name) == acl and repository.stat().st_mode & 0o777 == 0o750,
            "wrong repository traversal permissions")


@contextmanager
def request_group(parent, number):
    group = parent / f"prepare-{number}"
    group.mkdir()
    try:
        for name, value in LIMITS.items():
            (group / name).write_text(value)
            require((group / name).read_text().strip() == value, f"wrong preparer {name}")
        yield group
    finally:
        (group / "cgroup.kill").write_text("1")
        wait_for(lambda: "populated 0" in (group / "cgroup.events").read_text().splitlines(),
                 "Git preparation left descendants", timeout=5)
        group.rmdir()


@contextmanager
def worker(parent, number, connection, command, log):
    with request_group(parent, number) as group:
        args = ["/bin/sh", "-ec", 'echo 0 > "$1/cgroup.procs"; shift; exec "$@"',
                "prepare", group, *command]
        child = subprocess.Popen(args, stdin=connection, stdout=log, stderr=log,
                                 env={"PATH": "/usr/bin:/bin"})
        try:
            yield child
        finally:
            if child.poll() is None:
                child.kill()
            child.wait(timeout=5)


def serve(listener, uid, launch, stop):
    count = 0
    active = {}
    try:
        while not stop.is_set():
            for child, (close, start) in list(active.items()):
                status = child.poll()
                if status is not None:
                    close()
                    del active[child]
                    require(status == 0, "Git preparer failed")
                else:
                    require(time.monotonic() - start < 310, "Git preparer timed out")
            if len(active) >= CONNECTIONS:
                stop.wait(0.02)
                continue
            try:
                connection, _ = listener.accept()
            except TimeoutError:
                continue
            with connection:
                peer = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
                if struct.unpack("iII", peer)[1] != uid:
                    continue
                count += 1
                scope = ExitStack()
                child = scope.enter_context(launch(count, connection))
                active[child] = scope.close, time.monotonic()
    finally:
        with ExitStack() as cleanup:
            for close, _ in active.values():
                cleanup.callback(close)
    return count


@contextmanager
def listen(path, uid, launch):
    with socket.socket(socket.AF_UNIX) as listener:
        mask = os.umask(0o177)
        try:
            listener.bind(str(path))
        finally:
            os.umask(mask)
        try:
            os.chown(path, uid, -1, follow_symlinks=False)
            listener.listen(CONNECTIONS)
            listener.settimeout(0.05)
            stop = Event()
            with ThreadPoolExecutor(max_workers=1) as pool:
                server = pool.submit(serve, listener, uid, launch, stop)
                try:
                    yield
                finally:
                    stop.set()
                    server.result()
        finally:
            path.unlink()


@contextmanager
def activate(parent, repository, exe, account, publisher, evidence):
    require(parent.is_absolute() and parent.resolve(strict=True) == parent
            and parent.is_relative_to("/sys/fs/cgroup")
            and parent.stat().st_uid == 0 and not parent.stat().st_mode & 0o022,
            "use a root-owned cgroup for the preparer fixture")
    require(not (parent / "cgroup.procs").read_text()
            and not any(child.is_dir() for child in parent.iterdir()),
            "the preparer cgroup must be empty")
    require(account.pw_uid != publisher.pw_uid and min(account.pw_uid, publisher.pw_uid) > 0,
            "use separate non-root accounts")
    (parent / "cgroup.subtree_control").write_text("+cpu +memory +pids")
    path = evidence / "repository-preparer.log"
    command = ["/usr/bin/setpriv", f"--reuid={publisher.pw_uid}", f"--regid={publisher.pw_gid}",
               "--clear-groups", "--bounding-set=-all", "--inh-caps=-all", "--ambient-caps=-all",
               "--no-new-privs", exe, "repository-prepare", repository, str(account.pw_uid)]
    with path.open("x") as log:
        def launch(number, connection):
            return worker(parent, number, connection, command, log)

        with listen(repository / "prepare.sock", account.pw_uid, launch):
            yield path.read_text
