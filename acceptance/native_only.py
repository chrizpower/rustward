"""Run the native service without a manager, user bus, launcher or provider."""
import json
import os
from pathlib import Path
import platform
import pwd
import shutil
import signal
import sqlite3
import subprocess
import sys

from dual import delegation
from manifest import Host, digest, source, tree_manifest
from prepare import create_root, identify, provision_state, write
from service_case import control, require, wait_for


class NativeHost(Host):
    def __init__(self, root):
        self.root = root
        self.value = {"version": 2, "files": {}}

    def pin(self, logical):
        require("systemd" not in str(logical), "Unexpected systemd dependency")
        target = self.root / logical.relative_to("/")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(logical, target)
        self.value["files"][str(logical)] = {
            "sha256": digest(target), "executable": bool(target.stat().st_mode & 0o111)}


def prepare(root, tools, account):
    create_root(root, account, service=False)
    provision_state(root / "state", account, "/state")
    for name in ("tmp", "dev/shm", "proc", "sys/fs/cgroup", "run/rustward", "tasks", "schedules"):
        (root / name).mkdir(parents=True)
    for name in ("dev/null", "run/rustward/workload"):
        (root / name).touch()
    shutil.copy("/run/rustward/workload-id", root / "run/rustward/workload-id")
    shutil.copy(tools / "rustward", root / "rustward")
    stage = root / "staging"
    (stage / "bin").mkdir(parents=True)
    program = stage / "bin/printf"
    shutil.copy("/usr/bin/printf", program)
    host = NativeHost(root)
    host.libraries(root / "rustward")
    host.libraries(program)
    host_manifest = root / "host.toml"
    write(host_manifest, source(host.value))
    host_id = identify(tools / "acceptance", "host", host_manifest)
    host_manifest.rename(root / "hosts" / f"{host_id}.toml")
    directories, files = tree_manifest(stage)
    manifest = stage / "runtime.toml"
    write(manifest, source({"version": 1, "host": host_id, "directories": directories, "files": files}))
    runtime_id = identify(tools / "acceptance", "runtime", manifest)
    stage.rename(root / "runtimes" / runtime_id)
    write(root / "rustward.toml", """version=2
[storage]
state_directory="/state"
[execution]
supervisor="native"
[run_resources]
memory_max_bytes=134217728
tasks_max=16
cpu_quota_percent=50
""")
    task = f"""label="standalone"
executable="/runtimes/{runtime_id}/bin/printf"
working_directory="/runtimes/{runtime_id}"
arguments=[{{literal="%s"}},{{literal="native $HOME *"}}]
inputs=[]
timeout_seconds=30
cleanup_grace_seconds=2
"""
    write(root / "tasks/ordinary.toml", task)
    write(root / "tasks/protected.toml", task.replace('label="standalone"', 'label="protected"')
          + '[credential]\nname="not-provisioned"\ndelivery="file"\n')
    return runtime_id, host_id


def exercise(root, runtime_id, account):
    def bind(source):
        subprocess.run(["mount", "--bind", source, root / source.lstrip("/")], check=True)

    def isolated(user, args):
        return ["setpriv", "--no-new-privs", "--inh-caps=-all", "--ambient-caps=-all",
                "/usr/bin/env", "-i", "/usr/sbin/chroot",
                f"--userspec=+{user.pw_uid}:+{user.pw_gid}", "--groups=", root, *args]

    require(os.getpid() == 1, "The test process needs its own PID namespace")
    # The launcher makes the root mount private. A chroot directory alone is not a mount.
    subprocess.run(["mount", "--bind", root, root], check=True)
    for path in ("/proc", "/dev/null", "/run/rustward/workload"):
        bind(path)
    name = "native-only"
    args = isolated(account, ["/rustward", "serve", "/rustward.toml", name,
                              "/runtimes", "/hosts", "/work", runtime_id, "0"])
    denied = subprocess.run(args, text=True, capture_output=True, timeout=30)
    require(denied.returncode != 0 and "native preflight" in denied.stderr,
            f"Expected a delegation error, got {denied.stderr}")
    bind("/sys/fs/cgroup")

    def request(command, **fields):
        return control(account, "/rustward", name, isolated, command, **fields)

    def submit(task, expected):
        run = request("submit", key=request("issue_key")["key"], task_id=task)["run_id"]
        def finished():
            state = request("status", run_id=run)
            if state["phase"] == "Completed":
                require(state["result"] == expected, f"Unexpected {task} result {state}")
                return True
            return False
        wait_for(finished, "Run did not finish", timeout=45)
        return run

    service = subprocess.Popen(args)
    try:
        def ready():
            require(service.poll() is None, "Native service exited during startup")
            return request("service_status", startup=True)
        require(wait_for(ready, "Native service startup deadline")["paused"], "Expected paused service")
        request("resume")
        missing = submit("protected", "Failure")
        ordinary = submit("ordinary", "Success")
        service.send_signal(signal.SIGTERM)
        require(service.wait(timeout=30) == 0, "Native shutdown failed")
    finally:
        if service.poll() is None:
            service.kill()
            service.wait(timeout=10)
    stdout = root / "state/output" / ordinary / "stdout.log"
    require(stdout.read_bytes() == b"native $HOME *", "Literal arguments changed")
    with sqlite3.connect((root / "state/state.db").as_uri() + "?mode=ro", uri=True) as db:
        launches = {row[0]: row[1:] for row in db.execute(
            "SELECT run_id,supervisor,start_state,cleanup_confirmed,launch_failure FROM launches")}
        require(launches == {
            missing: ("native", "rejected", 1, "runtime_command"),
            ordinary: ("native", "accepted", 1, None),
        }, "Unexpected native launch or cleanup evidence")
    print(json.dumps({"ordinary": ordinary, "missing_provider": missing, "negative_delegation": True}))


def run(root, tools, account, fixture):
    jail = root / "standalone"
    runtime, host = prepare(jail, tools, account)
    report = {"status": "failed", "supervisor": "native", "runtime": runtime,
              "host": host, "revision": fixture["source_revision"],
              "kernel": platform.release(), "architecture": platform.machine()}
    evidence = root / "evidence"
    try:
        with delegation(account, "standalone") as enter:
            args = enter(["unshare", "--net", "--pid", "--fork", "--kill-child", "--mount-proc",
                          sys.executable, "-B", Path(__file__).resolve(), jail, runtime, account.pw_name])
            with (evidence / "standalone.log").open("w") as log:
                result = subprocess.run(args, check=True, text=True, stdout=subprocess.PIPE,
                                        stderr=log, timeout=180)
            report.update(json.loads(result.stdout))
        report["status"] = "passed"
    finally:
        write(evidence / "standalone.json", json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    exercise(Path(sys.argv[1]), sys.argv[2], pwd.getpwnam(sys.argv[3]))
