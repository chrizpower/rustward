"""Check the admitted credential mode before writing a non-secret result."""
import os
from pathlib import Path
import stat
import sys
import time

sys.path.insert(0, str(Path(__file__).parent))
from common import dependencies, check_privileges


def main():
    check_privileges()
    try:
        Path("/etc/rustward/credentials/dual-file/vault.cred").stat()
    except (PermissionError, FileNotFoundError):
        pass
    else:
        raise RuntimeError("Workload can see encrypted credential sources")
    work = Path(os.environ["RUSTWARD_WORK_DIRECTORY"])
    mode, *args = sys.argv[1:]
    path = os.getenv("RUSTWARD_CREDENTIAL_FILE")
    if mode == "file":
        credential = Path(path)
        assert stat.S_IMODE(credential.stat().st_mode) == 0o400
        value = credential.read_bytes()
        (work / "path").write_text(path)
    elif mode == "pipe":
        assert not path and stat.S_ISFIFO(os.fstat(0).st_mode)
        value = sys.stdin.buffer.read(65)
        assert len(value) == 64 and not sys.stdin.buffer.read(1)
    else:
        assert mode == "ordinary" and not path and not sys.stdin.buffer.read(1)
    if mode != "ordinary":
        dependencies()
        from ansible.parsing.vault import VaultLib, VaultSecret
        secret = VaultSecret(value)
        assert VaultLib([("default", secret)]).decrypt(Path(args[0]).read_bytes()) == b"fixture"
    with (work / "checked").open("x") as output:
        output.write(mode)
    if args[1:] == ["hold"]:
        time.sleep(120)


if __name__ == "__main__":
    main()
