#!/usr/bin/env python3
"""Print the CHANGELOG.md section for a release tag, for the release workflow."""

import pathlib
import re
import sys

root = pathlib.Path(__file__).resolve().parent.parent


def section(text, tag):
    match = re.search(rf"^## {re.escape(tag)}[ \t]*$", text, re.M)
    if not match:
        raise SystemExit(f"CHANGELOG.md has no section for {tag}")
    rest = text[match.end() :]
    next_heading = re.search(r"^## ", rest, re.M)
    body = (rest[: next_heading.start()] if next_heading else rest).strip()
    if not body:
        raise SystemExit(f"CHANGELOG.md section for {tag} is empty")
    return body


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: release_notes.py <tag>")
    print(section((root / "CHANGELOG.md").read_text(), sys.argv[1]))
