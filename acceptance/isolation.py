"""Prepare one workload account in the disposable acceptance guest."""

import ctypes
import os
from pathlib import Path
import pwd
import socket
import subprocess


def setup(account):
    root = Path("/run/rustward")
    root.mkdir(mode=0o755, exist_ok=True)
    credentials = root / "credentials"
    credentials.mkdir(mode=0o700)
    os.chown(credentials, account.pw_uid, account.pw_gid)
    subprocess.run(["useradd", "--user-group", "--no-create-home", "--shell",
                    "/usr/sbin/nologin", "rustward-workload"], check=True)
    task = pwd.getpwnam("rustward-workload")
    if task.pw_uid == account.pw_uid or task.pw_uid != task.pw_gid:
        raise ValueError("The workload needs a separate matching UID and GID")
    (root / "workload-id").write_text(f"{task.pw_uid}\n")
    # A masked container proc mount can prevent mounting a new proc in a child PID namespace.
    private = root / "private"
    private.mkdir(mode=0o700)
    proc = private / "proc"
    proc.mkdir()
    subprocess.run(["mount", "-t", "proc", "-o", "ro,nosuid,nodev,noexec", "proc", proc],
                   check=True)
    pin_namespace(account, task.pw_uid, root)


def pin_namespace(account, workload_uid, root):
    parent, child = socket.socketpair()
    pid = os.fork()
    if pid == 0:
        try:
            parent.close()
            os.setgroups([])
            os.setgid(account.pw_gid)
            os.setuid(account.pw_uid)
            if ctypes.CDLL(None).unshare(0x10000000) != 0:
                os._exit(1)
            child.sendall(b"1")
            child.recv(1)
            os._exit(0)
        except BaseException:
            os._exit(1)
    child.close()
    try:
        if parent.recv(1) != b"1":
            raise RuntimeError("Cannot create the workload user namespace")
        process = Path("/proc") / str(pid)
        for kind in ("uid_map", "gid_map"):
            (process / kind).write_text(f"{workload_uid} {workload_uid} 1\n")
        namespace = root / "workload"
        namespace.touch()
        subprocess.run(["mount", "--bind", process / "ns/user", namespace], check=True)
    finally:
        parent.close()
        os.waitpid(pid, 0)
