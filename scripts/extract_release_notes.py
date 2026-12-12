#!/usr/bin/env python3
"""Extract one version's section from CHANGELOG.md as release notes.

Usage:

    python3 scripts/extract_release_notes.py 1.0.0 release-notes.md

Prints the body of the ``## [1.0.0]`` section (without the heading and
without the trailing link-reference definitions). Exits non-zero when
the version has no section, so a release cannot be published with
empty notes. Standard library only.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LINK_REF = re.compile(r"^\[[^\]]+\]:")


def extract(version: str, changelog: str) -> str:
    heading = f"## [{version}]"
    lines = changelog.splitlines()
    start = next((i for i, line in enumerate(lines) if line.startswith(heading)), None)
    if start is None:
        raise SystemExit(f"extract_release_notes: no '{heading}' section in CHANGELOG.md")
    body = []
    for line in lines[start + 1 :]:
        if line.startswith("## ["):
            break
        if LINK_REF.match(line):
            continue
        body.append(line)
    text = "\n".join(body).strip("\n")
    if not text.strip():
        raise SystemExit(f"extract_release_notes: '{heading}' section is empty")
    return text + "\n"


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    version = sys.argv[1].removeprefix("v")
    output = Path(sys.argv[2])
    notes = extract(version, (ROOT / "CHANGELOG.md").read_text(encoding="utf-8"))
    output.write_text(notes, encoding="utf-8")
    print(f"wrote {output} ({len(notes.splitlines())} lines for {version})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
