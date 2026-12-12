#!/usr/bin/env python3
"""Regenerate THIRD_PARTY_LICENSES.md from `cargo metadata`.

Standard library only. Run from anywhere:

    python3 scripts/generate-third-party-licenses.py

The listing is the complete resolved dependency graph in Cargo.lock
(all features and targets), which is a superset of the crates linked
into any single distributed binary. License identifiers are the SPDX
expressions reported by crates.io metadata; full license texts ship
with each crate's source archive.
"""

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "THIRD_PARTY_LICENSES.md"


def license_label(pkg) -> str:
    if pkg.get("license"):
        return pkg["license"]
    if pkg.get("license_file"):
        return f"License file: {pkg['license_file']} (see crate repository)"
    return "Unspecified in crate metadata (see crate repository)"


def main() -> int:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1"], cwd=ROOT, text=True
    )
    metadata = json.loads(raw)
    workspace = set(metadata.get("workspace_members", []))
    packages = [p for p in metadata["packages"] if p["id"] not in workspace]
    packages.sort(key=lambda p: (p["name"].lower(), p["version"]))

    lines = [
        "# Third-party licenses",
        "",
        "Fluent Editor itself is MIT licensed (see [LICENSE](LICENSE)).",
        "This file lists the third-party software it is built with.",
        "Regenerate it with `python3 scripts/generate-third-party-licenses.py`"
        " after changing dependencies in `Cargo.toml`/`Cargo.lock`.",
        "",
        "## Bundled fonts",
        "",
        "The binary embeds two fonts under the SIL Open Font License 1.1.",
        "Their license texts are copied into every release archive:",
        "",
        "| Font | Files | License |",
        "| --- | --- | --- |",
        "| Inter | `assets/fonts/Inter-{Regular,SemiBold,Bold}.ttf` | "
        "[OFL-1.1](assets/fonts/OFL-Inter.txt) |",
        "| JetBrains Mono | `assets/fonts/JetBrainsMono-SemiBold.ttf` | "
        "[OFL-1.1](assets/fonts/JetBrainsMono-LICENSE.txt) |",
        "",
        "## Rust dependencies",
        "",
        f"{len(packages)} crates from the complete resolved graph in"
        " `Cargo.lock` (all features and targets — a superset of what any"
        " single distributed binary links). License identifiers are SPDX"
        " expressions from crates.io metadata; the full license text of"
        " each crate ships in its source archive.",
        "",
        "| Crate | Version | License |",
        "| --- | --- | --- |",
    ]
    for pkg in packages:
        name = pkg["name"]
        if pkg.get("repository"):
            cell = f"[{name}]({pkg['repository']})"
        else:
            cell = name
        license_id = license_label(pkg).replace("|", "\\|")
        lines.append(f"| {cell} | {pkg['version']} | {license_id} |")
    lines.append("")

    OUTPUT.write_text("\n".join(lines), encoding="utf-8")
    print(f"wrote {OUTPUT} ({len(packages)} crates)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
