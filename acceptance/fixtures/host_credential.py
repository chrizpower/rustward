"""Adapt the disposable guest's host-only ciphertext for the test runtime."""
from base64 import b64encode
import os
from pathlib import Path
import sys


# Only the test runtime recognizes this synthetic header. The guest has no TPM.
HEADER = b64encode(bytes.fromhex("ef4ac13679a9480ea7db68897f9f165d") + b"TEST") + b":host-only\n"
PROVIDER = "synthetic header and systemd-creds host-only encryption"


def main(args):
    client = Path(__file__).parent / "bin/systemd-creds-host"
    if len(args) == 6 and args[:3] == ["--user", "--newline=no", "decrypt"]:
        if args[-2] == "-":
            encrypted = sys.stdin.buffer.read()
        else:
            encrypted = Path(args[-2]).read_bytes()
        gate = Path("/run/rustward/provider-gate")
        if gate.is_dir():
            import time
            with (gate / "requests").open("a") as output:
                print(os.getpid(), file=output)
            while (gate / "hold").exists():
                time.sleep(0.05)
        fd = os.memfd_create("encrypted-test-input")
        with os.fdopen(fd, "wb") as stream:
            stream.write(encrypted.removeprefix(HEADER))
            stream.seek(0)
            os.dup2(fd, 0)
        args[-2] = "-"
    os.execv(client, ["systemd-creds", *args])


if __name__ == "__main__":
    main(sys.argv[1:])
