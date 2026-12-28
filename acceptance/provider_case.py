"""Interrupt a disposable client before it decrypts the admitted pipe credential."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
from secrets import token_hex
import select

from service_case import require, wait_for


def interrupt(account, serve, owner, request, completed, provision, evidence):
    gate = Path("/run/rustward/provider-gate")
    calls = gate / "requests"
    hold = gate / "hold"
    gate.mkdir(mode=0o700)
    os.chown(gate, account.pw_uid, account.pw_gid)
    hold.touch()
    descriptor = None
    try:
        with serve(owner, interrupt=True):
            args = dict(key=request("issue_key")["key"], task_id="dual-pipe", inputs={})
            request("resume")
            with ThreadPoolExecutor(max_workers=4) as workers:
                runs = list(workers.map(lambda _: request("submit", **args)["run_id"], range(4)))
            require(len(set(runs)) == 1, "Duplicate requests produced multiple runs")
            run = runs[0]
            wait_for(lambda: calls.exists() and calls.read_text().strip(), "Missing provider request")
            pid, = calls.read_text().splitlines()
            descriptor = os.pidfd_open(int(pid))
            require(request("status", run_id=run)["phase"] == "Launching", "Premature Running")
            require(not (evidence / "work" / run / "checked").exists(), "Workload started before delivery")
        stopped = select.poll()
        stopped.register(descriptor, select.POLLIN)
        require(stopped.poll(5000), "Credential helper survived service death")
        hold.unlink()
        provision("dual-pipe", token_hex(32).encode())
        with serve(owner):
            require(completed(run) == "Interruption", "Lost claim was retried")
            review, = request("reviews")
            require(review["run_id"] == run, "Unexpected recovery review")
            request("acknowledge", acknowledgement_id=token_hex(32), review=review,
                    note="The synthetic client stopped before decryption. No program started.")
            request("resume")
            require(request("submit", **args)["run_id"] == run, "Rotation reissued an old grant")
            require(completed(run) == "Interruption", "Acknowledgement changed the execution result")
        require(calls.read_text().splitlines() == [pid], "Provider was called twice for the same run")
        return {"supervisor": owner, "run_id": run, "duplicates": 3, "calls": 1,
                "helper_stopped": True, "rotation_replay_denied": True}
    finally:
        if descriptor is not None:
            os.close(descriptor)
        hold.unlink(missing_ok=True)
        calls.unlink(missing_ok=True)
        gate.rmdir()
