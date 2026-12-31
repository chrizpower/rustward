"""Check run-scoped credential delivery through the daemon and restored state."""
from contextlib import ExitStack
import json
from pathlib import Path
from secrets import token_hex
import subprocess
import time

import dual
from pilot_alerts import stop
from prepare import create_root
from service_case import control, require, wait_for
from ssh_credentials import encrypt, scan


def check_running_events(log, failed, pending, cancelled, denied):
    records = [json.loads(line) for line in log.read_text().splitlines() if line.startswith('{"timestamp_ms":')]
    for identity in (failed, pending, cancelled, *denied):
        events = {record["event"] for record in records if record.get("run_id") == identity}
        require("dispatch_committed" in events, f"Missing dispatch event for {identity}")
        if identity in denied:
            require("credential_access_denied" in events, "Missing credential denial event")
        if identity == cancelled:
            require("run_observed_running" in events, "Missing Running event for active program")
        else:
            require("run_observed_running" not in events, f"Running event before program start for {identity}")


def run(root, tools, account, fixture, user_command):
    from ansible.parsing.vault import VaultLib, VaultSecret

    case = root / "credential-case"
    create_root(case, account)
    runtime = root / "runtimes" / fixture["runtime_id"]
    config = case / "rustward.toml"
    supervisor = fixture["supervisor"]
    service_settings = f"version=2\n[execution]\nsupervisor='{supervisor}'\n[storage]\n"
    settings = service_settings + "state_directory='state'\n"
    config.write_text(settings)
    (case / "tasks").mkdir()
    (case / "schedules").mkdir()
    vault_file = case / "fixture.vault"
    policy = Path("/etc/rustward/credentials/credential-probe")
    policy.mkdir(parents=True)
    name = "fixture-password"
    source = policy / f"{name}.cred"
    executable = tools / "rustward"
    service = "credential-case"
    markers = []

    def rotate():
        password = token_hex(32).encode()
        markers.append(password)
        encrypt(account, source, name, password)
        return password

    def seal(password):
        secret = VaultSecret(password)
        vault_file.write_bytes(VaultLib([("default", secret)]).encrypt(b"fixture", secret))

    def task(mode="read", timeout=60, reference=name):
        (case / "tasks/credential-probe.toml").write_text(
            f"label='Vault probe'\nexecutable='{runtime}/bin/python3'\nworking_directory='{runtime}'\n"
            f"credential.name='{reference}'\ncredential.delivery='file'\ninputs=[]\ntimeout_seconds={timeout}\ncleanup_grace_seconds=2\n"
            f"arguments=[{{literal='-I'}},{{literal='-B'}},{{literal='credential.py'}},"
            f"{{literal='{vault_file}'}},{{literal='{mode}'}}]\n")

    def request(command, **fields):
        return control(account, executable, service, user_command, command, **fields)

    def admit(task_id="credential-probe"):
        return request("submit", key=request("issue_key")["key"], task_id=task_id, inputs={})["run_id"]

    def completed(identity, expected):
        try:
            status = wait_for(lambda: (s if (s := request("status", run_id=identity))["phase"] == "Completed"
                                      else None), "Credential run completion deadline", timeout=50)
        except RuntimeError:
            status = request("status", run_id=identity)
        if status != {"phase": "Completed", "result": expected}:
            journal = subprocess.run(["journalctl", "-b", "--no-pager", "-o", "cat",
                                      "--grep", "(?i)credential|varlink|polkit", "-n", "30"],
                                     capture_output=True, timeout=10)
            if not any(marker in journal.stdout for marker in markers):
                (root / "evidence/credential-failure.log").write_bytes(journal.stdout)
            raise RuntimeError(f"Unexpected credential result {status}, service {request('service_status')}; see credential-failure.log")
        work = case / "work" / identity
        report = work / "credential-path"
        if report.exists():
            require(not Path(report.read_text()).exists(), "Credential file survived completed run")
        for review in request("reviews"):
            request("acknowledge", acknowledgement_id=token_hex(32), review=review,
                    note="Synthetic local credential probe stopped.")
        return work

    def state(*args):
        subprocess.run(user_command(account, [executable, "state", *args]),
                       check=True, timeout=30, stdout=subprocess.DEVNULL)

    with ExitStack() as stack:
        log = stack.enter_context((case / "service.log").open("w"))
        enter = stack.enter_context(dual.delegation(account, "credentials")) if supervisor == "native" else None

        def start():
            args = user_command(account, [executable, "serve", config, service,
                root / "runtimes", root / "hosts", case / "work", fixture["runtime_id"],
                fixture["preparation_uid"]])
            process = subprocess.Popen(enter(args) if enter else args, stdout=log, stderr=log)
            stack.callback(stop, process)
            wait_for(lambda: request("service_status", startup=True), "Credential daemon startup deadline")
            return process

        task()
        seal(rotate())
        process = start()
        queued = admit()
        seal(rotate())
        request("resume")
        completed(queued, "Success")
        shared = policy.parent / ".shared" / source.name
        shared.parent.mkdir(exist_ok=True)
        definition = (case / "tasks/credential-probe.toml").read_text()
        for delivery in ("file", "stdin"):
            probe = definition.replace("delivery='file'", f"delivery='{delivery}'")
            if delivery == "stdin":
                probe = probe.replace("literal='read'", "literal='stdin'")
            (case / f"tasks/shared-{delivery}.toml").write_text(probe + "credential.scope='shared'\n")
        config.write_text(settings + f"[credentials.{name}]\ntasks=['shared-file','shared-stdin']\n")
        encrypt(account, shared, name, markers[-1])
        request("pause")
        request("reload")
        readers = [admit("shared-file"), admit("shared-stdin")]
        markers.append(token_hex(32).encode())
        encrypt(account, shared, name, markers[-1])
        seal(markers[-1])
        request("resume")
        for reader in readers:
            completed(reader, "Success")
        request("pause")
        denied = admit("shared-file")
        config.write_text(settings + f"[credentials.{name}]\ntasks=['shared-stdin']\n")
        request("reload")
        request("resume")
        require(not completed(denied, "Failure").exists(), "Revoked shared run entered preparation")
        later = admit("shared-stdin")
        completed(later, "Success")
        revisions = dual.rows(case, "SELECT task_revision,config_revision FROM runs WHERE task_id='shared-stdin'")
        require(len(revisions) == 2 and revisions[0] == revisions[1],
                "Rotation or an access list edit changed a revision")
        (case / "tasks/shared-stdin.toml").unlink()
        config.write_text(settings)
        request("reload")
        source.unlink()
        require(not (completed(admit(), "Failure") / "started").exists(), "Revoked credential started task")
        rotate()
        require((completed(admit(), "Failure") / "started").exists(), "Wrong password did not reach Vault")
        encrypt(account, source, "different-name", markers[-1])
        failed = admit()
        require(not (completed(failed, "Failure") / "started").exists(), "Wrong credential name started task")
        seal(rotate())

        task("hold", 8)
        request("reload")
        timed = admit()
        completed(timed, "Timeout")
        require((case / "work" / timed / "credential-path").exists(), "Timeout missed active workload")
        task("hold")
        request("reload")
        for action in ("cancel", "restart"):
            active = admit()
            report = case / "work" / active / "credential-path"
            wait_for(report.is_file, "Credential probe did not start")
            wait_for(lambda: request("status", run_id=active)["phase"] == "Running",
                     "Credential probe did not reach Running")
            require(Path(report.read_text()).is_file(), "Active run lacks credential file")
            if action == "cancel":
                cancelled = active
                request("cancel", run_id=active)
                completed(active, "Cancellation")
            else:
                process.kill()
                process.wait(timeout=10)
                process = start()
                completed(active, "Interruption")
        # Hold socket-activated decryption until the controller loses its launch state.
        task()
        request("reload")
        override = Path("/run/systemd/system/systemd-creds@.service.d/rustward-probe.conf")
        override.parent.mkdir(parents=True, exist_ok=True)
        with override.open("x") as file:
            file.write("[Service]\nExecStartPre=/usr/bin/sleep 25\n")
        try:
            subprocess.run(["systemctl", "daemon-reload"], check=True, timeout=15)
            pending = admit()
            request("resume")
            credential = (Path("/run/rustward/credentials") / pending / name if enter else
                          Path(f"/run/user/{account.pw_uid}/rustward-credentials-{pending}/{name}"))
            wait_for(credential.is_file, "Credential setup synchronization deadline")
            until = time.monotonic() + 1
            while True:
                status = request("status", run_id=pending)
                require(credential.stat().st_size == 0, "Credential already delivered")
                require(status["phase"] == "Launching", f"Unexpected phase during credential setup {status}")
                if time.monotonic() >= until:
                    break
                time.sleep(0.1)
            process.kill()
            process.wait(timeout=10)
            process = start()
            work = completed(pending, "Interruption")
            require(not (work / "started").exists(), "Workload started after controller loss")
            require(not credential.parent.exists(), "Partial credential directory survived restart")
        finally:
            override.unlink()
            subprocess.run(["systemctl", "daemon-reload"], check=True, timeout=15)

        task()
        config.write_text(settings + f"[credentials.{name}]\ntasks=['shared-file']\n")
        request("reload")
        request("pause")
        queued = admit()
        shared_queued = admit("shared-file")
        task(reference="revoked")
        request("reload")
        revoked_source = policy / "revoked.cred"
        encrypt(account, revoked_source, "revoked", markers[-1])
        revoked = admit()
        request("shutdown")
        require(process.wait(timeout=30) == 0, "Credential daemon shutdown failed")
        backup = case / "evidence/backup"
        restored = case / "evidence/restored"
        state("backup", config, backup)
        state("restore", backup, restored)
        state("decide", restored, queued, "keep", "Synthetic credential probe is safe to run.")
        state("decide", restored, shared_queued, "keep", "Check shared access after restore.")
        state("decide", restored, revoked, "keep", "Check revoked credential after restore.")
        revoked_source.unlink()
        state("release", restored)
        config.write_text(service_settings + f"state_directory='{restored}'\n")
        (case / "tasks/shared-file.toml").write_text(definition)
        seal(rotate())
        encrypt(account, shared, name, markers[-1])
        process = start()
        request("resume")
        completed(queued, "Success")
        require(not completed(shared_queued, "Failure").exists(), "Revoked shared run entered preparation")
        require(not (completed(revoked, "Failure") / "started").exists(), "The program started after credential revocation on restore")
        request("shutdown")
        require(process.wait(timeout=30) == 0, "Restored credential daemon shutdown failed")
        shared.unlink()
    check_running_events(case / "service.log", failed, pending, cancelled, (denied, shared_queued))
    require(all(row[1] == supervisor for row in dual.launches(case)), "Unexpected credential supervisor")
    for marker in markers:
        require(scan([case], marker)["status"] == "passed", "Synthetic password found in retained evidence")
    (root / "evidence/credentials.json").write_text(json.dumps({
        "status": "passed", "provider": fixture["credential_provider"], "physical_tpm": False,
        "supervisor": supervisor, "shared_rotation": readers, "shared_after_rotation": later,
        "denied_after_reload": denied, "denied_after_restore": shared_queued,
    }) + "\n")


def reject_remote_credentials(root, tools, account, fixture, user_command):
    from fixtures.common import TEXT
    from fixtures.ssh_policy import CREDENTIALS
    from prepare import configuration

    case = root / "credential-failures"
    create_root(case, account)
    configuration(case, root / "runtimes" / fixture["runtime_id"], remote=True)
    executable = tools / "rustward"
    service = "vaulted-failures"
    config = case / "configuration/rustward.toml"
    known_hosts = CREDENTIALS / "known_hosts"
    original_hosts = known_hosts.read_bytes()
    source = Path("/etc/rustward/credentials/remote-playbook/fixture-vault.cred")
    original_source = source.read_bytes()

    def request(command, **fields):
        return control(account, executable, service, user_command, command, **fields)

    with (case / "service.log").open("w") as log:
        child = subprocess.Popen(user_command(account, [executable, "serve", config, service,
            root / "runtimes", root / "hosts", case / "work", fixture["runtime_id"],
            fixture["preparation_uid"]]), stdout=log, stderr=log)
        try:
            wait_for(lambda: request("service_status", startup=True), "SSH failure test startup deadline")
            request("resume")
            for expected in (b"host key verification failed", b"decrypt"):
                if expected.startswith(b"host"):
                    known_hosts.write_bytes((CREDENTIALS / "wrong_known_hosts").read_bytes())
                else:
                    known_hosts.write_bytes(original_hosts)
                    encrypt(account, source, "fixture-vault", token_hex(32).encode())
                identity = request("submit", key=request("issue_key")["key"], task_id="remote-playbook",
                                   inputs={"text": TEXT, "count": 7, "enabled": True})["run_id"]
                wait_for(lambda: request("status", run_id=identity)["phase"] == "Completed",
                         "SSH failure test completion deadline")
                require(request("status", run_id=identity)["result"] == "Failure", "Expected playbook failure")
                output_directory = case / "state/output" / identity
                output = (output_directory / "stdout.log").read_bytes() + (output_directory / "stderr.log").read_bytes()
                require(expected in output.lower(), "Playbook failed for an unexpected reason")
                directory = Path(f"/run/user/{account.pw_uid}/rustward-credentials-{identity}")
                require(not directory.exists(), "Failed playbook retained a credential directory")
            request("shutdown")
            require(child.wait(timeout=30) == 0, "SSH failure test shutdown failed")
        finally:
            stop(child)
            known_hosts.write_bytes(original_hosts)
            source.write_bytes(original_source)
