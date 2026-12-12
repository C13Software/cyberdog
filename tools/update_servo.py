#!/usr/bin/env python3
"""Pin CyberDog and its networking patch to the newest published Servo release.

Requires Python 3.12+. Ordinary Cargo builds keep using the recorded revision;
release preparation runs this once and shares the resulting source/lockfile
with every platform build.
"""
import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import urllib.parse
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
UPSTREAM = "https://github.com/servo/servo"


def github_json(path):
    headers = {"Accept": "application/vnd.github+json", "User-Agent": "CyberDog-release"}
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = "Bearer " + token
    with urllib.request.urlopen(urllib.request.Request("https://api.github.com/" + path,
                                                       headers=headers), timeout=60) as response:
        return json.load(response)


def resolve_release(tag=None):
    endpoint = "repos/servo/servo/releases/"
    release = github_json(endpoint + ("tags/" + urllib.parse.quote(tag, safe="") if tag else "latest"))
    if release["draft"] or release["prerelease"]:
        raise ValueError("Choose a published, non-prerelease Servo tag")
    tag = release["tag_name"]
    obj = github_json("repos/servo/servo/git/ref/tags/" + urllib.parse.quote(tag, safe=""))["object"]
    for _ in range(8):
        if obj["type"] == "commit":
            break
        if obj["type"] != "tag":
            raise ValueError("Servo tag does not resolve to a commit")
        obj = github_json("repos/servo/servo/git/tags/" + obj["sha"])["object"]
    if obj["type"] != "commit" or not re.fullmatch(r"[0-9a-f]{40}", obj["sha"]):
        raise ValueError("Invalid Servo commit")
    return {"repository": UPSTREAM, "tag": tag, "revision": obj["sha"],
            "release_url": release["html_url"], "published_at": release["published_at"]}


def toml_value(value):
    """Encode the manifest's data types without a third-party Python dependency."""
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return str(value)
    if isinstance(value, list):
        return "[" + ", ".join(toml_value(v) for v in value) + "]"
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{json.dumps(k)} = {toml_value(v)}" for k, v in value.items()) + " }"
    raise TypeError(f"Unsupported TOML value: {type(value)}")


def dump_manifest(manifest):
    lines = []
    for key, value in manifest.items():
        if not isinstance(value, dict):
            lines.append(f"{json.dumps(key)} = {toml_value(value)}")
    for section, values in manifest.items():
        if isinstance(values, dict):
            lines.extend(["", f"[{json.dumps(section)}]"])
            lines.extend(f"{json.dumps(k)} = {toml_value(v)}" for k, v in values.items())
    result = "\n".join(lines).lstrip() + "\n"
    assert tomllib.loads(result) == manifest
    return result


def expand_manifest(source, revision):
    workspace = tomllib.loads((source / "Cargo.toml").read_text())["workspace"]
    component = source / "components/net"
    manifest = tomllib.loads((component / "Cargo.toml").read_text())
    for key, value in list(manifest["package"].items()):
        if isinstance(value, dict) and value.get("workspace"):
            manifest["package"][key] = copy.deepcopy(workspace["package"][key])

    def dependencies(table):
        for section in ("dependencies", "build-dependencies", "dev-dependencies"):
            for name, specification in list(table.get(section, {}).items()):
                if isinstance(specification, str):
                    continue
                specification = copy.deepcopy(specification)
                inherited = specification.pop("workspace", False)
                if inherited:
                    base = copy.deepcopy(workspace["dependencies"][name])
                    if isinstance(base, str):
                        base = {"version": base}
                    features = list(dict.fromkeys(base.get("features", []) + specification.get("features", [])))
                    base.update(specification)
                    if features:
                        base["features"] = features
                    specification = base
                if "path" in specification:
                    location = ((source if inherited else component) / specification["path"]).resolve()
                    if location != component.resolve():
                        if not location.is_relative_to(source.resolve()):
                            raise ValueError("Servo dependency path leaves its source tree")
                        package = tomllib.loads((location / "Cargo.toml").read_text())["package"]
                        version = package["version"]
                        if isinstance(version, dict):
                            version = workspace["package"]["version"]
                        specification.pop("path")
                        specification.update(git=UPSTREAM, rev=revision, version="=" + version)
                        if package["name"] != name:
                            specification["package"] = package["name"]
                table[section][name] = specification

    dependencies(manifest)
    for table in manifest.get("target", {}).values():
        dependencies(table)
    # Servo's workspace-only lint configuration is not part of this component.
    manifest.pop("lints", None)
    return manifest


def patch_redirect(source):
    original = "            url: request.url(),"
    replacement = "            url: request.current_url(),"
    if source.count(original) == 1 and replacement not in source:
        return source.replace(original,
            "            // CyberDog policy checks the current redirect destination.\n" + replacement), True
    if source.count(replacement) == 1 and original not in source:
        return source, False
    raise ValueError("Servo's request interception changed; review the redirect policy patch before releasing")


def update(root=ROOT, tag=None, skip_lock=False):
    release = resolve_release(tag)
    revision = release["revision"]
    print(f"Resolving Servo {release['tag']} ({revision})", flush=True)
    with tempfile.TemporaryDirectory(prefix="cyberdog-servo-") as temporary:
        temporary = Path(temporary)
        archive = temporary / "servo.tar.gz"
        request = urllib.request.Request(f"https://codeload.github.com/servo/servo/tar.gz/{revision}",
                                         headers={"User-Agent": "CyberDog-release"})
        with urllib.request.urlopen(request, timeout=120) as response, archive.open("wb") as output:
            shutil.copyfileobj(response, output)
        release["source_archive_sha256"] = hashlib.sha256(archive.read_bytes()).hexdigest()
        with tarfile.open(archive) as source_archive:
            # Servo's web-platform tests are large. Only the networking source,
            # workspace metadata and internal dependency manifests are needed.
            for member in source_archive:
                relative = member.name.partition("/")[2]
                if (relative in ("Cargo.toml", "rust-toolchain.toml", "LICENSE")
                        or relative.startswith("components/net/")
                        or relative.endswith("/Cargo.toml")):
                    source_archive.extract(member, temporary / "source", filter="data")
        source, = (temporary / "source").iterdir()
        toolchain = tomllib.loads((source / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
        if not re.fullmatch(r"\d+\.\d+\.\d+", toolchain):
            raise ValueError("Servo release must specify an exact stable Rust toolchain")
        release["rust_toolchain"] = toolchain
        manifest = expand_manifest(source, revision)
        release["version"] = manifest["package"]["version"]
        vendor = temporary / "servo-net"
        shutil.copytree(source / "components/net", vendor)
        interceptor = vendor / "request_interceptor.rs"
        content, patched = patch_redirect(interceptor.read_text())
        interceptor.write_text(content)
        release["redirect_patch_applied"] = patched
        (vendor / "Cargo.toml").write_text(
            f"# Generated from Servo {release['tag']} ({revision}) by tools/update_servo.py.\n"
            + dump_manifest(manifest))
        shutil.copy2(source / "LICENSE", vendor / "LICENSE")
        (vendor / "CYBERDOG-PATCH.md").write_text(
            f"# CyberDog networking patch\n\nSource: Servo [{release['tag']}]({release['release_url']}), "
            f"commit `{revision}`, `components/net`.\n\n"
            "Servo is licensed under MPL-2.0. Its license, source headers, and tests are retained.\n\n"
            + ("CyberDog changes `WebResourceRequest.url` from `request.url()` to\n"
               "`request.current_url()` so policy checks see each redirect destination\n"
               "before network access. This is the only Rust modification.\n\n" if patched else
               "Upstream already checks `request.current_url()`; no Rust patch is needed.\n\n")
            + "The component's workspace metadata and dependencies are expanded into its\n"
              "manifest. All Servo dependencies use the same exact Git revision.\n"
              "Regenerate this directory with `python3 tools/update_servo.py`.\n")
        application = root / "crates/cyberdog/Cargo.toml"
        original = application.read_text()
        updated, count = re.subn(
            r'(git\s*=\s*"https://github\.com/servo/servo",\s*rev\s*=\s*")[0-9a-f]{40}(")',
            lambda match: match[1] + revision + match[2], original)
        if count != 2:
            raise ValueError("Expected exactly the servo and servo-base dependency pins")
        # Finish validation before replacing any project files.
        tomllib.loads(updated)
        destination = root / "vendor/servo-net"
        if destination.exists():
            shutil.rmtree(destination)
        shutil.copytree(vendor, destination)
        application.write_text(updated)
        (root / "rust-toolchain.toml").write_text(
            f'[toolchain]\nchannel = "{toolchain}"\nprofile = "minimal"\ncomponents = ["rustfmt"]\n')
        (root / "SERVO.json").write_text(json.dumps(release, indent=2) + "\n")
    if not skip_lock:
        subprocess.run(["rustup", "toolchain", "install", toolchain, "--profile", "minimal"], cwd=root, check=True)
        subprocess.run(["cargo", "update", "--workspace"], cwd=root, check=True)
    print(f"Pinned Servo {release['tag']}; Rust {toolchain}. Run the build and tests before publishing.")
    return release


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="Reproduce a particular published Servo release instead of latest")
    parser.add_argument("--skip-lock", action="store_true", help="Let CI install Rust and update Cargo.lock in subsequent steps")
    args = parser.parse_args()
    update(tag=args.tag, skip_lock=args.skip_lock)


if __name__ == "__main__":
    main()
