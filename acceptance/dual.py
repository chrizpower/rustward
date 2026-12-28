"""Exercise supervisor changes through serve and ctl in the disposable guest."""
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import platform
import pwd
from secrets import token_hex
import signal
import sqlite3
import subprocess

import pipe_case
import provider_case
from fixtures.ssh_policy import USER
from prepare import create_root
from service_case import control, require, wait_for
from ssh_credentials import encrypt, scan

CGROUP = Path("/sys/fs/cgroup")
CONTROLLERS = "+cpu +memory +pids"


def prepare_target():
    try:
        pwd.getpwnam(USER)
    except KeyError:
        subprocess.run(["/usr/sbin/useradd", "--create-home", "--shell", "/bin/sh",
                        "--password", "", USER], check=True, timeout=15)
    Path("/run/sshd").mkdir(exist_ok=True)
    host = Path("/run/rustward-dual/host_key")
    host.parent.mkdir(mode=0o700)
    subprocess.run(["/usr/bin/ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "",
                    "-f", host], check=True, timeout=15)
    pipe_case.HOST_KEY = host


def enter_service(service, args):
    return ["/bin/sh", "-ec", 'echo 0 > "$1"; shift; exec "$@"',
            "enter-service", service / "cgroup.procs", *args]


@contextmanager
def delegation(account, name="dual"):
    require(name.isalnum() and account.pw_uid > 0, "Invalid test delegation")
    parent = CGROUP / f"rustward-{name}"
    service = parent / "service"
    (CGROUP / "cgroup.subtree_control").write_text(CONTROLLERS)
    parent.mkdir()
    try:
        (parent / "cgroup.subtree_control").write_text(CONTROLLERS)
        service.mkdir()
        for path in (parent, parent / "cgroup.procs", parent / "cgroup.threads",
                     parent / "cgroup.subtree_control", service / "cgroup.procs"):
            os.chown(path, account.pw_uid, account.pw_gid)

        def enter(args):
            return enter_service(service, args)

        yield enter
        require(not any(p.is_dir() and p != service for p in parent.iterdir()),
                "Run cgroup survived native shutdown")
        require(not (service / "cgroup.procs").read_text(), "Native service still running")
    finally:
        (parent / "cgroup.kill").write_text("1")
        wait_for(lambda: "populated 0" in (parent / "cgroup.events").read_text(),
                 "Native fixture still populated")
        for child in parent.iterdir():
            if child.is_dir():
                child.rmdir()
        parent.rmdir()


def task(case, runtime, name, script, arguments, delivery=None):
    credential = f"[credential]\nname='vault'\ndelivery='{delivery}'\n" if delivery else ""
    values = ["-I", "-B", script, *map(str, arguments)]
    entries = ",".join("{literal=" + json.dumps(v) + "}" for v in values)
    (case / "tasks" / f"{name}.toml").write_text(
        f"label='{name}'\nexecutable='{runtime}/bin/python3'\nworking_directory='{runtime}'\n"
        f"arguments=[{entries}]\ninputs=[]\ntimeout_seconds=90\n{credential}")


def rows(case, sql):
    path = case / "state/state.db"
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute(sql).fetchall()


def snapshots(case):
    return rows(case, "SELECT sequence,run_id,task_id,task_snapshot,task_revision,config_revision,"
                "arguments,runtime_id FROM runs ORDER BY sequence")


def launches(case):
    return rows(case, "SELECT run_id,supervisor,cleanup_confirmed,dispatched_at "
                "FROM launches JOIN runs USING(run_id) ORDER BY sequence")


def rejected_switch(case, command, expected):
    def current():
        return [rows(case, f"SELECT * FROM {table} ORDER BY rowid")
                for table in ("runs", "launches", "dispatch_control")]

    original = current()
    result = subprocess.run(command, timeout=15, capture_output=True, text=True)
    reason = f"Restart with supervisor {expected} to recover unfinished runs, then retry"
    require(result.returncode != 0 and reason in result.stderr,
            "Wrong supervisor did not give recovery instructions")
    require(current() == original, "Rejected switch changed admission or launch state")
    return reason


def failure_evidence(case):
    details = []
    for path in [case / "daemon.log", *(case / "logs").glob("*/*.log")]:
        data = path.read_bytes()
        terms = ["Permission denied", "Operation not permitted", "No such file", "Credential",
                 "No module named", "Traceback", "AssertionError", "Connection refused",
                 "Host key verification failed", "Failed to connect", "native preflight",
                 "isolation unavailable", "agent", "systemd-creds", "Unable to decrypt"]
        details.append({"file": str(path.relative_to(case)),
                        "diagnostics": [term for term in terms if term.encode() in data]})
    return details


def run(root, tools, account, fixture, user_command):
    from ansible.parsing.vault import VaultLib, VaultSecret

    runtime = root / "runtimes" / fixture["runtime_id"]
    executable = tools / "rustward"
    report = {"source_revision": fixture["source_revision"], "architecture": platform.machine(),
              "kernel": platform.release(), "runtime_id": runtime.name,
              "provider": fixture["credential_provider"], "physical_tpm": False,
              "ansible_version": fixture["ansible_version"], "directions": []}
    output = root / "evidence/dual.json"
    output.write_text(json.dumps(report))

    def provision(name, password):
        source = Path("/etc/rustward/credentials") / name / "vault.cred"
        source.parent.mkdir(parents=True, exist_ok=True)
        encrypt(account, source, "vault", password)

    with delegation(account) as enter:
        for first, second in (("systemd", "native"), ("native", "systemd")):
            name = f"to-{second}"
            case = root / name
            create_root(case, account)
            config = case / "rustward.toml"
            (case / "tasks").mkdir()
            (case / "schedules").mkdir()
            password = token_hex(32).encode()
            secret = VaultSecret(password)
            vault = case / "vars.vault"
            vault.write_bytes(VaultLib([("default", secret)]).encrypt(b"fixture", secret))
            task(case, runtime, "ordinary", "dual_probe.py", ["ordinary"])
            for mode in ("file", "pipe"):
                provision(f"dual-{mode}", password)
                task(case, runtime, f"dual-{mode}", "dual_probe.py", [mode, vault],
                     "stdin" if mode == "pipe" else "file")
            provision("dual-hold", password)
            task(case, runtime, "dual-hold", "dual_probe.py", ["pipe", vault, "hold"],
                 "stdin")
            modes = ("ordinary", "dual-file", "dual-pipe")

            def request(action, **args):
                return control(account, executable, name, user_command, action, **args)

            def command_for(owner):
                config.write_text(f"version=2\n[execution]\nsupervisor='{owner}'\n[storage]\n"
                                  "state_database='state/state.db'\nlog_directory='logs'\n")
                command = user_command(account, [executable, "serve", config, name,
                                                 root / "runtimes", root / "hosts", case / "work",
                                                 runtime.name, fixture["preparation_uid"]])
                if owner == "native":
                    command = enter([v for v in command if not str(v).startswith("DBUS_SESSION_BUS_ADDRESS=")])
                return command

            @contextmanager
            def serve(owner, paused=True, interrupt=False, replacement=False):
                command = command_for(owner)
                if replacement:
                    command = ["unshare", "--mount", "--", *command]
                with (case / "daemon.log").open("ab") as log:
                    child = subprocess.Popen(command, stdout=log, stderr=log)
                    try:
                        status = wait_for(lambda: request("service_status", startup=True),
                                          "Supervisor startup deadline")
                        require(status["paused"] == paused, "Unexpected dispatch pause state")
                        yield
                        if interrupt:
                            child.kill()
                            require(child.wait(timeout=10) == -signal.SIGKILL, "Service survived kill")
                            return
                        request("shutdown")
                        require(child.wait(timeout=30) == 0, "Supervisor shutdown failed")
                    except Exception:
                        report["failed_supervisor"] = owner
                        report["failure_evidence"] = failure_evidence(case)
                        output.write_text(json.dumps(report, indent=2))
                        raise
                    finally:
                        if child.poll() is None:
                            child.kill()
                            child.wait(timeout=10)

            def submit(task_id):
                args = dict(key=request("issue_key")["key"], task_id=task_id, inputs={})
                return request("submit", **args)["run_id"], args

            def completed(identity):
                def result():
                    status = request("status", run_id=identity)
                    return status["result"] if status["phase"] == "Completed" else None
                return wait_for(result, f"Run completion deadline for {identity}", 105)

            def history(schedule):
                return request("schedule_history", schedule_id=schedule)

            with serve(first, interrupt=True):
                prior, _ = submit("ordinary")
                request("resume")
                require(completed(prior) == "Success", "First supervisor did not complete a run")
                interrupted, retry = submit("dual-hold")
                marker = case / "work" / interrupted / "checked"
                wait_for(lambda: marker.is_file() and marker.read_text() == "pipe"
                         and request("status", run_id=interrupted)["phase"] == "Running",
                         "Pipe delivery did not reach the running workload")
                request("pause")
                manual = [submit(task_id) for task_id in modes]
            refusal = rejected_switch(case, command_for(second), first)
            if first == "native":
                with serve(first, interrupt=True, replacement=True):
                    wait_for(lambda: request("status", run_id=interrupted)["phase"] == "CleaningUp",
                             "Replacement namespace missed interrupted work")
                    group, = rows(case, "SELECT control_group FROM launches WHERE cleanup_confirmed=0")
                    events = CGROUP / group[0].lstrip("/") / "cgroup.events"
                    require("populated 1" in events.read_text(), "Replacement stopped the original group")
                    require(len(launches(case)) == 2, "Replacement started queued work")
                    report["replacement_namespace_blocked"] = True
            with serve(first):
                require(completed(interrupted) == "Interruption", "Wrong recovery result")
                reviewed, = request("reviews")
                require(reviewed["run_id"] == interrupted, "Unexpected run needs review")
                request("resume")
                wait_for(lambda: request("service_status")["dispatch_block"] == "ReviewRequired",
                         "Interrupted run did not block dispatch")
                request("pause")
                request("acknowledge", acknowledgement_id=token_hex(32), review=reviewed,
                        note="The synthetic workload stopped. It had no external effects.")
                require(request("submit", **retry)["run_id"] == interrupted, "Interrupted run replayed")
                previous = launches(case)
                require([r[:3] for r in previous] == [(prior, first, 1), (interrupted, first, 1)],
                        "Original supervisor did not confirm cleanup")
                for schedule in (*modes, "paused"):
                    target = "ordinary" if schedule == "paused" else schedule
                    cron = "0 1 * * *" if schedule == "paused" else "* * * * *"
                    (case / "schedules" / f"{schedule}.toml").write_text(
                        f"task='{target}'\ncron='{cron}'\n")
                request("reload")
                request("schedule_pause", schedule_id="paused")
                wait_for(lambda: history("ordinary")["occurrences"],
                         "No scheduled admission before switch", 125)
                request("schedule_pause")
                events = {mode: history(mode)["occurrences"][0] for mode in modes}
                require(all(event["decision"] == "admitted" for event in events.values())
                        and len({event["due_ms"] for event in events.values()}) == 1,
                        "Schedules did not admit all modes together")
                before = snapshots(case)
                require(launches(case) == previous, "Dispatch occurred before switch")
                require({v[1] for v in before[2:]} == {v[0] for v in manual}
                        | {event["run_id"] for event in events.values()}, "Unexpected queued runs")
            with serve(second):
                require(snapshots(case) == before, "Supervisor change altered queued definitions")
                require(history("paused")["paused"], "Schedule pause state changed")
                for mode in modes:
                    state = history(mode)
                    require(state["global_paused"] and not state["paused"]
                            and state["occurrences"][0] == events[mode],
                            "Supervisor change altered schedule state")
                for identity, args in manual:
                    require(request("submit", **args)["run_id"] == identity, "Duplicate admission")
                request("resume")
                for _, identity, task_id, *_ in before[2:]:
                    require(completed(identity) == "Success", f"{task_id} failed after switch")
                    work = case / "work" / identity
                    require((work / "checked").read_text() == task_id.removeprefix("dual-"),
                            "Unexpected credential mode")
                    if task_id == "dual-file":
                        require(not Path((work / "path").read_text()).exists(),
                                "Credential file survived completion")
                dispatched = launches(case)
                require(dispatched[:2] == previous
                        and [r[0] for r in dispatched] == [r[1] for r in before]
                        and all(r[1:3] == (second, 1) for r in dispatched[2:])
                        and [r[3] for r in dispatched] == sorted(r[3] for r in dispatched),
                        "Dispatch order, owner or cleanup evidence changed")
                require(snapshots(case) == before, "Duplicate start or changed snapshot")
                require(scan([case], password)["status"] == "passed", "Credential marker found")

                def launch(directory, value):
                    provision("dual-ssh", value)
                    task(case, runtime, "dual-ssh", "pipe_ssh.py", [directory], "stdin")
                    request("reload")
                    identity, args = submit("dual-ssh")
                    result = completed(identity)
                    require(request("submit", **args)["run_id"] == identity, "SSH request replayed")
                    logs = case / "logs" / identity
                    data = (logs / "stdout.log").read_bytes() + (logs / "stderr.log").read_bytes()
                    return case / "work" / identity, data, result == "Success"

                checks = pipe_case.exercise(case / "ssh", launch, [case])
            with serve(first, paused=False):
                require(snapshots(case)[:len(before)] == before, "Completed history changed")
                require(launches(case)[:len(before)] == dispatched, "Completed owner changed")
                require(completed(prior) == "Success" and completed(interrupted) == "Interruption",
                        "Supervisor change altered a previous result")
            claim = provider_case.interrupt(account, serve, first, request, completed, provision, case)
            report["directions"].append({"from": first, "to": second, "ssh": checks, "claim": claim,
                                         "dispatches": dispatched, "scheduled": events,
                                         "refusal": refusal, "interrupted": interrupted,
                                         "completed_before_switch": prior, "resumed_on_return": True})
            output.write_text(json.dumps(report, indent=2))
    report["status"] = "passed"
    output.write_text(json.dumps(report, indent=2))
