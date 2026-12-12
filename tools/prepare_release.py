#!/usr/bin/env python3
"""Freeze the effective source and lockfile shared by every release build."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tomllib

from release_support import ROOT, checksum
from publish_release import verify_tag

PLATFORMS = {
    "macos-arm64": {"name": "macOS-arm64", "os": "macos-15", "target": "aarch64-apple-darwin"},
    "macos-intel": {"name": "macOS-x86_64", "os": "macos-15-intel", "target": "x86_64-apple-darwin"},
    "windows": {"name": "Windows-x86_64", "os": "windows-2022", "target": "x86_64-pc-windows-msvc"},
    "linux": {"name": "Linux-x86_64", "os": "ubuntu-24.04", "target": "x86_64-unknown-linux-gnu"},
}


def build_matrix(platform, publish=False):
    if platform != "all" and publish:
        raise ValueError("Publishing requires all platforms; use publish=false for a single-platform check")
    return {"include": list(PLATFORMS.values()) if platform == "all" else [PLATFORMS[platform]]}


def release_version(tag, package_version):
    match = re.fullmatch(r"v(\d+\.\d+\.\d+)(-[0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*)?", tag)
    if not match or match[1] != package_version:
        raise ValueError(f"Release tag must be v{package_version}, optionally with a preview suffix")
    return tag[1:]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", default=os.environ.get("RELEASE_TAG"), required=not os.environ.get("RELEASE_TAG"))
    parser.add_argument("--output-dir", type=Path, default=ROOT / "target/prepared")
    parser.add_argument("--validate-only", action="store_true")
    parser.add_argument("--platform", choices=["all", *PLATFORMS], default=os.environ.get("RELEASE_PLATFORM", "all"))
    args = parser.parse_args()
    package = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
    version = release_version(args.tag, package["version"])
    matrix = build_matrix(args.platform, os.environ.get("PUBLISH_RELEASE", "false").lower() == "true")
    if args.validate_only:
        if os.environ.get("GITHUB_REPOSITORY") and os.environ.get("GH_TOKEN"):
            verify_tag(os.environ["GITHUB_REPOSITORY"], args.tag, os.environ["GITHUB_SHA"])
        print(version)
        return
    servo = json.loads((ROOT / "SERVO.json").read_text())
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    info = {"version": version, "tag": args.tag, "cyberdog_revision": commit,
            "servo": servo, "cargo_lock_sha256": hashlib.sha256((ROOT / "Cargo.lock").read_bytes()).hexdigest()}
    (ROOT / "BUILD-INFO.json").write_text(json.dumps(info, indent=2) + "\n")
    output = args.output_dir.resolve()
    output.mkdir(parents=True, exist_ok=True)
    archive = output / f"CyberDog-{version}-source.tar.gz"
    # Only tracked project files, plus regenerated Servo source and build metadata.
    # Do not include developer profiles, credentials, ignored files or build output.
    tracked = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0")
    paths = {Path(name) for name in tracked if name and not name.startswith("vendor/servo-net/")}
    paths.update(path.relative_to(ROOT) for path in (ROOT / "vendor/servo-net").rglob("*") if path.is_file())
    paths.update(map(Path, ("SERVO.json", "rust-toolchain.toml", "BUILD-INFO.json")))
    with tarfile.open(archive, "w:gz") as bundle:
        for relative in sorted(paths):
            path = ROOT / relative
            if not path.is_file() or path.is_symlink():
                raise ValueError(f"Unexpected source file: {relative}")
            bundle.add(path, arcname=str(Path("cyberdog") / relative), recursive=False)
    checksum(archive)
    print(f"Prepared {args.tag} with Servo {servo['tag']}: {archive}")
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a") as output_file:
            output_file.write(f"version={version}\ntag={args.tag}\nservo_tag={servo['tag']}\n")
            output_file.write("matrix=" + json.dumps(matrix, separators=(",", ":")) + "\n")


if __name__ == "__main__":
    main()
