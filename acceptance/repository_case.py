"""Exercise dispatch-time Git selection through SSH and the systemd task unit."""
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import pwd
import sqlite3
import subprocess

from pilot_alerts import stop
from prepare import create_root
from service_case import control, require, wait_for


def checked(*command, cwd=None):
    return subprocess.run(command, cwd=cwd, check=True, text=True, capture_output=True,
                          timeout=30).stdout.strip()


def prepare_accounts():
    checked("useradd", "--system", "--no-create-home", "git-preparer")
    checked("useradd", "--create-home", "--shell", "/bin/sh", "--password", "", "git-reader")


def run(root, tools, account, fixture, user_command):
    case = root / "repository-case"
    create_root(case, account)
    repository = root / "task-repositories"
    publisher = pwd.getpwnam("git-preparer")

    def directory(path, mode):
        path.mkdir(mode=mode)
        os.chown(path, publisher.pw_uid, publisher.pw_gid)

    directory(repository, 0o750)
    os.chown(repository,publisher.pw_uid,account.pw_gid)
    for name in ("sources", "credentials", "cache", "checkouts"):
        directory(repository / name, 0o755 if name == "checkouts" else 0o700)
    credentials = repository / "credentials"
    for key in (credentials / "deploy", case / "host-key"):
        checked("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key)
    os.chown(credentials / "deploy", publisher.pw_uid, publisher.pw_gid)
    known = credentials / "pins"
    known.write_text("[127.0.0.1]:2234 " + (case / "host-key.pub").read_text())
    (case / "authorized_keys").write_text("restrict " + (credentials / "deploy.pub").read_text())
    remote = case / "remote"
    remote.mkdir()

    def git(*args):
        return checked("git", "-c", "user.name=fixture", "-c", "user.email=git@example.invalid",
                       *args, cwd=remote)

    git("init", "-b", "main")
    (remote / "playbooks").mkdir()
    tree = remote / "playbooks"
    (tree / "site.yml").write_text("- hosts: localhost\n  gather_facts: false\n  tasks:\n"
                                   "    - ansible.builtin.debug:\n        msg: repository-test\n")
    (tree / "probe.py").write_text(
        "import os,sys,time\nfrom pathlib import Path\n"
        "work=Path(os.environ['RUSTWARD_WORK_DIRECTORY'])\n"
        "content=Path('version').read_text()\n"
        "for action in (lambda:Path('version').write_text('bad'),lambda:Path('new').touch(),"
        "lambda:Path('version').unlink()):\n"
        "    try: action()\n    except PermissionError: pass\n"
        "    else: raise RuntimeError('checkout permits writes')\n"
        f"assert not os.access({str(credentials / 'deploy')!r}, os.R_OK)\n"
        "(work/'observed').write_text(content)\n"
        "if sys.argv[1]=='hold':\n"
        "    while not (work/'release').exists(): time.sleep(.05)\n"
        "assert Path('version').read_text()==content\n"
        "if sys.argv[1]=='play':\n"
        "    sys.path.insert(0,str(Path(sys.executable).parents[1]/'lib/python3/dist-packages'))\n"
        "    from ansible.cli.playbook import main\n"
        "    main(['ansible-playbook','-i','localhost,','-c','local','site.yml'])\n")
    (tree / "version").write_text("A")
    git("add", ".")
    git("commit", "-m", "first")
    ssh = case / "sshd_config"
    ssh.write_text(f"ListenAddress 127.0.0.1\nPort 2234\nHostKey {case}/host-key\n"
                   f"AuthorizedKeysFile {case}/authorized_keys\nAllowUsers git-reader\n"
                   f"ForceCommand /usr/bin/git -c safe.directory={remote}/.git upload-pack {remote}\n"
                   "AuthenticationMethods publickey\nUsePAM no\nDisableForwarding yes\n")
    Path("/run/sshd").mkdir(exist_ok=True)
    policy = (f"url='ssh://git-reader@127.0.0.1:2234/remote'\n"
              "identity='deploy'\nknown_hosts='pins'\n")
    digest = hashlib.sha256(policy.encode()).hexdigest()
    (repository / "sources" / digest).write_text(policy)
    units = Path("/run/systemd/system")
    socket = units / "repository-test.socket"
    template = units / "repository-test@.service"
    socket.write_text(f"[Socket]\nListenStream={repository}/prepare.sock\nAccept=yes\n"
                      f"SocketUser={account.pw_name}\nSocketMode=0600\nRemoveOnStop=yes\n")
    template.write_text(f"[Service]\nUser={publisher.pw_name}\nStandardInput=socket\nStandardOutput=journal\nStandardError=journal\n"
                        f"ExecStart={tools}/rustward repository-prepare {repository} {account.pw_uid}\n")
    runtime = root / "runtimes" / fixture["runtime_id"]
    config = case / "rustward.toml"
    config.write_text(f"version=2\n[repository_sources]\noperations='{digest}'\n"
                      "[storage]\nstate_database='state/state.db'\nlog_directory='logs'\n"
                      "[limits]\nactive_runs=2\n")
    (case / "tasks").mkdir()
    (case / "schedules").mkdir()
    for task in ("hold", "play", "check-one", "check-two", "check-three"):
        (case / "tasks" / f"{task}.toml").write_text(
            f"label='{task}'\nexecutable='{runtime}/bin/python3'\ninputs=[]\n"
            f"arguments=[{{literal='-I'}},{{literal='-B'}},{{literal='probe.py'}},{{literal='{task}'}}]\n"
            "[repository]\nsource='operations'\nbranch='main'\ndirectory='playbooks'\n")
    exe = tools / "rustward"

    def request(command, **fields):
        return control(account, exe, "git-case", user_command, command, **fields)

    def submit(task):
        return request("submit", task_id=task, key=request("issue_key")["key"], inputs={})["run_id"]

    def complete(run_id, expected):
        status = wait_for(lambda: (s if (s := request("status", run_id=run_id))["phase"] == "Completed"
                                   else None), "Git run completion deadline", timeout=90)
        require(status["result"] == expected, f"unexpected Git run result {status}")

    with ExitStack() as stack:
        log = stack.enter_context((root / "evidence/repository-service.log").open("w"))
        sshd = subprocess.Popen(["/usr/sbin/sshd", "-D", "-e", "-f", ssh], stderr=log)
        stack.callback(stop, sshd)
        checked("systemctl", "daemon-reload")
        checked("systemctl", "start", socket.name)
        stack.callback(checked, "systemctl", "stop", socket.name)
        service = subprocess.Popen(user_command(account, [exe, "serve", config, "git-case",
            root / "runtimes", root / "hosts", case / "work", fixture["runtime_id"],
            fixture["preparation_uid"]]), stdout=log, stderr=log)
        stack.callback(stop, service)
        wait_for(lambda: request("service_status", startup=True), "Git daemon startup deadline")
        first = submit("hold")
        (tree / "version").write_text("B")
        git("commit", "-am", "queued update")
        b = git("rev-parse", "HEAD")
        request("resume")
        work = case / "work" / first
        def observed():
            if (work / "observed").is_file():
                return True
            if request("status", run_id=first)["phase"] == "Completed":
                with sqlite3.connect(case / "state/state.db") as db:
                    reasons = db.execute("SELECT launch_failure,repository_failure,repository_commit FROM launches WHERE run_id=?", (first,)).fetchone()
                journal = checked("journalctl", "-b", "-u", "repository-test@*", "--no-pager", "-n", "30")
                raise RuntimeError(f"Git task ended before reading B: {reasons}; {journal}")
            return False
        wait_for(observed, "Git task did not read B", timeout=60)
        require((work / "observed").read_text() == "B", "queued task read old branch")
        before = int(Path("/sys/class/net/lo/statistics/rx_bytes").read_text())
        for task in ("check-one", "check-two", "check-three"):
            run_id = submit(task)
            complete(run_id, "Success")
            require((case / "work" / run_id / "observed").read_text() == "B", "warm checkout changed")
        traffic = int(Path("/sys/class/net/lo/statistics/rx_bytes").read_text()) - before
        fetches = checked("journalctl", "-u", "repository-test@*", "-o", "cat", "--no-pager").splitlines().count("repository fetch")
        require(fetches == 4 and traffic > 0, "warm dispatch did not refresh the remote")
        require(len(list((repository / "checkouts").iterdir())) == 1, "warm runs duplicated the checkout")
        git("checkout", "--orphan", "replacement")
        (tree / "version").write_text("C")
        git("add", ".")
        git("commit", "-m", "unrelated")
        git("branch", "-f", "main", "HEAD")
        c = git("rev-parse", "HEAD")
        second = submit("play")
        complete(second, "Success")
        require((case / "work" / second / "observed").read_text() == "C", "playbook missed replacement")
        (work / "release").touch()
        complete(first, "Success")
        known.write_text("")
        rejected = submit("play")
        complete(rejected, "Failure")
        known.write_text("[127.0.0.1]:2234 " + (case / "host-key.pub").read_text())
        (case / "authorized_keys").write_text("")
        complete(submit("play"), "Failure")
        with sqlite3.connect(case / "state/state.db") as db:
            rows = dict(db.execute("SELECT run_id,repository_commit FROM launches"))
        require((rows[first], rows[second], rows[rejected]) == (b, c, None), "wrong durable Git selections")
        require(len(list((repository / "cache").iterdir())) == 1, "duplicate Git cache")
        require(len(list((repository / "checkouts").iterdir())) == 2, "unexpected checkout count")
        (root / "evidence/repositories.json").write_text(json.dumps({"status":"passed","commits":[b,c],"warm_fetches":fetches-1,"warm_loopback_rx_bytes":traffic})+"\n")
