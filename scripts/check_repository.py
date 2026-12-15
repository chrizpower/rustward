"""Check working tree file sizes and local links in Markdown documents."""
import os
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import unquote, urlsplit

LIMIT = 20_000


def files():
    names = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"])
    fields = subprocess.check_output(["git", "check-attr", "-z", "--stdin", "token-limit"], input=names)
    entries = fields.removesuffix(b"\0").split(b"\0") if fields else []
    for offset in range(0, len(entries), 3):
        name, _, value = entries[offset:offset + 3]
        path = Path(os.fsdecode(name))
        if path.is_symlink() or path.is_file():
            yield path, value == b"unset"


def prose(path):
    fence = None
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        marker = re.match(r"^ {0,3}(`{3,}|~{3,})", line)
        if marker and fence is None:
            fence = marker[1]
        elif fence is not None:
            if line.strip().startswith(fence) and not line.strip().strip(fence[0]):
                fence = None
        else:
            yield number, line


def headings(lines):
    anchors = set()
    for _, line in lines:
        match = re.match(r"^#{1,6}\s+(.+)", line)
        if match:
            base = re.sub(r"[^\w -]", "", match[1].strip().lower()).replace(" ", "-")
            anchor = base
            suffix = 0
            while anchor in anchors:
                suffix += 1
                anchor = f"{base}-{suffix}"
            anchors.add(anchor)
    return anchors


def problems():
    documents = {}
    paths = set()
    for path, exempt in files():
        paths.add(path)
        paths.update(path.parents)
        size = path.lstat().st_size
        if not exempt and size > LIMIT:
            yield f"{path} has {size} bytes. Split it into files of at most {LIMIT} bytes."
        if path.suffix.lower() == ".md" and not path.is_symlink():
            documents[path] = list(prose(path))
    anchors = {path: headings(lines) for path, lines in documents.items()}
    for path, lines in documents.items():
        for number, line in lines:
            for link in re.findall(r"\]\(([^)]+)\)", re.sub(r"`[^`]*`", "", line)):
                url = urlsplit(link)
                if url.scheme or url.netloc:
                    continue
                target = Path(os.path.normpath(path.parent / unquote(url.path))) if url.path else path
                if target not in paths:
                    yield f"{path}:{number} missing local target {link}"
                elif target in anchors and url.fragment and unquote(url.fragment) not in anchors[target]:
                    yield f"{path}:{number} missing heading {link}"


if __name__ == "__main__":
    errors = list(problems())
    if errors:
        sys.exit("\n".join(errors))
    print("File sizes and local Markdown links passed.")
