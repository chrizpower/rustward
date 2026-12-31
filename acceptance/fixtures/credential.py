"""Open a synthetic Vault with the credential supplied by Rustward."""
import os
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).parent))
from common import dependencies

dependencies()
from ansible.parsing.vault import VaultLib, VaultSecret

source, mode = sys.argv[1:]
work = Path(os.environ["RUSTWARD_WORK_DIRECTORY"])
credential = os.environ.get("RUSTWARD_CREDENTIAL_FILE")
(work / "started").touch()
password = VaultSecret(sys.stdin.buffer.read() if mode == "stdin" else Path(credential).read_bytes())
assert VaultLib([("default", password)]).decrypt(Path(source).read_bytes()) == b"fixture"
if credential is not None:
    (work / "credential-path").write_text(credential)
if mode == "hold":
    time.sleep(300)
