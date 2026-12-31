"""Qualify SQLite releases against a frozen synthetic archive on Linux."""

import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import time


def check(binary, *args, success=True):
    result = subprocess.run([binary, "state", *args], capture_output=True, text=True, timeout=120)
    if result.returncode != (0 if success else 1):
        raise AssertionError((args, result.returncode, result.stderr))
    return result.stdout if success else result.stderr


def digest(path):
    return hashlib.sha256(path.read_bytes()).digest()


def prepare(previous, archive, root, count):
    root.mkdir(mode=0o700)
    for name in ("tasks", "schedules"):
        (root / name).mkdir()
    state = root / "state"
    config = root / "rustward.toml"
    config.write_text("version=2\n[storage]\nstate_directory='state'\n")
    check(previous, "restore", archive, state)
    reviews = json.loads(check(previous, "reviews", state))
    assert len(reviews) == 7 and all(item["decision"] is None for item in reviews)
    for item in reviews:
        if item["task_label"] in ("February report", "April report"):
            check(previous, "decide", state, item["run_id"], "keep", "Synthetic review")
    if count > 8:
        db = sqlite3.connect(state / "state.db")
        with db:
            db.execute("""WITH RECURSIVE extra(n) AS
                (SELECT 9 UNION ALL SELECT n+1 FROM extra WHERE n<?)
                INSERT INTO runs
                SELECT n,printf('%064x',n), task_id,task_label,task_revision,config_revision,
                submitted_inputs,arguments,runtime_id,repository_policy,phase,result,
                dispatched,admitted_at,dispatched_at,completed_at
                FROM runs CROSS JOIN extra WHERE sequence=8""", (count,))
            db.execute("""INSERT INTO admissions
                SELECT '01'||printf('%0192x',sequence),fingerprint,runs.run_id
                FROM runs CROSS JOIN (SELECT fingerprint FROM admissions JOIN runs
                USING(run_id) WHERE sequence=8) WHERE sequence>8""")
            assert db.execute("SELECT count(*) FROM admissions").fetchone() == (count,)
        db.close()
    return state, config


def size(state):
    total = 0
    for directory in (state, state / "recovery"):
        for entry in directory.iterdir():
            try:
                total += entry.stat().st_blocks * 512
            except FileNotFoundError:
                pass
    return total


def measure(binary, state, config, interrupt=False, manager=False):
    command = [binary, "state", "upgrade", config]
    if manager:
        command = ["systemd-run", "--user", "--collect", "--wait", "--pipe",
                   "--property=Type=oneshot", "--property=TimeoutStartSec=90", *command]
    initial = peak = size(state)
    start = time.monotonic()
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    while process.poll() is None:
        peak = max(peak, size(state))
        if time.monotonic()-start > 120:
            process.kill()
            raise TimeoutError("Upgrade deadline")
        if interrupt:
            try:
                if (state / "state.db-journal").stat().st_size > 4 * 1024 * 1024:
                    process.kill()
                    break
            except FileNotFoundError:
                pass
        time.sleep(.002)
    out, err = process.communicate()
    elapsed = time.monotonic()-start
    print(json.dumps(dict(interrupt=interrupt, manager=manager, status=process.returncode,
                          seconds=round(elapsed, 3), initial=initial, peak=peak, final=size(state))),
          flush=True)
    assert process.returncode == (-9 if interrupt else 0), (out, err)
    if manager:
        print(err)


def matrix(previous, archive, binaries, root):
    small, target = binaries
    for name, steps, count in [
            ("direct", [target], 25000), ("skipped", [small, target], 8),
            ("interruption", [target], 25000), ("oversize", [target], 25001)]:
        print(name, count, flush=True)
        state, config = prepare(previous, archive, root / name, count)
        db = state / "state.db"
        reviews = check(previous, "reviews", state)
        assert sum(r["decision"] == "keep" for r in json.loads(reviews)) == 2
        before = digest(db)
        status = json.loads(check(target, "status", config))
        assert status["pending"] == ["test-index-1", "test-arguments-2"]
        if count > 25000:
            assert not status["upgrade_ready"] and "limit" in check(target, "upgrade", config, success=False)
            assert digest(db) == before and not list((state / "recovery").iterdir())
            continue
        assert status["upgrade_ready"]
        check(target, "verify", config)
        assert digest(db) == before
        if name == "interruption":
            measure(target, state, config, interrupt=True)
            journal = state / "state.db-journal"
            point, = (state / "recovery").iterdir()
            assert digest(point) == before
            interrupted = [digest(f) for f in (db, journal, point)]
            for action in ("status", "verify"):
                check(target, action, config, success=False)
                assert [digest(f) for f in (db, journal, point)] == interrupted
        for step in steps:
            measure(step, state, config)
            assert check(step, "reviews", state) == reviews
            assert not list((state / "recovery").iterdir())
            check(step, "verify", config)
            assert "UnsupportedSchema" in check(previous, "reviews", state, success=False)
        assert not json.loads(check(target, "status", config))["pending"]
    converted = root / "converted"
    check(target, "restore", archive, converted)
    rows = json.loads(check(target, "reviews", converted))
    assert len(rows) == 7 and all(row["decision"] is None for row in rows)
    assert sum(row["applicable_decisions"] == ["cancel"] for row in rows) == 2


if __name__ == "__main__":
    os.umask(0o077)
    old, source, first, last, destination = map(lambda s: Path(s).resolve(), sys.argv[1:])
    destination.mkdir(mode=0o700)
    matrix(old, source, [first, last], destination)
