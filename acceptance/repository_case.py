"""Exercise dispatch-time Git selection through SSH."""
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import pwd
import sqlite3
import subprocess

from pilot_alerts import stop
import repository_activation
from prepare import create_root
from python_wheel import make_wheel
from service_case import control, require, wait_for


def checked(*command, cwd=None):
    return subprocess.run(command, cwd=cwd, check=True, text=True, capture_output=True,
                          timeout=30).stdout.strip()


def prepare_accounts():
    checked("useradd", "--system", "--no-create-home", "git-preparer")
    checked("useradd", "--create-home", "--shell", "/bin/sh", "--password", "", "git-reader")


def systemd_preparer(stack, repository, tools, account, publisher):
    units = Path("/run/systemd/system")
    socket = units / "repository-test.socket"
    template = units / "repository-test@.service"
    socket.write_text(f"[Socket]\nListenStream={repository}/prepare.sock\nAccept=yes\n"
                      f"SocketUser={account.pw_name}\nSocketMode=0600\nRemoveOnStop=yes\n")
    template.write_text(f"[Service]\nUser={publisher.pw_name}\nStandardInput=socket\nStandardOutput=journal\nStandardError=journal\n"
                        f"ExecStart={tools}/rustward repository-prepare {repository} {account.pw_uid}\n")
    checked("systemctl", "daemon-reload")
    checked("systemctl", "start", socket.name)
    stack.callback(checked, "systemctl", "stop", socket.name)
    return lambda: checked("journalctl", "-b", "-u", "repository-test@*", "-o", "cat", "--no-pager")


def run(root, tools, account, fixture, user_command, *, preparation_parent=None):
    case = root / "repository-case"
    create_root(case, account)
    repository = root / "task-repositories"
    publisher = pwd.getpwnam("git-preparer")

    def directory(path, mode):
        path.mkdir(mode=mode)
        os.chown(path, publisher.pw_uid, publisher.pw_gid)

    directory(repository, 0o750)
    os.chown(repository, publisher.pw_uid, account.pw_gid)
    repository_activation.allow_traversal(repository, pwd.getpwnam("rustward-workload").pw_uid)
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
        f"assert os.access({str(repository)!r}, os.X_OK)\n"
        f"assert not os.access({str(repository)!r}, os.R_OK)\n"
        f"assert not os.access({str(repository)!r}, os.W_OK)\n"
        "(work/'observed').write_text(content)\n"
        "if sys.argv[1]=='hold':\n"
        "    while not (work/'release').exists(): time.sleep(.05)\n"
        "assert Path('version').read_text()==content\n"
        "if sys.argv[1]=='play':\n"
        "    sys.path.insert(0,str(Path(sys.executable).parents[1]/'lib/python3/dist-packages'))\n"
        "    from ansible.cli.playbook import main\n"
        "    main(['ansible-playbook','-i','localhost,','-c','local','site.yml'])\n")

    def payload(mib):
        (tree / "payload").write_bytes(b"x" * (mib * 1024 * 1024))

    payload(2)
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
    supervisor = fixture["supervisor"]
    require(supervisor in ("systemd", "native"), "unknown test supervisor")
    require(supervisor != "native" or preparation_parent is not None,
            "native acceptance needs a separate Git preparation cgroup")
    runtime = root / "runtimes" / fixture["runtime_id"]
    config = case / "rustward.toml"
    config.write_text(f"version=2\n[repository_sources]\noperations='{digest}'\n"
                      "[storage]\nstate_directory='state'\n"
                      "[limits]\nactive_runs=2\n"
                      + ("[execution]\nsupervisor='native'\n" if supervisor == "native" else ""))
    (case / "tasks").mkdir()
    (case / "schedules").mkdir()
    for task in ("hold", "play", "check-one", "check-two", "check-three"):
        (case / "tasks" / f"{task}.toml").write_text(
            f"label='{task}'\nexecutable='{runtime}/bin/python3'\ninputs=[]\n"
            f"arguments=[{{literal='-I'}},{{literal='-B'}},{{literal='probe.py'}},{{literal='{task}'}}]\n"
            "[repository]\nsource='operations'\nbranch='main'\ndirectory='playbooks'\n")
    for task, mode in (("python-hold", "hold"), ("python-check", "check")):
        (case / "tasks" / f"{task}.toml").write_text(
            f"label='{task}'\npython_environment='shared-tools'\nexecutable='sample-tool'\ninputs=[]\n"
            f"arguments=[{{literal='--run-probe'}},{{literal='{mode}'}}]\n"
            "[repository]\nsource='operations'\nbranch='main'\ndirectory='playbooks'\n")
    exe = tools / "rustward"

    def request(command, **fields):
        return control(account, exe, "git-case", user_command, command, **fields)

    def submit(task):
        return request("submit", task_id=task, key=request("issue_key")["key"], inputs={})["run_id"]

    def complete(run_id, expected):
        status = wait_for(lambda: (s if (s := request("status", run_id=run_id))["phase"] == "Completed"
                                   else None), "Git run completion deadline", timeout=90)
        if status["result"] != expected:
            error = case / "state/output" / run_id / "stderr.log"
            diagnostic = error.read_text(errors="replace")[:4096] if error.exists() else ""
            with sqlite3.connect(case / "state/state.db") as db:
                reasons = db.execute("SELECT launch_failure, repository_failure FROM launches "
                                     "WHERE run_id=?", (run_id,)).fetchone()
            raise RuntimeError(f"unexpected Git run result {status}: {reasons}; {diagnostic}")

    with ExitStack() as stack:
        checkouts = repository / "checkouts"
        checked("mount", "-t", "tmpfs", "-o",
                f"size=8m,uid={publisher.pw_uid},gid={publisher.pw_gid},mode=0755,nosuid,nodev",
                "tmpfs", checkouts)
        stack.callback(checked, "umount", checkouts)
        log = stack.enter_context((root / "evidence/repository-service.log").open("w"))
        sshd = subprocess.Popen(["/usr/sbin/sshd", "-D", "-e", "-f", ssh], stderr=log)
        stack.callback(stop, sshd)
        if preparation_parent is None:
            messages = systemd_preparer(stack, repository, tools, account, publisher)
        else:
            messages = stack.enter_context(repository_activation.activate(
                Path(preparation_parent), repository, exe, account, publisher, root / "evidence"))

        def start_service():
            service = subprocess.Popen(user_command(account, [exe, "serve", config, "git-case",
                root / "runtimes", root / "hosts", case / "work", fixture["runtime_id"],
                fixture["preparation_uid"]]), stdout=log, stderr=log)
            stack.callback(stop, service)
            wait_for(lambda: request("service_status", startup=True), "Git daemon startup deadline")
            return service

        service = start_service()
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
                journal = "\n".join(messages().splitlines()[-30:])
                raise RuntimeError(f"The run ended before reading revision B: {reasons}; {journal}")
            return False
        wait_for(observed, "Git task did not read B", timeout=60)
        require((work / "observed").read_text() == "B", "The queued run read the previous commit")
        before = int(Path("/sys/class/net/lo/statistics/rx_bytes").read_text())
        for task in ("check-one", "check-two", "check-three"):
            run_id = submit(task)
            complete(run_id, "Success")
            require((case / "work" / run_id / "observed").read_text() == "B", "warm checkout changed")
        traffic = int(Path("/sys/class/net/lo/statistics/rx_bytes").read_text()) - before
        def fetch_count():
            return messages().splitlines().count("repository fetch")

        fetches = fetch_count()
        require(fetches == 4 and traffic > 0, "warm dispatch did not refresh the remote")
        require(len(list((repository / "checkouts").iterdir())) == 1, "warm runs duplicated the checkout")
        git("checkout", "--orphan", "replacement")
        payload(3)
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
        catalog = root / "python-environments"
        catalog.mkdir()
        wheels = case / "wheels"
        wheels.mkdir()
        lock = case / "requirements.txt"

        def environment(action, *args):
            return subprocess.run([exe, "python-environment", action, catalog,
                                   str(account.pw_uid), "shared-tools", *args],
                                  text=True, capture_output=True, timeout=90)

        def environment_output(action, *args):
            result = environment(action, *args)
            require(result.returncode == 0, f"Python environment {action} failed: {result.stderr}")
            return result.stdout.strip()

        def prepare_python(version, valid=True):
            wheel = make_wheel(wheels, version)
            checksum = hashlib.sha256(wheel.read_bytes()).hexdigest() if valid else "0" * 64
            lock.write_text(f"sample-tool=={version} --hash=sha256:{checksum}\n")
            args = (fixture["host_id"], runtime / "bin/python3", lock, wheels)
            if valid:
                return environment_output("prepare", *args)
            result = environment("prepare", *args)
            require(result.returncode != 0 and "DO NOT MATCH THE HASHES" in result.stderr,
                    f"bad wheel hash did not fail preparation: {result.stderr}")

        python_runs = {}

        def check_python(run_id, version, package, mode, checkout, commit):
            complete(run_id, "Success")
            require((case / "work" / run_id / "observed").read_text() == checkout,
                    "Python tool read the wrong Git checkout")
            require((case / "state/output" / run_id / "stdout.log").read_text() == f"{package}|{mode}\n",
                    "Python tool loaded the wrong wheel or arguments")
            with sqlite3.connect(case / "state/state.db") as db:
                row = db.execute("SELECT python_environment_version, repository_commit FROM launches "
                                 "WHERE run_id=?", (run_id,)).fetchone()
            require(row == (version, commit), "wrong durable Python environment or Git selection")
            python_runs[run_id] = {"version": version, "commit": commit}

        version_one = prepare_python("1.0")
        environment_output("activate", version_one)
        git("branch", "-f", "main", b)
        python_hold = submit("python-hold")
        python_work = case / "work" / python_hold
        def python_started():
            status = request("status", run_id=python_hold)
            if status["phase"] == "Completed":
                complete(python_hold, "Success")
                raise RuntimeError("Python hold task exited before release")
            return status["phase"] == "Running" and (python_work / "observed").is_file()

        wait_for(python_started, "Python hold task did not start", timeout=60)
        check_python(submit("python-check"), version_one, "1.0", "check", "B", b)
        prepare_python("2.0", valid=False)
        require(json.loads(environment_output("inspect")) == {
            "active": version_one, "versions": [version_one]}, "failed update changed the catalog")
        check_python(submit("python-check"), version_one, "1.0", "check", "B", b)

        version_two = prepare_python("2.0")
        environment_output("activate", version_two)
        git("branch", "-f", "main", c)
        check_python(submit("python-check"), version_two, "2.0", "check", "C", c)
        (python_work / "release").touch()
        check_python(python_hold, version_one, "1.0", "hold", "B", b)

        request("shutdown")
        require(service.wait(timeout=30) == 0, "Python test service did not shut down cleanly")
        start_service()
        request("resume")
        restarted = submit("python-check")
        check_python(restarted, version_two, "2.0", "check", "C", c)
        environment_output("activate", version_one)
        rollback = submit("python-check")
        check_python(rollback, version_one, "1.0", "check", "C", c)
        (root / "evidence/python-environments.json").write_text(json.dumps({
            "status": "passed", "runs": python_runs, "held": python_hold,
            "after_restart": restarted, "after_rollback": rollback,
        }) + "\n")

        def published():
            return {entry.joinpath("selection").read_text().splitlines()[1]
                    for entry in checkouts.iterdir() if not entry.name.startswith(".")}

        require(published() == {b, c}, "unexpected checkouts before storage test")
        git("branch", "-f", "main", b)
        held = submit("hold")
        held_work = case / "work" / held
        wait_for(lambda: (held_work / "observed").is_file(), "storage reader did not start")
        require((held_work / "observed").read_text() == "B", "storage reader missed B")

        def update(version, mib):
            payload(mib)
            (tree / "version").write_text(version)
            git("commit", "-am", "storage " + version)
            git("branch", "-f", "main", "HEAD")
            return git("rev-parse", "HEAD")

        before_retry = fetch_count()
        d = update("D", 4)
        recovered = submit("check-one")
        complete(recovered, "Success")
        require(published() == {b, d}, "cleanup did not retain the active checkout")
        require((case / "work" / recovered / "observed").read_text() == "D",
                "retry used the wrong checkout")

        update("E", 8)
        failures = []
        for retried, cleanup in ((True, "reclaimed"), (False, "no_eligible")):
            failed = submit("check-two")
            complete(failed, "Failure")
            with sqlite3.connect(case / "state/state.db") as db:
                commit, diagnostic = db.execute(
                    "SELECT repository_commit, repository_diagnostic FROM launches WHERE run_id=?",
                    (failed,)).fetchone()
            document = json.loads(diagnostic)
            require(document["version"] == 1, "Unexpected repository diagnostic version")
            detail = document["value"]
            require(commit is None and detail["stage"] == "checkout_write"
                    and detail["reason"] == "no_space" and detail["errno"] == "ENOSPC"
                    and detail["storage"] == "checkout" and detail["cleanup"] == cleanup
                    and detail["retried"] is retried, f"wrong storage failure: {detail}")
            require(published() == {b}, "failed cleanup removed the active checkout")
            def completion():
                for line in (root / "evidence/repository-service.log").read_text().splitlines():
                    if line.startswith("{") and failed in line:
                        event = json.loads(line)
                        if event.get("run_id") == failed and event.get("event") == "run_completed":
                            return event
                return None

            event = wait_for(completion, "missing repository failure in the journal")
            require(event.get("repository_failure") == detail, "completion lost checkout evidence")
            failures.append(detail)
        require(fetch_count() == before_retry + 3, "storage retry fetched a new branch tip")
        (held_work / "release").touch()
        complete(held, "Success")
        (root / "evidence/repository-storage.json").write_text(json.dumps({
            "status": "passed", "held": b, "recovered": d, "failures": failures,
        }) + "\n")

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
        require(published() == {b}, "failed fetch changed checkouts")
    (root / "evidence/repositories.json").write_text(json.dumps({
        "status": "passed", "commits": [b, c], "warm_fetches": fetches - 1,
        "warm_loopback_rx_bytes": traffic, "supervisor": supervisor,
        "activation": "systemd" if preparation_parent is None else "socket",
    }) + "\n")
