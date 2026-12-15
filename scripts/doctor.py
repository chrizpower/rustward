"""Check development tools without installing packages or changing the checkout."""
import os
from pathlib import Path
import subprocess
import sys


def output(*args):
    return subprocess.check_output(args, text=True, stderr=subprocess.STDOUT, timeout=30).strip()


def supports_node(version):
    major, minor, _ = map(int, version.removeprefix("v").split("."))
    return (major == 20 and minor >= 19) or (major, minor) >= (22, 12)


def check_python(path):
    if not Path(path).is_absolute():
        return "RUSTWARD_TEST_PYTHON must be an absolute path."
    try:
        pip = output(path, "-I", "-B", "-c", "import venv, ensurepip; print(ensurepip.version())")
        if tuple(map(int, pip.split(".")[:2])) >= (22, 3):
            return None
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    return f"{path} needs venv and bundled pip 22.3+. Set RUSTWARD_TEST_PYTHON to a suitable interpreter."


def problems():
    if sys.version_info < (3, 11):
        yield "Use Python 3.11 or later."
    commands = [
        ("git", "--version"), ("cc", "--version"), ("cargo", "--version"),
        ("cargo", "fmt", "--version"), ("cargo", "clippy", "--version"),
        ("cargo", "llvm-cov", "--version"),
    ]
    if sys.platform == "linux":
        commands.extend([("node", "--version"), ("npm", "--version")])
        error = check_python(os.environ.get("RUSTWARD_TEST_PYTHON", "/usr/bin/python3"))
        if error:
            yield error
    for command in commands:
        try:
            version = output(*command)
        except (OSError, subprocess.SubprocessError):
            yield f"Cannot run {' '.join(command)}. Check the installation and PATH."
            continue
        if command[0] == "node" and not supports_node(version):
            yield f"Node.js {version} is unsupported. Use 20.19+ in 20.x or 22.12+."
    try:
        tools = Path(output("rustc", "--print", "target-libdir")).parent / "bin"
        for name in ("llvm-cov", "llvm-profdata"):
            if not os.access(tools / name, os.X_OK):
                yield f"Missing {name}. Check the llvm-tools-preview component."
    except (OSError, subprocess.SubprocessError):
        yield "Cannot locate the Rust toolchain. Check rustc and PATH."
    try:
        if output("git", "config", "--get", "core.hooksPath") != ".githooks":
            yield "Run just hooks-install to select .githooks."
    except (OSError, subprocess.SubprocessError):
        yield "Check the Git checkout and run just hooks-install."


if __name__ == "__main__":
    errors = list(problems())
    if errors:
        sys.exit("\n".join(errors))
    print("Development tools and Git hook configuration passed.")
