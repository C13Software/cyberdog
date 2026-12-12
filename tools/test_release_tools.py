"""Regression checks for release pinning, patch preservation and source licenses."""
import json
import hashlib
from pathlib import Path
import tempfile
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zipfile

import bootstrap_windows
import package_release
import release_support
from prepare_release import build_matrix, release_version
from publish_release import verify_tag
from update_servo import dump_manifest, expand_manifest, patch_redirect, resolve_release


class ServoUpdateTests(unittest.TestCase):
    def test_redirect_patch_is_exact_and_refuses_changed_hooks(self):
        source = "before\n            url: request.url(),\nafter\n"
        updated, changed = patch_redirect(source)
        self.assertTrue(changed)
        self.assertIn("url: request.current_url(),", updated)
        self.assertEqual(patch_redirect(updated), (updated, False))
        for invalid in ("url: unknown(),", source + source):
            with self.assertRaises(ValueError):
                patch_redirect(invalid)

    def test_annotated_tag_resolves_to_immutable_commit(self):
        commit = "c" * 40
        responses = [dict(draft=False, prerelease=False, tag_name="v1.2.3", html_url="release", published_at="now"),
                     {"object": {"type": "tag", "sha": "a" * 40}},
                     {"object": {"type": "commit", "sha": commit}}]
        with patch("update_servo.github_json", side_effect=responses):
            result = resolve_release()
        self.assertEqual(result["revision"], commit)
        self.assertEqual(result["tag"], "v1.2.3")

    def test_prerelease_is_rejected(self):
        with patch("update_servo.github_json", return_value={"draft": False, "prerelease": True}):
            with self.assertRaises(ValueError):
                resolve_release("v2-preview")

    def test_workspace_expansion_preserves_features_aliases_and_targets(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "components/net").mkdir(parents=True)
            (root / "components/base").mkdir()
            (root / "Cargo.toml").write_text('''
[workspace.package]
version = "1.2.3"
license = "MPL-2.0"
[workspace.dependencies]
base_alias = { path = "components/base", features = ["one"] }
external = "2"
''')
            (root / "components/base/Cargo.toml").write_text('''
[package]
name = "servo-base"
version.workspace = true
''')
            (root / "components/net/Cargo.toml").write_text('''
[package]
name = "servo-net"
version.workspace = true
license.workspace = true
[dependencies]
base_alias = { workspace = true, features = ["two", "one"] }
[target.'cfg(windows)'.dependencies]
external = { workspace = true, optional = true }
[dev-dependencies]
servo-net = { path = "." }
[lints]
workspace = true
''')
            manifest = expand_manifest(root, "b" * 40)
            self.assertEqual(manifest["package"]["license"], "MPL-2.0")
            base = manifest["dependencies"]["base_alias"]
            self.assertEqual(base["features"], ["one", "two"])
            self.assertEqual(base["package"], "servo-base")
            self.assertEqual(base["version"], "=1.2.3")
            self.assertNotIn("path", base)
            self.assertEqual(manifest["dev-dependencies"]["servo-net"]["path"], ".")
            self.assertEqual(manifest["target"]["cfg(windows)"]["dependencies"]["external"],
                             {"version": "2", "optional": True})
            self.assertEqual(tomllib.loads(dump_manifest(manifest)), manifest)


class ReleaseTests(unittest.TestCase):
    def test_windows_archive_has_stable_name_runtime_and_dependency_check(self):
        for dependency in ("KERNEL32.dll", "unbundled.dll"):
            with self.subTest(dependency=dependency), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                (root / "target/release").mkdir(parents=True)
                (root / "target/release/cyberdog.exe").write_bytes(b"executable fixture")
                runtime = root / "redist/x64/Microsoft.VC143.CRT"
                runtime.mkdir(parents=True)
                (runtime / "vcruntime140.dll").write_bytes(b"runtime fixture")
                (root / "Windows/System32").mkdir(parents=True)
                (root / "Windows/System32/KERNEL32.dll").touch()
                version = "0.1.0-preview.1"
                name = f"CyberDog-{version}-Windows-x86_64"
                output = root / "dist"
                with patch.object(package_release, "ROOT", root), \
                     patch.object(package_release, "sys", SimpleNamespace(platform="win32")), \
                     patch("sys.argv", ["package_release.py", "--version", version, "--output-dir", str(output)]), \
                     patch.object(package_release, "cargo_metadata", return_value={"packages": []}), \
                     patch.object(package_release.subprocess, "check_output", side_effect=[
                         "host: x86_64-pc-windows-msvc\n", f"  vcruntime140.dll\n  {dependency}\n"]), \
                     patch.dict(package_release.os.environ, {"VCToolsRedistDir": str(root / "redist"),
                                                            "SystemRoot": str(root / "Windows")}):
                    if dependency == "unbundled.dll":
                        with self.assertRaisesRegex(RuntimeError, "must be bundled"):
                            package_release.main()
                        continue
                    package_release.main()
                archive = output / f"{name}.zip"
                self.assertTrue(Path(str(archive) + ".sha256").is_file())
                with zipfile.ZipFile(archive) as bundle:
                    self.assertIn(f"{name}/cyberdog.exe", bundle.namelist())
                    self.assertIn(f"{name}/vcruntime140.dll", bundle.namelist())
                    self.assertIn(f"{name}/ThirdPartyNotices/FixBrowser.txt", bundle.namelist())

    def test_existing_tag_must_identify_the_built_source(self):
        reference = SimpleNamespace(returncode=0, stdout=json.dumps({"object": {"type": "commit", "sha": "a" * 40}}))
        with patch("publish_release.subprocess.run", return_value=reference):
            verify_tag("example/browser", "v0.1.0", "a" * 40)
            with self.assertRaisesRegex(ValueError, "different source"):
                verify_tag("example/browser", "v0.1.0", "b" * 40)

    def test_new_tag_is_allowed_but_network_errors_are_not_ignored(self):
        for error, allowed in (("Not Found (HTTP 404)", True), ("Server Error (HTTP 500)", False)):
            with patch("publish_release.subprocess.run", return_value=SimpleNamespace(returncode=1, stderr=error)):
                if allowed:
                    verify_tag("example/browser", "v0.1.0", "a" * 40)
                else:
                    with self.assertRaises(RuntimeError):
                        verify_tag("example/browser", "v0.1.0", "a" * 40)

    def test_partial_platform_checks_cannot_publish(self):
        self.assertEqual(len(build_matrix("all", publish=True)["include"]), 4)
        self.assertEqual(build_matrix("windows")["include"][0]["target"], "x86_64-pc-windows-msvc")
        with self.assertRaises(ValueError):
            build_matrix("windows", publish=True)

    def test_windows_bootstrap_verifies_archive_before_installing(self):
        for valid in (True, False):
            with self.subTest(valid=valid), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                archive = root / "tools.zip"
                with zipfile.ZipFile(archive, "w") as bundle:
                    bundle.writestr("moztools-4.0/msys2/usr/bin/sh.exe", b"test fixture")
                digest = hashlib.sha256(archive.read_bytes()).hexdigest() if valid else "0" * 64
                with patch.object(bootstrap_windows, "ROOT", root), \
                     patch.object(bootstrap_windows, "URL", archive.as_uri()), \
                     patch.object(bootstrap_windows, "SHA256", digest), \
                     patch.object(bootstrap_windows, "sys", SimpleNamespace(platform="win32")), \
                     patch.dict(bootstrap_windows.os.environ, {"GITHUB_ENV": ""}):
                    if valid:
                        bootstrap_windows.main()
                    else:
                        with self.assertRaisesRegex(ValueError, "checksum"):
                            bootstrap_windows.main()
                installed = root / "target/dependencies/moztools/4.0/msys2/usr/bin/sh.exe"
                self.assertEqual(installed.is_file(), valid)

    def test_version_rejects_mismatches_and_unsafe_names(self):
        self.assertEqual(release_version("v0.1.0-preview.1", "0.1.0"), "0.1.0-preview.1")
        for tag in ("v0.2.0", "0.1.0", "v0.1.0/../../secret", "v0.1.0; echo bad"):
            with self.assertRaises(ValueError):
                release_version(tag, "0.1.0")

    def test_distributions_include_modified_mpl_source_and_credits(self):
        with tempfile.TemporaryDirectory() as temporary:
            destination = Path(temporary) / "package"
            release_support.copy_notices(destination, {"packages": []})
            self.assertIn("Mozilla Public License", (destination / "ThirdPartyNotices/Servo-MPL-2.0.txt").read_text())
            self.assertIn("request.current_url()", (destination / "Sources/servo-net/request_interceptor.rs").read_text())
            self.assertIn("Martin Dvorak", (destination / "ThirdPartyNotices/FixBrowser.txt").read_text())
            self.assertEqual(json.loads((destination / "SERVO.json").read_text())["revision"],
                             json.loads((release_support.ROOT / "SERVO.json").read_text())["revision"])


if __name__ == "__main__":
    unittest.main()
