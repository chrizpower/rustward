"""Open a synthetic Vault with the file supplied by Rustward."""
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
credential = Path(os.environ["RUSTWARD_CREDENTIAL_FILE"])
(work / "started").touch()
password = VaultSecret(credential.read_bytes())
assert VaultLib([("default", password)]).decrypt(Path(source).read_bytes()) == b"fixture"
(work / "credential-path").write_text(str(credential))
if mode == "hold":
    time.sleep(300)
