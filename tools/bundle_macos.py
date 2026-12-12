#!/usr/bin/env python3
"""Build a native macOS release app and a distributable ZIP."""
import argparse
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import sys
from release_support import cargo_metadata, checksum, copy_notices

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
    parser.add_argument("--release-version", help="Archive version, including any preview suffix")
    args = parser.parse_args()
    if sys.platform != "darwin" or platform.machine() not in ("arm64", "x86_64"):
        parser.error("Run this packaging command on an Apple Silicon or Intel Mac")
    if not args.skip_build:
        env = dict(os.environ, MACOSX_DEPLOYMENT_TARGET="13.0")
        run("cargo", "build", "-p", "cyberdog", "--release", "--locked", env=env)
    binary = ROOT / "target/release/cyberdog"
    arch = run("lipo", "-archs", str(binary), capture_output=True, text=True).stdout.strip()
    if arch != platform.machine():
        raise RuntimeError(f"Expected {platform.machine()} executable, found {arch}")
    linked = run("otool", "-L", str(binary), capture_output=True, text=True).stdout
    for line in linked.splitlines()[1:]:
        dependency = line.strip().split(" (", 1)[0]
        if not dependency.startswith(("/usr/lib/", "/System/Library/")):
            raise RuntimeError(f"Non-system dependency must be bundled first: {dependency}")
    target = ("aarch64" if arch == "arm64" else "x86_64") + "-apple-darwin"
    metadata = cargo_metadata(target)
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
        "LSArchitecturePriority": [arch],
        "NSHighResolutionCapable": True,
        "NSSupportsAutomaticGraphicsSwitching": True,
        "NSHumanReadableCopyright": "Copyright © 2026 CyberDog contributors",
    }))
    (contents / "PkgInfo").write_bytes(b"APPL????")
    copy_notices(resources, metadata)
    (resources / "Testing.txt").write_text(
        f"CyberDog {version} — macOS {arch}\n\n"
        "Requires macOS 13 or later and the matching processor architecture.\n"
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
    archive = output / f"CyberDog-{args.release_version or version}-macOS-{arch}.zip"
    archive.unlink(missing_ok=True)
    run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", str(app), str(archive))
    digest = checksum(archive)
    print(f"App: {app}\nShare: {archive}\nSHA-256: {digest}")


if __name__ == "__main__":
    main()
