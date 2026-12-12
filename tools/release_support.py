"""Shared license, source, and build metadata for distributable packages."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
GUIDES = ("MCP.md", "AGENT_API.md", "AGENT_QUICKSTART.md", "AGENT_COMMANDS.md",
          "agent-commands.json", "ACTIVITY.md")


def cargo_metadata(target):
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--filter-platform", target,
         "--format-version", "1"], cwd=ROOT))


def copy_notices(destination, metadata):
    destination.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / "LICENSE", destination / "LICENSE.txt")
    for name in GUIDES:
        shutil.copy2(ROOT / "docs" / name, destination / name)
    notices = destination / "ThirdPartyNotices"
    notices.mkdir()
    inventory = []
    for package in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        source = Path(package["manifest_path"]).parent
        inventory.append({key: package.get(key) for key in ("name", "version", "license", "repository", "source")})
        candidates = set()
        for pattern in ("LICENSE*", "LICENCE*", "COPYING*", "NOTICE*"):
            candidates.update(source.glob(pattern))
        if package.get("license_file"):
            candidates.add(source / package["license_file"])
        if not candidates:
            for parent in list(source.parents)[:4]:
                candidates.update(parent.glob("LICENSE*"))
                if candidates:
                    break
        for candidate in sorted(candidates):
            if candidate.is_file():
                folder = notices / f"{package['name']}-{package['version']}"
                folder.mkdir(exist_ok=True)
                shutil.copy2(candidate, folder / candidate.name)
    (notices / "dependencies.json").write_text(json.dumps(inventory, indent=2) + "\n")
    (notices / "FixBrowser.txt").write_text(
        "Thank you to Martin Dvorak (jezek2), creator of FixBrowser, FixProxy\n"
        "and FixScript, for the original page-fix scripts and runtime.\n"
        "Projects: https://www.fixbrowser.org/ and https://www.fixscript.org/\n"
        "CyberDog embeds the FixBrowser 0.4 scripts and supporting runtime.\n"
        "Scripts: CC0 unless stated otherwise in an individual file.\n"
        "Runtime: Zlib license. Original licenses and notices accompany this file.\n")
    for relative in ("assets/blocklist/NOTICE", "assets/scripts/license.txt",
                     "assets/scripts/license-cc0.txt", "assets/scripts/UPSTREAM.md",
                     "assets/upstream/fixbrowser-0.4/LICENSE.txt",
                     "crates/upstream-runtime/vendor/LICENSE.txt"):
        shutil.copy2(ROOT / relative, notices / relative.replace("/", "-"))
    # The complete modified MPL component travels with every platform package.
    shutil.copytree(ROOT / "vendor/servo-net", destination / "Sources/servo-net")
    shutil.copy2(ROOT / "vendor/servo-net/LICENSE", notices / "Servo-MPL-2.0.txt")
    shutil.copy2(ROOT / "SERVO.json", destination / "SERVO.json")
    servo = json.loads((ROOT / "SERVO.json").read_text())
    (notices / "Servo.txt").write_text(
        f"Servo {servo['tag']}\nRevision: {servo['revision']}\n"
        "License: Mozilla Public License 2.0 (MPL-2.0); see Servo-MPL-2.0.txt.\n"
        f"Upstream source: {servo['repository']}/tree/{servo['revision']}\n"
        "CyberDog's modified component is included in Sources/servo-net.\n"
        "Other dependencies retain the licenses listed in dependencies.json.\n\n"
        "Thank you to the Servo team and contributors for the browser engine\n"
        "that makes CyberDog's rendering possible.\n")
    build_info = ROOT / "BUILD-INFO.json"
    if build_info.exists():
        shutil.copy2(build_info, destination / build_info.name)


def checksum(path):
    with path.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    Path(str(path) + ".sha256").write_text(f"{digest}  {path.name}\n")
    return digest
