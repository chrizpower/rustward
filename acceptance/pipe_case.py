"""Exercise the prepared pipe workload in a disposable guest after the SSH cases."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import pwd
from secrets import token_hex
import signal
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).parent))
from fixtures.ssh_policy import ALIAS, USER
from service_case import require, wait_for
from ssh_credentials import scan

HOST_KEY = Path("/run/nspawn-target/state/host_key")


def fingerprint(public):
    binary = base64.b64decode(public.split()[1], validate=True)
    return b"SHA256:" + base64.b64encode(hashlib.sha256(binary).digest()).rstrip(b"=")


def verify(mode, output, success, server_log, public):
    accepted = [line for line in server_log.splitlines() if b"Accepted publickey" in line]
    confirmed = b"PIPE_REMOTE_CONFIRMED" in output
    if mode == "wrong-pin":
        rejected = (b"Host key verification failed" in output or
                    b"REMOTE HOST IDENTIFICATION HAS CHANGED" in output)
        require(not success and rejected and not confirmed and not accepted,
                "Wrong host pin did not prevent authentication")
    else:
        require(success and confirmed, "Remote account check failed")
        require(accepted and all(fingerprint(public) in line.split() for line in accepted),
                "SSH server did not confirm the expected key")


def run(case, mode, launch, roots):
    from ansible.parsing.vault import VaultLib, VaultSecret
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

    case.mkdir(mode=0o755)
    key = Ed25519PrivateKey.generate()
    private = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.OpenSSH,
                                serialization.NoEncryption())
    public = key.public_key().public_bytes(serialization.Encoding.OpenSSH,
                                           serialization.PublicFormat.OpenSSH)
    password = token_hex(32).encode()
    secret = VaultSecret(password)
    vault = VaultLib([("default", secret)])
    variables = json.dumps({"ansible_ssh_private_key": private.decode()}).encode()
    (case / "vars.vault").write_bytes(vault.encrypt(variables, secret))
    (case / "authorized_keys").write_bytes(public + b"\n")
    pin = b" ".join(HOST_KEY.with_suffix(".pub").read_bytes().split()[:2])
    if mode == "wrong-pin":
        pin = public
    (case / "known_hosts").write_bytes(ALIAS.encode() + b" " + pin + b"\n")
    (case / "hosts").write_text(
        f"fixture ansible_host=127.0.0.5 ansible_port=2248 ansible_user={USER} ansible_ssh_use_tty=False\n")
    config = case / "sshd_config"
    config.write_text(f"""ListenAddress 127.0.0.5
Port 2248
HostKey {HOST_KEY}
PidFile {case}/pid
AuthorizedKeysFile {case}/authorized_keys
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
AllowUsers {USER}
DisableForwarding yes
PermitTTY no
LogLevel VERBOSE
""")
    server = subprocess.Popen(["/usr/sbin/sshd", "-D", "-e", "-f", config],
                              stderr=subprocess.PIPE, stdout=subprocess.DEVNULL)
    try:
        wait_for(lambda: (case / "pid").exists(), "SSH target did not start", 5)
        work, output, success = launch(case, password)
    finally:
        server.terminate()
        try:
            log = server.communicate(timeout=5)[1]
        except subprocess.TimeoutExpired:
            server.kill()
            server.communicate(timeout=5)
            raise
    for marker in (password, private.splitlines()[2], private.splitlines()[-3]):
        require(marker not in output and marker not in log, "Credential found in process output")
        report = scan(roots, marker)
        require(report["status"] == "passed", "Credential scan failed")
    start = json.loads((work / "agent-start.json").read_text())
    stop = json.loads((work / "agent-stop.json").read_text())
    require(start["empty"] and stop["reaped"] and stop["pid"] == start["pid"]
            and not (work / "agent.sock").exists(), "SSH agent cleanup failed")
    verify(mode, output, success, log, public)
    return {"mode": mode, "agent_empty": True, "agent_stopped": True,
            "accepted_fingerprint": fingerprint(public).decode() if success else None,
            "checked_files": report["checked_files"], "status": "passed"}


def exercise(root, launch, additional_roots=()):
    root.mkdir(mode=0o755)
    return [run(root / mode, mode, launch, [root, *additional_roots])
            for mode in ("wrong-pin", "correct-pin")]


def standalone(runtime):
    account = pwd.getpwnam("rustward")
    require(account.pw_uid != 0, "Expected a non-root workload account")

    def launch(case, password):
        work = case / "work"
        work.mkdir(mode=0o700)
        os.chown(work, account.pw_uid, account.pw_gid)
        command = ["/usr/bin/setpriv", f"--reuid={account.pw_uid}", f"--regid={account.pw_gid}",
                   "--clear-groups", "--bounding-set=-all", "--inh-caps=-all",
                   "--ambient-caps=-all", "--no-new-privs", runtime / "bin/python3", "-I", "-B",
                   runtime / "pipe_ssh.py", case]
        env = {"RUSTWARD_WORK_DIRECTORY": str(work), "HOME": str(work), "TMPDIR": str(work),
               "PATH": str(runtime / "bin"), "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "TZ": "UTC"}
        task = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, cwd=runtime, env=env, start_new_session=True)
        try:
            output = task.communicate(password, timeout=60)[0]
        except subprocess.TimeoutExpired:
            os.killpg(task.pid, signal.SIGKILL)
            task.wait()
            raise RuntimeError("Pipe workload timed out") from None
        return work, output, task.returncode == 0

    return launch


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", type=Path, required=True)
    args = parser.parse_args()
    require(HOST_KEY.is_file() and Path("/opt/rustward-test/source-revision").is_file(),
            "Use a disposable guest after the nspawn SSH checks")
    os.umask(0o022)
    result = exercise(Path("/run/rustward-pipe-case"), standalone(args.runtime.resolve(strict=True)))
    print(json.dumps({"scope": "standalone prepared workload", "cases": result}))
