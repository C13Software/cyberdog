#!/usr/bin/env python3
"""Build an Apple Silicon release app and a ZIP suitable for private testing."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--skip-build", action="store_true",
                        help="Package the existing target/release/cyberdog binary")
    parser.add_argument("--sign-identity",
                        help="Developer ID Application identity name or SHA-1; otherwise ad-hoc sign")
    parser.add_argument("--output-dir", type=Path, default=ROOT / "target/bundle",
                        help="Destination for the app and ZIP (default: target/bundle)")
    args = parser.parse_args()
    if sys.platform != "darwin" or platform.machine() != "arm64":
        parser.error("Run this packaging command on an Apple Silicon Mac")
    if not args.skip_build:
        env = dict(os.environ, MACOSX_DEPLOYMENT_TARGET="13.0")
        run("cargo", "build", "-p", "cyberdog", "--release", "--locked", env=env)
    binary = ROOT / "target/release/cyberdog"
    arch = run("lipo", "-archs", str(binary), capture_output=True, text=True).stdout.strip()
    if arch != "arm64":
        raise RuntimeError(f"Expected arm64 executable, found {arch}")
    linked = run("otool", "-L", str(binary), capture_output=True, text=True).stdout
    for line in linked.splitlines()[1:]:
        dependency = line.strip().split(" (", 1)[0]
        if not dependency.startswith(("/usr/lib/", "/System/Library/")):
            raise RuntimeError(f"Non-system dependency must be bundled first: {dependency}")
    metadata = json.loads(run("cargo", "metadata", "--locked", "--offline",
                              "--filter-platform", "aarch64-apple-darwin",
                              "--format-version", "1", capture_output=True, text=True).stdout)
    package = next(p for p in metadata["packages"] if p["name"] == "cyberdog")
    version = package["version"]
    output = args.output_dir.resolve()
    app = output / "CyberDog.app"
    if app.exists():
        shutil.rmtree(app)
    contents = app / "Contents"
    resources = contents / "Resources"
    (contents / "MacOS").mkdir(parents=True)
    resources.mkdir()
    executable = contents / "MacOS/cyberdog"
    shutil.copy2(binary, executable)
    executable.chmod(0o755)
    shutil.copy2(ROOT / "assets/images/macos/RobotDog.icns", resources / "CyberDog.icns")
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleDevelopmentRegion": "en",
        "CFBundleDisplayName": "CyberDog",
        "CFBundleName": "CyberDog",
        "CFBundleExecutable": "cyberdog",
        "CFBundleIdentifier": "com.c13.cyberdog",
        "CFBundleIconFile": "CyberDog.icns",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSMinimumSystemVersion": "13.0",
        "LSArchitecturePriority": ["arm64"],
        "NSHighResolutionCapable": True,
        "NSSupportsAutomaticGraphicsSwitching": True,
        "NSHumanReadableCopyright": "Copyright © 2026 CyberDog contributors",
    }))
    (contents / "PkgInfo").write_bytes(b"APPL????")
    shutil.copy2(ROOT / "LICENSE", resources / "LICENSE.txt")
    for name in ("MCP.md", "AGENT_API.md", "AGENT_QUICKSTART.md", "AGENT_COMMANDS.md", "agent-commands.json", "ACTIVITY.md"):
        shutil.copy2(ROOT / "docs" / name, resources / name)
    notices = resources / "ThirdPartyNotices"
    notices.mkdir()
    inventory = []
    for dependency in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        source = Path(dependency["manifest_path"]).parent
        entry = {k: dependency.get(k) for k in ("name", "version", "license", "repository")}
        inventory.append(entry)
        candidates = set()
        for pattern in ("LICENSE*", "LICENCE*", "COPYING*", "NOTICE*"):
            candidates.update(source.glob(pattern))
        if dependency.get("license_file"):
            candidates.add(source / dependency["license_file"])
        # Workspace packages often keep their license at the workspace root.
        if not candidates:
            for parent in list(source.parents)[:4]:
                candidates.update(parent.glob("LICENSE*"))
                if candidates:
                    break
        for candidate in candidates:
            if candidate.is_file():
                dest = notices / f"{dependency['name']}-{dependency['version']}"
                dest.mkdir(exist_ok=True)
                shutil.copy2(candidate, dest / candidate.name)
    (notices / "dependencies.json").write_text(json.dumps(inventory, indent=2) + "\n")
    # Supply the modified MPL component's source alongside its license.
    shutil.copytree(ROOT / "vendor/servo-net", resources / "Sources/servo-net")
    for relative in ("assets/blocklist/NOTICE", "assets/scripts/license.txt",
                     "assets/scripts/license-cc0.txt", "assets/scripts/UPSTREAM.md",
                     "assets/upstream/fixbrowser-0.4/LICENSE.txt",
                     "crates/upstream-runtime/vendor/LICENSE.txt"):
        shutil.copy2(ROOT / relative, notices / relative.replace("/", "-"))
    (resources / "Testing.txt").write_text(
        f"CyberDog {version} — Apple Silicon test build\n\n"
        "Requires an M-series Mac running macOS 13 or later.\n"
        "Optimized release build; debug symbols and debug assertions disabled.\n"
        + ("The app is Developer ID signed; Apple notarization is a separate step.\n"
           if args.sign_identity else
           "The app is ad-hoc signed, not Developer ID signed or Apple notarized.\n") +
        "macOS may block an app received from another computer.\n"
        "No developer tools or source checkout are required.\n\n"
        "Copy CyberDog.app to Applications and launch it.\n"
        "Settings contains search, JavaScript site rules and Agent API controls.\n"
        "The API requires a per-profile key; no personal profile or key is bundled.\n"
    )
    run("plutil", "-lint", str(contents / "Info.plist"))
    if args.sign_identity:
        run("codesign", "--force", "--options", "runtime", "--timestamp",
            "--entitlements", str(ROOT / "tools/macos-entitlements.plist"),
            "--sign", args.sign_identity, str(app))
    else:
        run("codesign", "--force", "--sign", "-", str(app))
    run("codesign", "--verify", "--deep", "--strict", "--verbose=2", str(app))
    archive = output / f"CyberDog-{version}-macOS-arm64.zip"
    archive.unlink(missing_ok=True)
    run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", str(app), str(archive))
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_suffix(".zip.sha256").write_text(f"{digest}  {archive.name}\n")
    print(f"App: {app}\nShare: {archive}\nSHA-256: {digest}")


if __name__ == "__main__":
    main()
