"""Require matching execution owners in the recorded A01–A10 results."""
import json

CASES = {"A01", "A02", "A03", "A04-task-failure", "A04-unreachable", "A05-cancel",
         "A05-timeout", "A06", "A07", "A08", "A08-missing", "A09", "A10"}


def owners(value):
    if isinstance(value, dict):
        if "supervisor" in value:
            yield value["supervisor"]
        for nested in value.values():
            yield from owners(nested)
    if isinstance(value, list):
        for nested in value:
            yield from owners(nested)


def check_cases(container, supervisor):
    seen = set()
    for path in container.rglob("A*.json"):
        if path.stem not in CASES:
            continue
        if path.stem in seen or set(owners(json.loads(path.read_text()))) != {supervisor}:
            raise ValueError(f"Invalid {path.stem} execution ownership")
        seen.add(path.stem)
    if seen != CASES:
        raise ValueError(f"Missing execution records for {sorted(CASES - seen)}")


def validate(container, supervisor, revision):
    check_cases(container, supervisor)
    evidence = container / "fixture/evidence"
    dual = json.loads((evidence / "dual.json").read_text())
    resources = json.loads((evidence / "resources.json").read_text())
    for report in (dual, resources):
        if report["status"] != "passed" or report["source_revision"] != revision:
            raise ValueError("Missing service execution evidence for this revision")
    if dual["physical_tpm"] is not False or len(dual["directions"]) != 2:
        raise ValueError("Invalid synthetic provider or switch evidence")
    for owner, other in (("systemd", "native"), ("native", "systemd")):
        matches = [item for item in dual["directions"] if item["from"] == owner and item["to"] == other]
        if len(matches) != 1:
            raise ValueError(f"Missing switch from {owner}")
        case = matches[0]
        claim = case["claim"]
        if (claim["supervisor"] != owner or claim["calls"] != 1 or not claim["helper_stopped"]
                or not claim["rotation_replay_denied"] or not case["resumed_on_return"]
                or len(case["scheduled"]) != 3 or len(case["dispatches"]) != 8):
            raise ValueError(f"Missing {owner} recovery or delivery evidence")
        limits = resources[owner]
        if (limits["status"] != "passed" or not limits["cleanup_confirmed"]
                or not limits["sibling_access_denied"] or not limits["detached_output_drained"]
                or not limits["detached_exit_confirmed"]):
            raise ValueError(f"Missing {owner} resource evidence")
