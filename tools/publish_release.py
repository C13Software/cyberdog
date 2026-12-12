#!/usr/bin/env python3
"""Publish a complete, verified release after all native builds have passed."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tarfile

def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def verify_tag(repository, tag, revision):
    reference = subprocess.run(["gh", "api", f"repos/{repository}/git/ref/tags/{tag}"],
                               text=True, capture_output=True)
    if reference.returncode:
        if "HTTP 404" in reference.stderr:
            return  # A new tag will be created at the recorded application commit.
        raise RuntimeError(reference.stderr)
    obj = json.loads(reference.stdout)["object"]
    for _ in range(8):
        if obj["type"] != "tag":
            break
        obj = json.loads(gh("api", f"repos/{repository}/git/tags/{obj['sha']}"))["object"]
    if obj["type"] != "commit" or obj["sha"] != revision:
        raise ValueError("The existing release tag points to different source; choose a new tag or build its exact commit")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    tag = os.environ["RELEASE_TAG"]
    version = tag.removeprefix("v")
    expected = [f"CyberDog-{version}-{suffix}" for suffix in (
        "source.tar.gz", "macOS-arm64.zip", "macOS-x86_64.zip", "Windows-x86_64.zip", "Linux-x86_64.tar.gz")]
    assets = []
    for name in expected:
        archive = args.directory / name
        digest = Path(str(archive) + ".sha256")
        with archive.open("rb") as source:
            actual = hashlib.file_digest(source, "sha256").hexdigest()
        if digest.read_text().strip() != f"{actual}  {name}":
            raise ValueError(f"Checksum does not match {name}")
        assets.extend([str(archive), str(digest)])
    with tarfile.open(args.directory / expected[0]) as source:
        info = json.load(source.extractfile("cyberdog/BUILD-INFO.json"))
    if info["tag"] != tag or info["cyberdog_revision"] != os.environ["GITHUB_SHA"]:
        raise ValueError("Prepared source does not match this release run")
    verify_tag(os.environ["GH_REPO"], tag, info["cyberdog_revision"])
    servo = info["servo"]
    notes = args.directory / "release-notes.md"
    notes.write_text(
        f"CyberDog {version}: a calmer web, with people and agents in the same browser.\n\n"
        "Built-in page cleanup and ad/tracker blocking, JavaScript site controls, tabs and bookmarks, "
        "and authenticated MCP/API access for your agents.\n\n"
        "### Downloads\n\n"
        "- **Windows x64:** extract the complete ZIP and open `cyberdog.exe`.\n"
        "- **macOS 13+:** choose Apple Silicon (`arm64`) or Intel (`x86_64`), unzip, and copy `CyberDog.app` to Applications.\n"
        "- **Linux x64:** built on Ubuntu 24.04; extract and run `./cyberdog`. See `RUNNING.txt` for runtime packages.\n\n"
        "These are preview builds. macOS apps are ad-hoc signed and not notarized; Windows binaries are unsigned. "
        "Desktop behavior on Windows and Linux still needs broader testing. CI checks the native build, packaged startup, "
        "API authentication, page loading and shutdown; macOS and Linux also run a renderer screenshot check.\n\n"
        "### Source and licenses\n\n"
        f"Built from CyberDog `{info['cyberdog_revision']}` with **[Servo {servo['tag']}]({servo['release_url']})**, "
        f"revision `{servo['revision']}`, using Rust {servo['rust_toolchain']}.\n\n"
        "The `source.tar.gz` asset is the exact prepared source, including the refreshed Servo pin and Cargo.lock. "
        "GitHub's automatic source links contain the tagged repository before release preparation. "
        "Every archive has a SHA-256 file and includes license notices and the modified Servo networking source. "
        "CyberDog's original code is MIT; Servo is MPL-2.0. Thank you to the Servo team and contributors for their awesome project! "
        "Thanks also to [Martin Dvorak (jezek2)](https://www.fixbrowser.org/), creator of FixBrowser, FixProxy and FixScript, "
        "for the page-fix scripts and runtime. Their original licenses and notices are included.\n")
    existing = subprocess.run(["gh", "release", "view", tag, "--json", "isDraft,targetCommitish"],
                              text=True, capture_output=True)
    if existing.returncode == 0:
        release = json.loads(existing.stdout)
        if not release["isDraft"] or release["targetCommitish"] != info["cyberdog_revision"]:
            raise ValueError("Refusing to modify an existing public release or unrelated draft")
    else:
        gh("release", "create", tag, "--target", info["cyberdog_revision"], "--draft",
           "--title", f"CyberDog {version}", "--notes-file", str(notes))
    gh("release", "upload", tag, *assets, "--clobber")
    print(gh("release", "edit", tag, "--draft=false", "--prerelease=" + str("-" in version).lower(),
             "--notes-file", str(notes)))
    print(gh("release", "view", tag, "--json", "url", "--jq", ".url"))


if __name__ == "__main__":
    main()
