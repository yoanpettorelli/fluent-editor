#!/usr/bin/env python3
"""Assemble a Fluent Editor release archive for one platform.

Standard library only, so the same script runs on the macOS, Windows
and Linux release runners (and locally for a dry run):

    python3 scripts/package_release.py --platform macos \\
        --version 1.0.0 --binary dist/universal/fluent-editor \\
        --output-dir dist

Layouts produced (version from `--version`):

- macos:   ``fluent-editor-{v}-macos-universal.zip`` containing
  ``Fluent Editor.app`` (Contents/MacOS/fluent-editor, Info.plist with
  the version substituted, fluent-editor.icns; ad-hoc codesigned when
  run on macOS) plus the shared documents.
- windows: ``fluent-editor-{v}-windows-x64.zip`` containing
  ``fluent-editor.exe`` plus the shared documents.
- linux:   ``fluent-editor-{v}-linux-x64.tar.gz`` containing the
  binary, ``share/applications/fluent-editor.desktop`` and the
  hicolor icons, plus the shared documents.

Shared documents in every archive: LICENSE, THIRD_PARTY_LICENSES.md,
README.md, CHANGELOG.md and the bundled-font license texts under
``licenses/fonts/``.
"""

import argparse
import hashlib
import io
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOCS = ["LICENSE", "THIRD_PARTY_LICENSES.md", "README.md", "CHANGELOG.md"]
FONT_LICENSES = [
    ROOT / "assets/fonts/OFL-Inter.txt",
    ROOT / "assets/fonts/JetBrainsMono-LICENSE.txt",
]
FIXED_ZIP_TIME = (1980, 1, 1, 0, 0, 0)


def fail(message: str) -> "SystemExit":
    return SystemExit(f"package_release: error: {message}")


def require(path: Path) -> Path:
    if not path.is_file():
        raise fail(f"required file missing: {path.relative_to(ROOT)}")
    return path


def copy_docs(dest: Path) -> None:
    for name in DOCS:
        shutil.copy2(require(ROOT / name), dest / name)
    fonts_dir = dest / "licenses" / "fonts"
    fonts_dir.mkdir(parents=True, exist_ok=True)
    for path in FONT_LICENSES:
        shutil.copy2(require(path), fonts_dir / path.name)


def copy_binary(source: Path, dest: Path) -> None:
    shutil.copy2(source, dest)
    dest.chmod(0o755)


def write_zip(stage: Path, archive: Path) -> None:
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zf:
        for path in sorted(stage.rglob("*")):
            arcname = path.relative_to(stage).as_posix()
            info = zipfile.ZipInfo(arcname + ("/" if path.is_dir() else ""), FIXED_ZIP_TIME)
            info.create_system = 3  # Unix, so external_attr carries permissions
            mode = 0o755 if path.is_dir() else path.stat().st_mode & 0o777
            info.external_attr = (mode & 0xFFFF) << 16
            if path.is_dir():
                info.external_attr |= 0x10
                zf.writestr(info, "")
            else:
                zf.writestr(info, path.read_bytes())


def write_tar_gz(stage: Path, archive: Path) -> None:
    with tarfile.open(archive, "w:gz") as tf:
        for path in sorted(stage.rglob("*")):
            arcname = path.relative_to(stage).as_posix()
            info = tarfile.TarInfo(arcname)
            info.mtime = 0
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            if path.is_dir():
                info.type = tarfile.DIRTYPE
                info.mode = 0o755
                tf.addfile(info)
            else:
                data = path.read_bytes()
                info.size = len(data)
                info.mode = path.stat().st_mode & 0o777 or 0o644
                tf.addfile(info, io.BytesIO(data))


def package_macos(stage: Path, binary: Path, version: str) -> Path:
    app = stage / "Fluent Editor.app"
    macos_dir = app / "Contents" / "MacOS"
    resources_dir = app / "Contents" / "Resources"
    macos_dir.mkdir(parents=True)
    resources_dir.mkdir(parents=True)
    copy_binary(binary, macos_dir / "fluent-editor")
    shutil.copy2(
        require(ROOT / "assets/icons/fluent-editor.icns"),
        resources_dir / "fluent-editor.icns",
    )
    template = require(ROOT / "packaging/macos/Info.plist").read_text(encoding="utf-8")
    if "__VERSION__" not in template:
        raise fail("packaging/macos/Info.plist has no __VERSION__ token")
    plist_path = app / "Contents" / "Info.plist"
    plist_path.write_text(template.replace("__VERSION__", version), encoding="utf-8")
    parsed = plistlib.loads(plist_path.read_bytes())
    assert parsed["CFBundleShortVersionString"] == version
    assert parsed["CFBundleExecutable"] == "fluent-editor"
    copy_docs(stage)

    if sys.platform == "darwin" and shutil.which("codesign"):
        # Ad-hoc (linker-style) signature: the minimum for the binary
        # to run unmodified on Apple Silicon. Not a Developer ID
        # signature and not notarized — the README explains the
        # resulting Gatekeeper prompt.
        subprocess.run(
            ["codesign", "--force", "--deep", "--timestamp=none", "--sign", "-", str(app)],
            check=True,
        )
    return stage


def package_windows(stage: Path, binary: Path, version: str) -> Path:
    stage.mkdir(parents=True, exist_ok=True)
    copy_binary(binary, stage / "fluent-editor.exe")
    copy_docs(stage)
    return stage


def package_linux(stage: Path, binary: Path, version: str) -> Path:
    stage.mkdir(parents=True, exist_ok=True)
    copy_binary(binary, stage / "fluent-editor")
    desktop_dest = stage / "share/applications"
    desktop_dest.mkdir(parents=True)
    shutil.copy2(
        require(ROOT / "packaging/linux/fluent-editor.desktop"),
        desktop_dest / "fluent-editor.desktop",
    )
    scalable = stage / "share/icons/hicolor/scalable/apps"
    sized = stage / "share/icons/hicolor/512x512/apps"
    scalable.mkdir(parents=True)
    sized.mkdir(parents=True)
    shutil.copy2(
        require(ROOT / "assets/icons/fluent-editor.svg"),
        scalable / "fluent-editor.svg",
    )
    shutil.copy2(
        require(ROOT / "assets/icons/fluent-editor-512.png"),
        sized / "fluent-editor.png",
    )
    copy_docs(stage)
    return stage


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", required=True, choices=["macos", "windows", "linux"])
    parser.add_argument("--version", required=True)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output-dir", default="dist", type=Path)
    args = parser.parse_args()

    if not re.fullmatch(r"\d+\.\d+\.\d+", args.version):
        raise fail(f"version must be X.Y.Z, got {args.version!r}")
    binary = args.binary if args.binary.is_absolute() else ROOT / args.binary
    if not binary.is_file():
        raise fail(f"binary not found: {binary}")

    out_dir = args.output_dir if args.output_dir.is_absolute() else ROOT / args.output_dir
    stage = out_dir / f"staging-{args.platform}"
    if stage.exists():
        shutil.rmtree(stage)
    stage.mkdir(parents=True)

    if args.platform == "macos":
        package_macos(stage, binary, args.version)
        archive = out_dir / f"fluent-editor-{args.version}-macos-universal.zip"
        write_zip(stage, archive)
    elif args.platform == "windows":
        package_windows(stage, binary, args.version)
        archive = out_dir / f"fluent-editor-{args.version}-windows-x64.zip"
        write_zip(stage, archive)
    else:
        package_linux(stage, binary, args.version)
        archive = out_dir / f"fluent-editor-{args.version}-linux-x64.tar.gz"
        write_tar_gz(stage, archive)

    print(f"created {archive} (sha256 {sha256(archive)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
