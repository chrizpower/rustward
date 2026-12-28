"""Use the prepared runtime and a fresh SSH agent for one synthetic run."""
from contextlib import contextmanager
import os
from pathlib import Path
import shlex
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).parent))
from common import check_privileges, dependencies, save
from ssh_policy import options


@contextmanager
def empty_agent(runtime, work):
    # Work paths can exceed the Unix socket path limit. Keep the directory
    # descriptor open until the agent has removed its socket.
    directory = os.open(work, os.O_DIRECTORY | os.O_RDONLY)
    socket = Path(f"/proc/{os.getpid()}/fd/{directory}/agent.sock")
    try:
        agent = subprocess.Popen([runtime / "bin/ssh-agent", "-D", "-a", socket, "-t", "60"],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 5
            while not socket.is_socket():
                if agent.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("SSH agent did not start")
                time.sleep(0.01)
            check = subprocess.run([runtime / "bin/ssh-add", "-l"], capture_output=True,
                                   env={"SSH_AUTH_SOCK": str(socket)}, stdin=subprocess.DEVNULL,
                                   timeout=5)
            if check.returncode != 1 or b"no identities" not in check.stdout:
                raise RuntimeError("SSH agent did not start empty")
            save(work / "agent-start.json", {"pid": agent.pid, "empty": True})
            yield str(socket)
        finally:
            agent.terminate()
            try:
                agent.wait(timeout=5)
            except subprocess.TimeoutExpired:
                agent.kill()
                agent.wait()
                raise
            if socket.exists():
                raise RuntimeError("SSH agent left a socket")
            save(work / "agent-stop.json", {"pid": agent.pid, "reaped": True})
    finally:
        os.close(directory)


def arguments(runtime, case, socket):
    flags = options(case / "known_hosts")
    flags[flags.index("IdentityAgent=none")] = f"IdentityAgent={socket}"
    os.environ.update(ANSIBLE_SSH_AGENT=socket, ANSIBLE_SSH_ARGS=shlex.join(flags),
                      ANSIBLE_HOST_KEY_CHECKING="True", SSH_AUTH_SOCK=socket)
    return ["ansible-playbook", "-i", str(case / "hosts"),
            "--vault-password-file", str(runtime / "vault_stdin"),
            "--extra-vars", "@" + str(case / "vars.vault"), str(runtime / "pipe_ssh.yml")]


def main():
    runtime = dependencies()
    work = Path(os.environ["RUSTWARD_WORK_DIRECTORY"])
    check_privileges()
    if {"RUSTWARD_CREDENTIAL_FILE", "SSH_AUTH_SOCK", "SSH_AGENT_PID"} & os.environ.keys():
        raise RuntimeError("Unexpected credential or agent")
    with empty_agent(runtime, work) as socket:
        args = arguments(runtime, Path(sys.argv[1]), socket)
        from ansible.cli.playbook import main as playbook
        playbook(args)


if __name__ == "__main__":
    main()
