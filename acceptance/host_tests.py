"""Check the native test results before publication and after collection."""
import re

SUITES = {"systemd_host": 3, "runtime_host": 1}


def passed_tests(evidence):
    total = 0
    for name, expected in SUITES.items():
        output = (evidence / f"{name}.stdout").read_text()
        counts = re.findall(r"^test result: ok\. (\d+) passed; 0 failed; 0 ignored;", output, re.MULTILINE)
        if counts != [str(expected)]:
            raise RuntimeError(f"{name} did not pass its expected test count")
        total += int(counts[0])
    return total
