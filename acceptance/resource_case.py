"""Check overlapping service workloads in a disposable Linux guest."""
from contextlib import nullcontext
import json
import os
from pathlib import Path
import platform
import select
import subprocess
import time

import dual
from prepare import create_root
from service_case import control, require, wait_for

MEMORY = 96 * 1024 * 1024
HIGH = 32 * 1024 * 1024
TASKS = 12
ROLES = ("guard", "pressure")


def counter(group, filename, key):
    fields = dict(line.split() for line in (group / filename).read_text().splitlines())
    return int(fields[key])


def check_limits(group):
    maximum = int((group / "memory.max").read_text())
    tasks = int((group / "pids.max").read_text())
    quota, period = map(int, (group / "cpu.max").read_text().split())
    require(maximum == MEMORY and tasks == TASKS and quota * 2 == period and quota > 0,
            "The run did not keep the configured limits")
    return {"memory_max": maximum, "pids_max": tasks, "cpu": [quota, period]}


def check_pressure(group):
    counters = {"throttled": counter(group, "cpu.stat", "nr_throttled"),
                "pids_rejected": counter(group, "pids.events", "max"),
                "memory_high": counter(group, "memory.events", "high")}
    require(all(value > 0 for value in counters.values()), "Missing kernel resource pressure evidence")
    require(counter(group, "memory.events", "oom_kill") == 0, "Unexpected memory kill")
    return counters


def member(group, identity):
    for value in (group / "cgroup.procs").read_text().split():
        proc = Path("/proc") / value
        fields = (proc / "status").read_text().splitlines()
        ids = next(line.split()[1:] for line in fields if line.startswith("NSpid:"))
        if len(ids) > 1 and int(ids[-1]) == identity["pid"]:
            start = (proc / "stat").read_text().rsplit(")", 1)[1].split()[19]
            require(start == identity["start_time"], "Process start time changed")
            return int(value)
    raise RuntimeError("Run process absent from its recorded cgroup")


def group_for(case, owner, identity):
    selection = dual.rows(case, "SELECT run_id,supervisor,control_group FROM launches")
    recorded, path = {run: (kind, path) for run, kind, path in selection}[identity]
    expected = identity if owner == "native" else f"rustward-run-{identity}.service"
    require(recorded == owner and path and path.startswith("/") and ".." not in Path(path).parts
            and Path(path).name == expected, "Unexpected cgroup identity")
    return dual.CGROUP / path.lstrip("/")


def empty_or_removed(group):
    try:
        return "populated 0" in (group / "cgroup.events").read_text().splitlines()
    except FileNotFoundError:
        return not group.exists()


def check_overlap(case, owner, runs, request, wait, evidence):
    works = {name: case / "work" / identity for name, identity in runs.items()}

    def status(role):
        return request("status", run_id=runs[role])

    def ready(role):
        phase = status(role)["phase"]
        require(phase != "Completed", f"{role} ended before the barrier")
        return phase == "Running" and (works[role] / "ready.json").is_file()

    wait(lambda: all(ready(role) for role in ROLES), "Workloads did not overlap")
    require(request("service_status")["active_runs"] == 2, "Expected two active runs")
    groups = {role: group_for(case, owner, identity) for role, identity in runs.items()}
    require(len(set(groups.values())) == 2, "Two runs share a cgroup")
    identities = {role: json.loads((work / "ready.json").read_text()) for role, work in works.items()}
    uid = int(Path("/run/rustward/workload-id").read_text())
    require({value["uid"] for value in identities.values()} == {uid} and
            len({value["pid_namespace"] for value in identities.values()}) == 2,
            "Shared account or PID namespace separation failed")
    members = {role: member(group, identities[role]) for role, group in groups.items()}
    evidence.update(runs=runs, groups={k: str(v) for k, v in groups.items()},
                    limits={k: check_limits(v) for k, v in groups.items()}, identities=identities)
    pressure = groups["pressure"]
    # Apply reclaim pressure below the hard limit without an out-of-memory kill.
    (pressure / "memory.high").write_text(str(HIGH))
    require(int((pressure / "memory.high").read_text()) == HIGH, "Cannot set memory pressure threshold")
    for role, other in (ROLES, ROLES[::-1]):
        path = works[role] / "peer.json"
        pending = path.with_suffix(".pending")
        with pending.open("x") as output:
            json.dump({"work": str(works[other]), "outside_pid": members[other],
                       "tasks": TASKS,
                       "groups": list(evidence["groups"].values())}, output)
        pending.rename(path)
    child_file = works["guard"] / "child.json"
    pressure_file = works["pressure"] / "pressure.json"
    wait(lambda: all(ready(role) for role in ROLES) and counter(pressure, "memory.events", "high") > 0,
         "Kernel did not report memory pressure")
    (works["pressure"] / "pressure-observed").touch(exist_ok=False)
    wait(lambda: all(ready(role) for role in ROLES) and child_file.exists() and pressure_file.exists(),
         "Resource checks did not finish")
    child = json.loads(child_file.read_text())
    require(child["pid"] == child["session"], "Child did not create a session")
    detached = member(groups["guard"], child)
    descriptor = os.pidfd_open(detached)
    try:
        gone = select.poll()
        gone.register(descriptor, select.POLLIN)
        require(member(groups["guard"], child) == detached and not gone.poll(0),
                "Detached child disappeared before leader exit")
        for role in ROLES:
            require(ready(role) and member(groups[role], identities[role]) == members[role],
                    "Pressure changed the sibling or leader")
            check_limits(groups[role])
        evidence.update(pressure=check_pressure(pressure), memory_high_threshold=HIGH,
                        allocation=json.loads(pressure_file.read_text()), detached=child)
        (works["pressure"] / "release").touch(exist_ok=False)
        wait(lambda: status("pressure")["phase"] == "Completed", "Pressure cleanup stalled")
        require(ready("guard") and not gone.poll(0), "Sibling stopped with the pressure run")
        (works["guard"] / "release").touch(exist_ok=False)
        wait(lambda: status("guard")["phase"] == "Completed", "Detached child cleanup stalled")
        require(gone.poll(0), "Detached child survived completion")
    finally:
        os.close(descriptor)
    logs = case / "logs" / runs["guard"]
    require((logs / "stdout.log").read_bytes() == b"detached-ready\n" and
            b"detached-term\n" in (logs / "stderr.log").read_bytes(), "Detached output lost")
    for role in ROLES:
        require(status(role)["result"] == "Success", f"Unexpected {role} result")
        require((works[role].stat().st_mode & 0o777) == 0o700, "Workload access not revoked")
        require(empty_or_removed(groups[role]), "Run cgroup still populated")
    require([(row[0], row[1], row[2]) for row in dual.launches(case)] ==
            [(runs[role], owner, 1) for role in ROLES], "Missing durable cleanup evidence")
    require(not request("reviews") and request("service_status")["active_runs"] == 0,
            "Resource test left pending work")
    evidence.update(sibling_access_denied=True, detached_output_drained=True,
                    detached_exit_confirmed=True, cleanup_confirmed=True)


def exercise(root, tools, account, fixture, user_command, owner, enter, evidence):
    start = time.monotonic()
    name = f"resources-{owner}"
    case = root / name
    create_root(case, account)
    config = case / "rustward.toml"
    config.write_text(f"version=2\n[execution]\nsupervisor='{owner}'\n[storage]\n"
                      "state_database='state/state.db'\nlog_directory='logs'\n[limits]\nactive_runs=2\n"
                      f"[run_resources]\nmemory_max_bytes={MEMORY}\ntasks_max={TASKS}\ncpu_quota_percent=50\n")
    runtime = root / "runtimes" / fixture["runtime_id"]
    (case / "tasks").mkdir()
    (case / "schedules").mkdir()
    for role in ROLES:
        dual.task(case, runtime, role, "resource_probe.py", [role])
        with (case / "tasks" / f"{role}.toml").open("a") as handle:
            handle.write("cleanup_grace_seconds=2\n")
    exe = tools / "rustward"
    command = user_command(account, [exe, "serve", config, name, root / "runtimes", root / "hosts",
                                     case / "work", runtime.name, fixture["preparation_uid"]])
    if enter:
        command = enter([v for v in command if not str(v).startswith("DBUS_SESSION_BUS_ADDRESS=")])

    def request(action, **kwargs):
        return control(account, exe, name, user_command, action, **kwargs)

    def wait(check, message):
        return wait_for(check, message, start + 39 - time.monotonic())

    runs = {}
    finished = False
    with (case / "daemon.log").open("wb") as log:
        service = subprocess.Popen(command, stdout=log, stderr=log)
        try:
            wait(lambda: request("service_status", startup=True), "Resource service startup failed")
            for role in ROLES:
                runs[role] = request("submit", key=request("issue_key")["key"],
                                     task_id=role, inputs={})["run_id"]
            request("resume")
            check_overlap(case, owner, runs, request, wait, evidence)
            request("shutdown")
            require(service.wait(timeout=5) == 0, "Resource service shutdown failed")
            finished = True
        except Exception:
            evidence["diagnostics"] = dual.failure_evidence(case)
            raise
        finally:
            if service.poll() is None:
                service.kill()
                service.wait(timeout=5)
            if owner == "systemd" and runs and not finished:
                units = [f"rustward-run-{identity}.service" for identity in runs.values()]
                subprocess.run(user_command(account, ["/usr/bin/systemctl", "--user", "stop", *units]),
                               timeout=8, check=False)
    evidence["elapsed_seconds"] = time.monotonic() - start
    require(evidence["elapsed_seconds"] < 45, "Resource exercise exceeded the time budget")
    evidence["status"] = "passed"


def run(root, tools, account, fixture, user_command):
    report = {"source_revision": fixture["source_revision"], "runtime_id": fixture["runtime_id"],
              "architecture": platform.machine(), "kernel": platform.release(), "status": "failed"}
    try:
        for owner in ("systemd", "native"):
            report[owner] = {"status": "failed"}
            context = dual.delegation(account, "resources") if owner == "native" else nullcontext()
            with context as enter:
                exercise(root, tools, account, fixture, user_command, owner, enter, report[owner])
        report["status"] = "passed"
    finally:
        (root / "evidence/resources.json").write_text(json.dumps(report, indent=2) + "\n")
