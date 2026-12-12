#!/usr/bin/env python3
"""Repeatable API-only startup, workload, memory and shutdown benchmark.
Uses only the standard library, an isolated profile and a local HTTP fixture.
"""
import argparse
import html
import http.server
import json
import os
from pathlib import Path
import queue
import secrets
import statistics
import subprocess
import tempfile
import threading
import time
import urllib.parse
import urllib.request


def summary(samples):
    ordered = sorted(samples)
    return {"count": len(samples), "median_ms": statistics.median(ordered),
            "p95_ms": ordered[min(len(ordered)-1, int(len(ordered)*.95))], "max_ms": max(ordered)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/debug/cyberdog")
    parser.add_argument("--iterations", type=int, default=8)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not 1 <= args.iterations <= 100:
        parser.error("iterations must be between 1 and 100")
    binary = Path(args.binary).resolve()
    rows = "<p>A deterministic article row for measuring document parsing and retained history.</p>" * 2400
    class Fixture(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass
        def do_GET(self):
            content = "<form method='post' action='/search'><input name='q'><button>Search</button></form>"
            if self.path.startswith("/large"):
                content += rows
            self.respond("Benchmark fixture", content)
        def do_POST(self):
            body = self.rfile.read(int(self.headers.get("Content-Length", "0"))).decode()
            fields = urllib.parse.parse_qs(body)
            term = fields.get("q", [""])[0]
            self.respond("Result " + term, "<p>" + html.escape(term) + "</p>")
        def respond(self, title, content):
            body = ("<!doctype html><meta charset='utf-8'><title>" + html.escape(title) + "</title>" + content).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
    fixture = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    threading.Thread(target=fixture.serve_forever, daemon=True).start()
    fixture_url = "http://127.0.0.1:%d" % fixture.server_port
    with tempfile.TemporaryDirectory(prefix="cyberdog-benchmark-") as temporary:
        env = os.environ.copy()
        env["TMPDIR"] = temporary
        token = secrets.token_hex(24)
        env["CYBERDOG_TOKEN"] = token
        started = time.perf_counter()
        process = subprocess.Popen([str(binary), "--api-only", "--temporary-profile", "--port", "0"],
                                   env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        lines = queue.Queue()
        logs = []
        def read_logs():
            for line in process.stderr:
                logs.append(line.rstrip())
                lines.put(line)
        threading.Thread(target=read_logs, daemon=True).start()
        rss = []
        stop_sample = threading.Event()
        def sample():
            while not stop_sample.is_set() and process.poll() is None:
                result = subprocess.run(["ps", "-o", "rss=", "-p", str(process.pid)], capture_output=True, text=True)
                try:
                    rss.append(int(result.stdout.strip()) * 1024)
                except ValueError:
                    pass
                stop_sample.wait(.1)
        sampler = threading.Thread(target=sample, daemon=True)
        sampler.start()
        try:
            deadline = time.monotonic() + 30
            base = None
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise RuntimeError("CyberDog exited during startup: " + "\n".join(logs))
                try:
                    line = lines.get(timeout=.1)
                except queue.Empty:
                    continue
                if line.startswith("CyberDog API at "):
                    base = line.split(" at ", 1)[1].strip()
                    break
            if base is None:
                raise RuntimeError("CyberDog API did not start within 30 seconds")
            def call(path, body=None, method=None):
                data = None if body is None else json.dumps(body).encode()
                req = urllib.request.Request(base+path, data=data, method=method,
                    headers={"Content-Type":"application/json", "x-cyberdog-token": token})
                tick = time.perf_counter()
                with urllib.request.urlopen(req, timeout=30) as response:
                    value = json.load(response)
                return value, (time.perf_counter()-tick)*1000
            call("/health")
            startup_ms = (time.perf_counter()-started)*1000
            caps, _ = call("/capabilities")
            assert caps["renderer_available"] is False
            cold, cold_ms = call("/navigate", {"url":fixture_url+"/small"})
            assert cold["status"] == 200
            timings = {key:[] for key in ["small_navigation", "large_navigation", "snapshot", "form_post"]}
            for index in range(args.iterations):
                for kind in ["small", "large"]:
                    page, ms = call("/navigate", {"url":fixture_url+"/"+kind+"?n="+str(index)})
                    assert page["status"] == 200
                    timings[kind+"_navigation"].append(ms)
                snapshot, ms = call("/snapshot")
                assert "deterministic article" in snapshot["text"]
                timings["snapshot"].append(ms)
                metrics, _ = call("/metrics")
                result, ms = call("/forms", {"generation":metrics["generation"], "url":fixture_url+"/search",
                    "method":"POST", "content_type":"application/x-www-form-urlencoded",
                    "body":urllib.parse.urlencode({"q":"apple vision pro"})})
                assert result["title"] == "Result apple vision pro" and result["post_result"]
                timings["form_post"].append(ms)
            settings, _ = call("/settings")
            assert settings["history_entries"] <= settings["options"]["history_entries_per_tab"]
            shutdown_start = time.perf_counter()
            call("/shutdown", {})
            process.wait(timeout=20)
            shutdown_ms = (time.perf_counter()-shutdown_start)*1000
            assert process.returncode == 0, "Shutdown failed: " + "\n".join(logs)
            assert not list(Path(temporary).glob("cyberdog-session-*")), "Temporary profile was not removed"
            report = {
                "binary":str(binary), "platform":os.uname().sysname + " " + os.uname().machine,
                "mode":"API-only; no Servo renderer", "startup_to_health_ms":startup_ms,
                "cold_navigation_ms":cold_ms, "shutdown_ms":shutdown_ms,
                "workloads":{name:summary(values) for name, values in timings.items()},
                "sampled_peak_rss_bytes":max(rss) if rss else None,
                "rss_samples":len(rss), "retained_history":settings,
                "temporary_profile_removed":True,
                "scope":"Local fixture; debug/release depends on binary. RSS sampled every 100 ms; not a hard maximum. No claim about arbitrary websites or GPU memory.",
            }
            output = json.dumps(report, indent=2)
            print(output)
            if args.output:
                args.output.parent.mkdir(parents=True, exist_ok=True)
                args.output.write_text(output+"\n")
        finally:
            stop_sample.set()
            sampler.join(timeout=2)
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
            fixture.shutdown()
            fixture.server_close()

if __name__ == "__main__":
    main()
