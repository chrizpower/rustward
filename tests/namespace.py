"""Exercise the production launcher in a disposable, unprivileged Linux user namespace."""
import os
from pathlib import Path
import pwd
import shutil
import subprocess as sp
import sys
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "acceptance"))
from isolation import pin_namespace
from native_only import NativeHost
from prepare import provision_state


def subordinate(flag):
    for name in (str(os.getuid()), pwd.getpwuid(os.getuid()).pw_name):
        result = sp.run(["getsubids", *flag, name], text=True, capture_output=True)
        for line in result.stdout.splitlines():
            start, count = map(int, line.split()[-2:])
            if start > 0 and count >= 2:
                return start
    return None


def run(scratch, binary, host, runtime):
    if not all(shutil.which(tool) for tool in ("unshare", "getsubids", "newuidmap", "newgidmap")):
        print("Skipping namespace execution. User namespace helpers are unavailable.")
        return
    uid, gid = subordinate([]), subordinate(["-g"])
    if uid is None or gid is None:
        print("Skipping namespace execution. Two subordinate UIDs and GIDs are required.")
        return
    prefix = ["unshare", "--user", "--map-root-user", f"--map-users=1:{uid}:2",
              f"--map-groups=1:{gid}:2", "--mount-proc", "--ipc", "--net", "--pid", "--fork", "--kill-child"]
    if sp.run([*prefix, "true"]).returncode:
        print("Skipping namespace execution. Unprivileged namespaces are unavailable.")
        return
    sp.run([*prefix, sys.executable, "-I", "-B", __file__, "guest", scratch, binary, host, runtime],
           check=True, timeout=45)
    if "LLVM_PROFILE_FILE" in os.environ:
        for profile in scratch.glob("*.profraw"):
            target = Path(os.environ["LLVM_PROFILE_FILE"]).parent / profile.name
            with target.open("xb") as stream:
                stream.write(profile.read_bytes())


def guest(scratch, binary, host_id, runtime_id):
    if os.getpid() != 1 or os.getuid() != 0:
        raise RuntimeError("Expected a private PID and user namespace")
    os.umask(0o022)
    root = scratch / "root"
    root.mkdir()
    sp.run(["mount", "-t", "tmpfs", "-o", "mode=0755,nosuid,nodev", "tmpfs", root], check=True)
    for name in ("dev/shm", "tmp", "proc", "run/rustward", "runtime/bin", "sys/fs/cgroup",
                 "profiles", "runtimes", "hosts", "tasks", "schedules"):
        (root / name).mkdir(parents=True)
    (root / "profiles").chmod(0o777)
    sources = root / "etc/rustward/credentials"
    sources.mkdir(parents=True)
    (sources / "fixture.cred").write_bytes(b"synthetic")
    for name in ("work", "state", "work/probe", "work/run", "work/sibling"):
        path = root / name
        path.mkdir(mode=0o700)
        os.chown(path, 1, 1)
    provision_state(root / "state", SimpleNamespace(pw_uid=1, pw_gid=1), "/state")
    host = NativeHost(root)
    for src, name in ((binary, "rustward"), ("/bin/sh", "runtime/bin/sh"),
                      ("/bin/mkdir", "runtime/bin/mkdir"), ("/dev/null", "dev/null"), ("/proc", "proc")):
        if name != "proc":
            (root / name).touch()
        sp.run(["mount", "--bind", src, root / name], check=True)
        if name != "proc" and name != "dev/null":
            host.libraries(src)
    (root / "run/rustward/workload-id").write_text("2\n")
    pin_namespace(SimpleNamespace(pw_uid=1, pw_gid=1), 2, root / "run/rustward")
    (root / "runtimes" / runtime_id).mkdir()
    (root / "runtimes" / runtime_id / "sample").write_bytes(b"sample")
    shutil.copy(scratch / "host.toml", root / "hosts" / f"{host_id}.toml")
    shutil.copy(scratch / "runtime.toml", root / "runtimes" / runtime_id / "runtime.toml")
    (root / "rustward.toml").write_text("""version=2
[execution]
supervisor="native"
[storage]
state_directory="/state"
""")
    command = ["setpriv", "--no-new-privs", "--inh-caps=-all", "--ambient-caps=-all",
               "/usr/sbin/chroot", "--userspec=+1:+1", "--groups=", root, "/rustward"]
    env = {}
    if "LLVM_PROFILE_FILE" in os.environ:
        pattern = Path(os.environ["LLVM_PROFILE_FILE"]).name
        env["LLVM_PROFILE_FILE"] = "/profiles/" + pattern.replace("%p", f"{scratch.name[1:]}-%p")
    probe_env = {key: value.replace("/profiles/", "/work/probe/") for key, value in env.items()}
    sp.run([*command, "check-isolation", "/work/probe"], env=probe_env, check=True)
    run = sp.run([*command, "launch-native", "/runtime", "/work/run", "/runtime/bin/sh", "-ec",
                  """test "$$" = 2
test "$HOME" = /work/run
test ! -e /work/sibling
test ! -e /etc/rustward/credentials/fixture.cred
test ! -e /proc/3
read value
test "$value" = sample
mkdir -m 0700 "$HOME/private"
printf done > "$HOME/private/data"
printf success"""], env=env, input=b"sample\n", stdout=sp.PIPE, check=True)
    assert run.stdout == b"success"
    assert (sources / "fixture.cred").read_bytes() == b"synthetic"
    private = root / "work/run/private"
    assert private.stat().st_uid == 2 and (private / "data").read_bytes() == b"done"
    (private / "link").symlink_to("/run/rustward/workload-id")
    fd = os.open(private, os.O_PATH | os.O_DIRECTORY)
    try:
        sp.run([*command, "clean-work"], env=env, stdin=fd, check=True)
    finally:
        os.close(fd)
    assert not list(private.iterdir()) and (root / "run/rustward/workload-id").is_file()
    serve = [*command, "serve", "/rustward.toml", "test", "/runtimes",
             "/hosts", "/work", runtime_id, "0"]

    def refusal(reason):
        refused = sp.run(serve, env=env, capture_output=True, timeout=10)
        assert refused.returncode != 0 and reason in refused.stderr, refused.stderr

    sp.run(["mount", "--bind", root / "state", root / "work"], check=True)
    refusal(b"Keep work and state")
    sp.run(["umount", root / "work"], check=True)
    refusal(b"native preflight")
    sp.run(["mount", "--bind", root / "work", root / "state/output"], check=True)
    refusal(b"mismatched installation")
    for profile in (root / "work/probe").glob("*.profraw"):
        shutil.copyfile(profile, scratch / profile.name)
    for profile in (root / "profiles").glob("*.profraw"):
        shutil.copyfile(profile, scratch / profile.name)


if __name__ == "__main__":
    if sys.argv[1] == "guest":
        guest(Path(sys.argv[2]), *sys.argv[3:])
    else:
        run(Path(sys.argv[1]), *sys.argv[2:])
