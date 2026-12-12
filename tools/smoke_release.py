#!/usr/bin/env python3
"""Check a packaged executable outside the checkout using an isolated profile."""
import argparse
import http.server
import json
import os
from pathlib import Path
import queue
import secrets
import subprocess
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.request
import zipfile


def check_archive(archive, renderer=False):
    with tempfile.TemporaryDirectory(prefix="cyberdog-extracted-") as directory:
        directory = Path(directory)
        if archive.name.endswith(".zip"):
            if os.sys.platform == "darwin":
                subprocess.run(["ditto", "-x", "-k", str(archive.resolve()), str(directory)], check=True)
            else:
                with zipfile.ZipFile(archive) as bundle:
                    bundle.extractall(directory)
        else:
            with tarfile.open(archive) as bundle:
                bundle.extractall(directory, filter="data")
        candidates = list(directory.rglob("cyberdog.exe" if os.sys.platform == "win32" else "cyberdog"))
        binary, = [path for path in candidates if path.is_file()]
        resources = binary.parent.parent / "Resources" if os.sys.platform == "darwin" else binary.parent
        for required in ("LICENSE.txt", "SERVO.json", "ThirdPartyNotices/Servo-MPL-2.0.txt",
                         "ThirdPartyNotices/Servo.txt", "Sources/servo-net/request_interceptor.rs"):
            assert (resources / required).is_file(), f"Package missing {required}"
        smoke(binary, renderer)


def smoke(binary, renderer=False):
    binary = binary.resolve()
    subprocess.run([str(binary), "--version"], check=True, timeout=30)
    image_requested = threading.Event()
    image = (Path(__file__).resolve().parents[1] / "assets/images/linux/hicolor/16x16/apps/robot-dog.png").read_bytes()
    class Fixture(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path == "/dog.png":
                image_requested.set()
                body, content_type = image, "image/png"
            else:
                body = (b"<!doctype html><title>CyberDog release check</title>"
                        b"<h1>Packaged browser works</h1><script>window.untrusted = true;</script>"
                        b'<img src="/dog.png" width="64" height="64" alt="CyberDog fixture">'
                        b"<p>Local fixture loaded successfully.</p>")
                content_type = "text/html; charset=utf-8"
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    token = secrets.token_hex(32)
    log = []
    with tempfile.TemporaryDirectory(prefix="cyberdog-release-check-") as temporary:
        process = subprocess.Popen(
            [str(binary), "--headless" if renderer else "--api-only", "--temporary-profile", "--port", "0"],
            cwd=temporary, env=dict(os.environ, CYBERDOG_TOKEN=token,
                                   TMPDIR=temporary, TMP=temporary, TEMP=temporary,
                                   CYBERDOG_ACTIVITY_DIR=str(Path(temporary) / "activity")),
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")
        lines = queue.Queue()
        def collect():
            for line in process.stderr:
                log.append(line)
                lines.put(line)
        threading.Thread(target=collect, daemon=True).start()
        base = None
        def api(path, payload=None, authenticated=True):
            headers = {"Content-Type": "application/json"}
            if authenticated:
                headers["Authorization"] = "Bearer " + token
            request = urllib.request.Request(base + path, headers=headers,
                data=None if payload is None else json.dumps(payload).encode())
            with urllib.request.urlopen(request, timeout=30) as response:
                content = response.read()
                return json.loads(content) if response.headers.get_content_type() == "application/json" else content
        try:
            deadline = time.monotonic() + 90
            while base is None:
                if process.poll() is not None:
                    raise RuntimeError("Packaged browser exited during startup")
                if time.monotonic() > deadline:
                    raise TimeoutError("Packaged browser did not announce its API")
                try:
                    line = lines.get(timeout=0.2)
                except queue.Empty:
                    continue
                if "CyberDog API at " in line:
                    base = line.split("CyberDog API at ", 1)[1].strip()
            api("/health", authenticated=False)
            try:
                api("/capabilities", authenticated=False)
            except urllib.error.HTTPError as error:
                assert error.code == 401, error.code
            else:
                raise AssertionError("Unauthenticated API request was accepted")
            assert "navigate" in api("/capabilities")["structured"]
            api("/navigate", {"url": f"http://127.0.0.1:{server.server_port}/"})
            snapshot = api("/snapshot")
            assert "Packaged browser works" in json.dumps(snapshot), snapshot
            page = api("/page")
            assert "<script>" not in json.dumps(page), page
            if renderer:
                deadline = time.monotonic() + 60
                while True:
                    try:
                        screenshot = api("/screenshot")
                        assert isinstance(screenshot, bytes) and screenshot.startswith(b"\x89PNG\r\n\x1a\n")
                        assert len(screenshot) > 1024
                        assert image_requested.is_set(), "Renderer did not request the fixture image"
                        break
                    except (urllib.error.HTTPError, AssertionError):
                        if time.monotonic() > deadline:
                            raise
                        time.sleep(0.25)
            api("/shutdown", {})
            assert process.wait(timeout=30) == 0
            assert not list(Path(temporary).glob(f"cyberdog-session-{process.pid}-*")), "Temporary profile was not removed"
            print("Packaged startup, authentication, navigation, cleanup and shutdown passed"
                  + ("; renderer screenshot passed" if renderer else ""))
        except BaseException:
            print("".join(log[-80:]))
            raise
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=15)
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="?")
    parser.add_argument("--archive", type=Path)
    parser.add_argument("--renderer", action="store_true")
    args = parser.parse_args()
    if args.archive:
        check_archive(args.archive, args.renderer)
    elif args.binary:
        smoke(args.binary, args.renderer)
    else:
        parser.error("Provide a binary or --archive")
