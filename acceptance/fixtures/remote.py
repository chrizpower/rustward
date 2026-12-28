import ipaddress
import json
import os
import tempfile
from pathlib import Path
import shlex
import sys

sys.path.insert(0, str(Path(__file__).parent))
from common import begin, dependencies, check_privileges, save
from ssh_policy import CREDENTIALS, USER, TARGET, options, credentials


def arguments(runtime, work, values, connection, mode="success"):
    if mode not in ("success", "failure", "unreachable", "queued", "cancel", "timeout", "recovery", "async", "runtime-a", "runtime-b", "flood", "storage"):
        raise ValueError("unknown remote fixture mode")
    address = ipaddress.IPv4Address(connection["address"])
    if not address.is_private or address.is_multicast or address.is_unspecified:
        raise ValueError("fixture target must use a private IPv4 address")
    if connection["port"] != 2222:
        raise ValueError("unexpected fixture SSH port")
    values = dict(values, hold_kind=mode, hold_run_id=work.name, proof_path=TARGET, ansible_connection="ssh",
                  ansible_host=str(address), ansible_port=2222, ansible_user=USER,
                  ansible_python_interpreter="/usr/bin/python3",
                  ansible_ssh_private_key_file=str(CREDENTIALS / "client_key"),
                  ansible_ssh_executable=str(runtime / "bin/ssh"),
                  ansible_sftp_executable=str(runtime / "bin/sftp"),
                  ansible_ssh_transfer_method="sftp", ansible_ssh_args="", ansible_ssh_use_tty=False,
                  ansible_ssh_common_args=shlex.join(options(credentials(mode) / "known_hosts")),
                  ansible_remote_tmp="/home/rustward-target/.ansible-tmp")
    inventory = work / "inventory.ini"
    with inventory.open("x") as output:
        output.write("[fixture]\nssh-target\n")
    playbook = "async.yml" if mode == "async" else ("failure.yml" if mode == "failure" else ("hold.yml" if mode in ("queued", "cancel", "timeout", "recovery", "runtime-a", "storage") else "playbook.yml"))
    if mode == "runtime-b": playbook = "runtime.yml"
    if mode == "flood": playbook = "flood.yml"
    return ["ansible-playbook", "-i", str(inventory), str(runtime / playbook),
            "--extra-vars", json.dumps(values)]


def main():
    runtime = dependencies()
    mode = sys.argv[1] if len(sys.argv) == 5 else "success"
    inputs = sys.argv[2:] if len(sys.argv) == 5 else sys.argv[1:]
    work, values = begin(inputs)
    save(work / "privileges.json", check_privileges())
    connection = json.loads((credentials(mode) / "connection.json").read_text())
    marker = {"success": "A03", "failure": "A04_TASK_FAILURE", "unreachable": "A04_UNREACHABLE", "queued": "A05_QUEUED", "cancel": "A05_CANCEL", "timeout": "A05_TIMEOUT", "recovery": "A06", "async": "A07", "runtime-a": "A08", "runtime-b": "A08", "flood": "A09", "storage": "A10"}[mode]
    if mode in ("runtime-a", "runtime-b"):
        version = (runtime / "selection.txt").read_text().strip()
        save(work / "runtime-version.json", {"version":version})
        print(f"A08_RUNTIME_{version}", flush=True)
    print(f"{marker}_STDOUT", flush=True)
    print(f"{marker}_STDERR", file=sys.stderr, flush=True)
    if mode == "storage":
        from storage_output import start
        start(work)
    args = arguments(runtime, work, values, connection, mode)
    if mode != "success":
        host = json.loads(args[-1])
        host["ansible_ssh_private_key_file"] = os.environ["RUSTWARD_CREDENTIAL_FILE"]
        args[-1] = json.dumps(host)
    if mode == "success":
        password_file = os.environ["RUSTWARD_CREDENTIAL_FILE"]
        with tempfile.TemporaryDirectory(dir="/dev/shm") as private:
            os.environ["ANSIBLE_LOCAL_TEMP"] = private
            os.environ["ANSIBLE_REMOTE_TEMP"] = private
            from ansible.cli.playbook import main as playbook
            key_path = str(Path(private) / "identity")
            inventory = work / "vault-inventory.yml"
            host = json.loads(args[-1])
            host["ansible_ssh_private_key_file"] = key_path
            inventory.write_text(json.dumps({"fixture": {"hosts": {"ssh-target": host}}}))
            args = ["ansible-playbook", "-i", str(inventory), str(runtime / "vaulted.yml")]
            args += ["--vault-password-file", password_file, "--extra-vars",
                     "@" + str(CREDENTIALS / "vars.vault"), "--extra-vars",
                     json.dumps({"fixture_key_path": key_path})]
            playbook(args)
    else:
        from ansible.cli.playbook import main as playbook
        playbook(args)


if __name__ == "__main__":
    main()
