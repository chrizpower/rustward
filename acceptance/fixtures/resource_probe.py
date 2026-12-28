"""Hold two disposable workloads at a barrier and exercise their cgroup limits."""
import errno
import json
import os
from pathlib import Path
import signal
import sys
import time

sys.path.insert(0, str(Path(__file__).parent))
from common import check_privileges, process, save


def wait(path):
    deadline = time.monotonic() + 35
    while not path.exists():
        if time.monotonic() > deadline:
            raise TimeoutError(path.name)
        time.sleep(0.02)


def denied(path, mode, hidden=False):
    try:
        fd = os.open(path, mode | os.O_CLOEXEC)
    except OSError as error:
        if error.errno in (errno.EACCES, errno.EPERM, errno.EROFS):
            return
        if hidden and error.errno == errno.ENOENT:
            return
        raise
    os.close(fd)
    raise RuntimeError(f"Unexpected access to {path}")


def check_peer(work, peer):
    other = Path(peer["work"])
    denied(other / "ready.json", os.O_RDONLY, True)
    denied(other / "ready.json", os.O_WRONLY, True)
    denied(work.parent.parent / "state/state.db", os.O_RDONLY)
    denied(work.parent.parent / "state/state.db", os.O_WRONLY)
    for folder in ("/tmp", "/dev/shm"):
        assert (Path(folder) / work.name).is_file()
        denied(Path(folder) / other.name, os.O_RDONLY, True)
    for group in peer["groups"]:
        for name in ("cgroup.procs", "memory.max", "cpu.max", "pids.max"):
            denied(Path(group) / name, os.O_WRONLY)
    try:
        os.kill(peer["outside_pid"], 0)
    except (ProcessLookupError, PermissionError):
        return
    raise RuntimeError("Sibling visible in the task PID namespace")


def fill_process_limit(limit):
    reader, writer = os.pipe()
    children = []
    try:
        for _ in range(limit + 1):
            try:
                pid = os.fork()
            except BlockingIOError:
                if not children:
                    raise
                return len(children)
            if pid == 0:
                os.close(writer)
                os.read(reader, 1)
                os._exit(0)
            children.append(pid)
        raise RuntimeError("Process limit did not reject a fork")
    finally:
        os.close(reader)
        os.close(writer)
        for pid in children:
            if os.waitpid(pid, 0)[1]:
                raise RuntimeError("Pressure child failed")


def memory_pressure(work):
    pages = []
    for _ in range(40):
        pages.append(bytearray(1024 * 1024))
        if (work / "pressure-observed").exists():
            return pages
    wait(work / "pressure-observed")
    return pages


def detached(work):
    if os.fork() == 0:
        os.setsid()
        signal.signal(signal.SIGTERM, lambda *_: os.write(2, b"detached-term\n"))
        os.write(1, b"detached-ready\n")
        save(work / "child.json", {**process(), "session": os.getsid(0)})
        time.sleep(35)
        os._exit(1)
    wait(work / "child.json")
    wait(work / "release")


def main():
    check_privileges()
    work = Path(os.environ["RUSTWARD_WORK_DIRECTORY"])
    for folder in ("/tmp", "/dev/shm"):
        (Path(folder) / work.name).touch(exist_ok=False)
    save(work / "ready.json", {**process(), "uid": os.getuid()})
    wait(work / "peer.json")
    peer = json.loads((work / "peer.json").read_text())
    check_peer(work, peer)
    if sys.argv[1] == "guard":
        detached(work)
    else:
        children = fill_process_limit(peer["tasks"])
        deadline = time.process_time() + 0.4
        while time.process_time() < deadline:
            pass
        allocation = memory_pressure(work)
        save(work / "pressure.json", {"children": children, "bytes": sum(map(len, allocation))})
        wait(work / "release")
        assert allocation[-1][-1] == 0


if __name__ == "__main__":
    main()
