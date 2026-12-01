"""Update and check the Rustward package version."""

import argparse
from pathlib import Path
import re
import subprocess
import sys
import tomllib

MANIFEST = Path("Cargo.toml")
LOCKFILE = Path("Cargo.lock")
MAIN = "refs/heads/main"


def git(*args):
    return subprocess.check_output(["git", *args])


def version_tuple(version):
    if not re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", version):
        raise ValueError(f"Use a numeric major.minor.patch package version. Got {version!r}.")
    return tuple(map(int, version.split(".")))


def package_version(manifest, lockfile):
    package = tomllib.loads(manifest)["package"]
    version = package["version"]
    version_tuple(version)
    versions = [
        entry["version"]
        for entry in tomllib.loads(lockfile)["package"]
        if entry["name"] == package["name"] and "source" not in entry
    ]
    if versions != [version]:
        raise ValueError(f"{MANIFEST} and {LOCKFILE} must have the same package version.")
    return package["name"], version


def replace_version(document, header, name, version):
    sections = re.split(r"(?m)(?=^\[)", document)
    for index, section in enumerate(sections):
        title, _, body = section.partition("\n")
        if title.strip() != header:
            continue
        package = tomllib.loads(body)
        if package.get("name") != name or "source" in package:
            continue
        sections[index], count = re.subn(
            r"""(?m)^(version[ \t]*=[ \t]*)["'][^"'\r\n]+["']""",
            lambda match: f'{match[1]}"{version}"',
            section,
        )
        if count == 1:
            return "".join(sections)
    raise ValueError(f"Cannot update the version for package {name!r} in {header}.")


def bump(kind):
    manifest = MANIFEST.read_text()
    lockfile = LOCKFILE.read_text()
    name, current = package_version(manifest, lockfile)
    major, minor, patch = version_tuple(current)
    version = f"{major}.{minor + 1}.0" if kind == "minor" else f"{major}.{minor}.{patch + 1}"
    new_manifest = replace_version(manifest, "[package]", name, version)
    new_lockfile = replace_version(lockfile, "[[package]]", name, version)
    if package_version(new_manifest, new_lockfile) != (name, version):
        raise ValueError("The updated manifest and lockfile must match.")
    try:
        MANIFEST.write_text(new_manifest)
        LOCKFILE.write_text(new_lockfile)
    except OSError:
        MANIFEST.write_text(manifest)
        LOCKFILE.write_text(lockfile)
        raise
    print(f"{current} → {version}")


def version_at(revision):
    try:
        manifest = git("show", f"{revision}:{MANIFEST}").decode()
        lockfile = git("show", f"{revision}:{LOCKFILE}").decode()
    except subprocess.CalledProcessError:
        raise ValueError(f"Cannot read the package version at {revision}. Fetch this revision and retry.") from None
    return package_version(manifest, lockfile)[1]


def documentation(path):
    return path.endswith(b".md") and (b"/" not in path or path.startswith(b"docs/"))


def check(base, head):
    version = version_at(head)
    if base and set(base) == {"0"}:
        return False
    previous = version_at(base)
    paths = git("diff", "--no-renames", "--name-only", "-z", base, head, "--").split(b"\0")
    if all(documentation(path) for path in paths if path):
        return False
    if version_tuple(version) <= version_tuple(previous):
        raise ValueError(
            f"Product changes require a version above {previous}. Found {version}. "
            "Run 'just bump patch' or 'just bump minor' and commit both Cargo files."
        )
    return True


def check_push(updates):
    for update in updates:
        _, head, remote_ref, base = update.split()
        if remote_ref == MAIN and set(head) != {"0"}:
            check(base, head)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    bump_command = commands.add_parser("bump")
    bump_command.add_argument("kind", choices=["patch", "minor"])
    check_command = commands.add_parser("check")
    check_command.add_argument("base")
    check_command.add_argument("head")
    commands.add_parser("pre-push")
    args = parser.parse_args()
    try:
        if args.command == "bump":
            bump(args.kind)
        elif args.command == "check":
            print("true" if check(args.base, args.head) else "false")
        else:
            check_push(sys.stdin)
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
