"""Run A03 with ephemeral credentials on the isolated controller host."""
import json
import os
from pathlib import Path
import pwd
import sys
import time

from credential_case import reject_remote_credentials
from fixtures.ssh_policy import CREDENTIALS, ALIAS, USER, options
from inside import checked, invoke, user_command, wait_manager, stop_fixture_units
from prepare import prepare
from ssh_credentials import client_key, export_status, provision_vault, encrypt

ROOT = Path("/opt/rustward-ssh-acceptance")
TOOLS = Path("/opt/rustward-acceptance-tools")


def pin(value, directory=None):
    directory = CREDENTIALS if directory is None else directory
    fields = value["host_key"].split()
    if len(fields) != 2 or fields[0] != "ssh-ed25519":
        raise ValueError("invalid fixture host public key")
    (directory / "known_hosts").write_text(f"{ALIAS} {' '.join(fields)}\n")
    (directory / "known_hosts").chmod(0o644)
    (directory / "connection.json").write_text(json.dumps({"address": value["address"], "port": 2222}))
    (directory / "connection.json").chmod(0o644)


def probe(account, runtime, evidence, mode="success"):
    directory = CREDENTIALS if mode == "success" else CREDENTIALS / ("stopping" if mode in ("queued", "cancel", "timeout") else "remaining")
    connection = json.loads((directory / "connection.json").read_text())
    def command(known):
        return user_command(account, [runtime / "bin/ssh", *options(known),
                            "-i", CREDENTIALS / "client_key", "-p", "2222",
                            f"{USER}@{connection['address']}", "true"])
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        result = invoke(command(directory / "known_hosts"), timeout=10, capture=True)
        if result.returncode == 0:
            break
        time.sleep(0.2)
    else:
        raise RuntimeError("pinned SSH target did not become ready")
    wrong = invoke(command(directory / "wrong_known_hosts"), timeout=15, capture=True)
    rejected = wrong.returncode != 0 and "Host key verification failed" in wrong.stderr
    (evidence / "host-key-check.json").write_text(json.dumps({"status": "passed" if rejected else "failed",
        "wrong_key_rejected": rejected, "correct_key_accepted": True,
        "returncode": wrong.returncode}) + "\n")
    if not rejected:
        raise RuntimeError("wrong host key was not rejected")


def check_commands(account, runtime, evidence, mode="success"):
    result = invoke(user_command(account, [runtime / "bin/python3", "-I", "-B",
                    runtime / "ssh_commands.py", evidence / "ssh-commands", mode],
                    {"ANSIBLE_HOME": str(evidence / "ansible-home")}), timeout=30, capture=True)
    if result.returncode:
        raise RuntimeError(f"Ansible SSH command check failed: {result.stderr.strip()}")
    report = json.loads(result.stdout)
    if report.get("status") != "passed":
        raise RuntimeError("Ansible SSH command check did not pass")
    (evidence / "ssh-command-check.json").write_text(json.dumps(report, indent=2) + "\n")


def run(revision):
    account = pwd.getpwnam("rustward")
    fixture = prepare(ROOT, TOOLS, "rustward", revision, remote=True)
    evidence = ROOT / "evidence"
    status = {"status": "failed"}
    try:
        checked(["/usr/bin/systemctl", "start", f"user@{account.pw_uid}.service"])
        checked(user_command(account, ["/usr/bin/systemctl", "--user", "start", "dbus.socket"]))
        wait_manager(account, TOOLS, evidence)
        runtime = ROOT / "runtimes" / fixture["runtime_id"]
        probe(account, runtime, evidence)
        check_commands(account, runtime, evidence)
        provision_vault(account)
        probe_key = CREDENTIALS / "client_key"
        for task in [*(ROOT / "configuration/tasks").glob("remote-*.toml"), Path("runtime-selection.toml")]:
            if task.stem != "remote-playbook":
                directory = Path("/etc/rustward/credentials") / task.stem
                directory.mkdir(mode=0o755, parents=True)
                encrypt(account, directory / "fixture-ssh.cred", "fixture-ssh", probe_key.read_bytes())
        os.chown(probe_key, 0, 0)
        try:
            checked(user_command(account, [TOOLS / "acceptance", "run-ssh", ROOT]), timeout=240)
            reject_remote_credentials(ROOT, TOOLS, account, fixture, user_command)
        finally:
            os.chown(probe_key, account.pw_uid, account.pw_gid)
        status["status"] = "passed"
    finally:
        (evidence / "ssh-host-runner.json").write_text(json.dumps(status) + "\n")
        try:
            stop_fixture_units(ROOT, account)
        finally:
            checked(["/usr/bin/systemctl", "stop", f"user@{account.pw_uid}.service"])


def run_failure(kind):
    if kind not in ("task", "unreachable"):
        raise ValueError("unknown failure case")
    case = "A04-task-failure" if kind == "task" else "A04-unreachable"
    account = pwd.getpwnam("rustward")
    evidence = ROOT / "evidence"
    readiness = evidence / f"{case}-manager"
    readiness.mkdir()
    status = {"status": "failed", "case": case}
    try:
        checked(["/usr/bin/systemctl", "start", f"user@{account.pw_uid}.service"])
        checked(user_command(account, ["/usr/bin/systemctl", "--user", "start", "dbus.socket"]))
        wait_manager(account, TOOLS, readiness)
        checked(user_command(account, [TOOLS / "acceptance", "run-failure", ROOT, kind]), timeout=180)
        status["status"] = "passed"
    finally:
        try:
            try:
                stop_fixture_units(ROOT, account)
            finally:
                checked(["/usr/bin/systemctl", "stop", f"user@{account.pw_uid}.service"])
        except BaseException:
            status["status"] = "failed"
            raise
        finally:
            with (evidence / f"{case}-host.json").open("x") as output:
                json.dump(status, output)


def complete_failures():
    evidence = ROOT / "evidence"
    for case in ("A04-task-failure", "A04-unreachable"):
        for suffix in ("", "-host"):
            report = json.loads((evidence / f"{case}{suffix}.json").read_text())
            if report.get("status") != "passed":
                raise RuntimeError(f"failure case has no pass evidence: {case}{suffix}")
    with (evidence / "A04.json").open("x") as output:
        json.dump({"status": "passed", "case": "A04", "subcases": ["A04-task-failure", "A04-unreachable"]}, output)


def main():
    operation = sys.argv[1]
    if os.geteuid() != 0:
        raise PermissionError("SSH fixture setup requires root")
    if operation == "client-key":
        account = pwd.getpwnam("rustward")
        print(json.dumps(client_key(account.pw_uid, account.pw_gid)))
    elif operation in ("pin-stopping", "pin-remaining"):
        directory = CREDENTIALS / ("stopping" if operation == "pin-stopping" else "remaining")
        directory.mkdir(mode=0o755)
        pin(json.load(sys.stdin), directory)
        (directory / "wrong_known_hosts").write_bytes((CREDENTIALS / "wrong_known_hosts").read_bytes())
    elif operation == "pin":
        pin(json.load(sys.stdin))
    elif operation == "run":
        run(sys.argv[2])
    elif operation == "failure":
        run_failure(sys.argv[2])
    elif operation == "complete-failures":
        complete_failures()
    elif operation == "stopping":
        from stop_inside import run as run_stop
        run_stop(sys.argv[2], sys.argv[3])
    elif operation == "complete-stopping":
        from stop_inside import complete
        complete()
    elif operation == "scenario":
        from scenario_inside import run as run_scenario
        run_scenario(sys.argv[2], sys.argv[3])
    elif operation == "scenario-report":
        from remaining_runner import CASES
        case = sys.argv[2]
        print((Path(CASES[case]["root"]) / "evidence" / f"{case}.json").read_text())
    elif operation == "scan":
        from stop_inside import confirm_stopped
        confirm_stopped()
        from scenario_inside import confirm_stopped as confirm_scenarios
        confirm_scenarios()
        from remaining_runner import CASES
        from stopping_runner import ROOTS
        storage_root = Path(CASES["A10"]["root"])
        if storage_root.exists():
            from storage_evidence import export
            export(storage_root)
        report = export_status([Path("/opt/rustward-acceptance"), ROOT, *map(Path, ROOTS.values()), *[Path(value["root"]) for value in CASES.values()]])
        print(json.dumps(report))
        return 0 if report["status"] == "passed" else 1
    else:
        raise ValueError("unknown SSH fixture operation")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
