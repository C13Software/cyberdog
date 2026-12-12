#!/usr/bin/env python3
"""Finish an existing Apple notarization submission and rebuild its sharing ZIP."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("submission_id")
    parser.add_argument("archive", type=Path)
    parser.add_argument("--keychain-profile", required=True)
    args = parser.parse_args()
    archive = args.archive.resolve()
    original_digest = digest(archive)
    credentials = ("--keychain-profile", args.keychain_profile)
    print(f"Waiting for Apple submission {args.submission_id}", flush=True)
    result = run("xcrun", "notarytool", "wait", args.submission_id, *credentials,
                 "--timeout", "2h", "--output-format", "json",
                 capture_output=True, text=True)
    status = json.loads(result.stdout)
    print(json.dumps(status), flush=True)
    if status.get("status") != "Accepted":
        raise RuntimeError("Apple did not accept the submission; inspect its notarization log")
    log = json.loads(run("xcrun", "notarytool", "log", args.submission_id,
                         *credentials, capture_output=True, text=True).stdout)
    if log.get("sha256", "").lower() != original_digest:
        raise RuntimeError("This ZIP does not match the archive accepted by Apple")
    archive.with_suffix(".notarization.json").write_text(json.dumps(log, indent=2) + "\n")
    # Extract the actual submitted archive, rather than a possibly rebuilt app.
    with tempfile.TemporaryDirectory(prefix="cyberdog-notarized-", dir=archive.parent) as folder:
        staging = Path(folder)
        run("ditto", "-x", "-k", str(archive), str(staging))
        app = staging / "CyberDog.app"
        executable_digest = digest(app / "Contents/MacOS/cyberdog")
        run("xcrun", "stapler", "staple", str(app))
        run("xcrun", "stapler", "validate", str(app))
        run("codesign", "--verify", "--deep", "--strict", "--verbose=2", str(app))
        run("spctl", "--assess", "--type", "execute", "--verbose=2", str(app))
        packaged = staging / archive.name
        run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", str(app), str(packaged))
        if digest(archive) != original_digest:
            raise RuntimeError("The release ZIP changed while waiting; refusing to overwrite it")
        packaged.replace(archive)
        archive.with_suffix(".zip.sha256").write_text(f"{digest(archive)}  {archive.name}\n")
    # Staple the adjacent app only if its executable matches the submitted build.
    # The archive above is already verified and ready to share independently.
    adjacent = archive.parent / "CyberDog.app"
    if adjacent.exists() and digest(adjacent / "Contents/MacOS/cyberdog") == executable_digest:
        run("codesign", "--verify", "--deep", "--strict", str(adjacent))
        run("xcrun", "stapler", "staple", str(adjacent))
        run("xcrun", "stapler", "validate", str(adjacent))
    print(f"Notarized, stapled, verified ZIP: {archive}", flush=True)


if __name__ == "__main__":
    main()
