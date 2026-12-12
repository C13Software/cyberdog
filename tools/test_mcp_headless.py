#!/usr/bin/env python3
"""Exercise the real stdio MCP bridge and renderer in an isolated headless profile."""
import argparse
import base64
import contextlib
import http.server
import json
import os
from pathlib import Path
import queue
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
HTML = b'''<!doctype html><title>MCP fixture</title><style>body {padding:30px}</style>
<form action=/submit><label>Name<input name=person></label>
<label>Month<select name=month><option value=1>January</option><option value=6>June</option></select></label>
<button type=submit>Submit</button></form><a href=/next>Next page</a>'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default=str(ROOT / "target/release/cyberdog"))
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--managed", action="store_true", help="Use native --mcp --headless and verify owned-session cleanup")
    mode.add_argument("--visible", action="store_true", help="Attach native MCP to an isolated visible browser")
    mode.add_argument("--python-adapter", action="store_true", help="Test the older Python adapter instead")
    parser.add_argument("--terminate-managed", action="store_true", help="Also exercise lifetime-pipe cleanup after bridge termination")
    parser.add_argument("--monitor", action="store_true", help="Verify a separate API host can see this session's live and retained activity")
    args = parser.parse_args()
    if args.terminate_managed and not args.managed:
        parser.error("--terminate-managed requires --managed")
    submissions = []
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_): pass
        def do_GET(self):
            if self.path.startswith("/submit"):
                submissions.append(self.path)
            body = b"<title>Next page</title><h1>Next page</h1>" if self.path == "/next" else HTML
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        def do_POST(self):
            submissions.append(self.path)
            self.send_response(200)
            self.end_headers()
    http_server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=http_server.serve_forever, daemon=True).start()
    token = secrets.token_hex(32)
    env = dict(os.environ, CYBERDOG_TOKEN=token)
    env.pop("CYBERDOG_TOKEN_FILE", None)
    fixture = f"http://127.0.0.1:{http_server.server_port}/fixture"
    browser, bridge = None, None
    def stop(process):
        if process.poll() is None:
            if process.stdin is not None and not process.stdin.closed:
                process.stdin.close()
                try:
                    process.wait(timeout=8)
                    return
                except subprocess.TimeoutExpired:
                    pass
            process.terminate()
            try: process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    try:
        with tempfile.TemporaryDirectory(prefix="cyberdog-mcp-test-") as directory, contextlib.ExitStack() as cleanup:
            env["CYBERDOG_ACTIVITY_DIR"] = str(Path(directory) / "activity")
            with open(Path(directory) / "browser.log", "w+") as log:
                binary = str(Path(args.binary).resolve())
                monitor_port = None
                monitor_key = secrets.token_hex(32)
                if args.monitor:
                    monitor_log = cleanup.enter_context(open(Path(directory) / "monitor.log", "w+"))
                    monitor = subprocess.Popen([binary,"--api-only","--profile",str(Path(directory)/"monitor-profile"),"--port","0"],
                                               stdout=subprocess.DEVNULL,stderr=monitor_log,env=dict(env,CYBERDOG_TOKEN=monitor_key))
                    cleanup.callback(stop,monitor)
                    deadline=time.monotonic()+20
                    while time.monotonic()<deadline and monitor_port is None:
                        assert monitor.poll() is None
                        for line in (Path(directory)/"monitor.log").read_text().splitlines():
                            if "CyberDog API at " in line: monitor_port=line.rsplit(":",1)[1].strip()
                        if monitor_port is None: time.sleep(.1)
                    assert monitor_port
                def monitor_activity():
                    request=urllib.request.Request(f"http://127.0.0.1:{monitor_port}/activity?limit=500",headers={"Authorization":"Bearer "+monitor_key})
                    with urllib.request.urlopen(request,timeout=5) as response: return json.load(response)
                if args.managed:
                    env.pop("CYBERDOG_TOKEN", None)
                    env["TMPDIR"] = directory
                    bridge_command = [binary, "--mcp", "--headless"]
                else:
                    browser_command = [binary, "--enable-mcp", "--profile", str(Path(directory) / "profile"), "--port", "0"]
                    if not args.visible:
                        browser_command.append("--headless")
                    browser = subprocess.Popen(browser_command, stdout=subprocess.DEVNULL, stderr=log, env=env)
                    cleanup.callback(stop, browser)
                    deadline, port = time.monotonic() + 30, None
                    while port is None and time.monotonic() < deadline:
                        assert browser.poll() is None, "Browser exited"
                        for line in (Path(directory) / "browser.log").read_text().splitlines():
                            if "CyberDog API at " in line:
                                port = line.rsplit(":", 1)[1].strip()
                        if port is None: time.sleep(.1)
                    assert port, "No API port announcement"
                    bridge_command = ([sys.executable, str(ROOT / "tools/cyberdog_mcp.py")] if args.python_adapter else [binary, "--mcp"]) + ["--port", port]
                bridge = subprocess.Popen(bridge_command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, text=True, env=env)
                cleanup.callback(stop, bridge)
                replies = queue.Queue()
                def read_replies():
                    for line in bridge.stdout:
                        replies.put(json.loads(line))
                reader = threading.Thread(target=read_replies, daemon=True)
                reader.start()
                identifier = 0
                def rpc(method, params):
                    nonlocal identifier
                    identifier += 1
                    bridge.stdin.write(json.dumps({"jsonrpc": "2.0", "id": identifier, "method": method, "params": params}) + "\n")
                    bridge.stdin.flush()
                    reply = replies.get(timeout=35)
                    assert reply["id"] == identifier and "error" not in reply, reply
                    return reply["result"]
                def tool(name, **arguments):
                    result = rpc("tools/call", {"name": "cyberdog_" + name, "arguments": arguments})
                    assert not result.get("isError"), result
                    return result
                def observe(title):
                    deadline = time.monotonic() + 20
                    while time.monotonic() < deadline:
                        result = rpc("tools/call", {"name": "cyberdog_observe", "arguments": {}})
                        if not result.get("isError") and result["structuredContent"]["title"] == title:
                            return result["structuredContent"]
                        time.sleep(.1)
                    raise AssertionError("Rendered page did not settle: " + str(result))
                rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "headless-test", "version": "1"}})
                bridge.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
                bridge.stdin.flush()
                assert len(rpc("tools/list", {})["tools"]) >= 50
                tool("navigate", url=fixture)
                observation = observe("MCP fixture")
                assert observation["headless"] == (not args.visible)
                for name, value in [("person", "Alex Morgan"), ("month", "6")]:
                    # A visible window can receive focus/layout changes during startup.
                    # Re-observe after the explicit stale guard; never replay an action
                    # against the rejected snapshot or retry other failures.
                    for attempt in range(3):
                        observation = observe("MCP fixture")
                        element = next(e for e in observation["elements"] if e["name"] == name)
                        if element["value"] == value:
                            break
                        result = rpc("tools/call", {"name": "cyberdog_set", "arguments": {
                            "snapshot_id": observation["snapshot_id"], "element_id": element["id"], "value": value}})
                        if not result.get("isError"):
                            break
                        message = " ".join(c.get("text", "") for c in result.get("content", []))
                        assert "HTTP 409" in message and "Stale snapshot or human input" in message, result
                        assert attempt < 2, result
                        time.sleep(.25)
                    verified = observe("MCP fixture")
                    assert next(e for e in verified["elements"] if e["name"] == name)["value"] == value
                shot = tool("observe", screenshot=True)
                png = base64.b64decode(shot["content"][1]["data"])
                observation = shot["structuredContent"]
                assert png.startswith(b"\x89PNG\r\n\x1a\n")
                assert int.from_bytes(png[16:20], "big") == observation["viewport"]["image_width"]
                link = next(e for e in observation["elements"] if e["tag"] == "a" and e["label"] == "Next page")
                bounds = link["bounds"]
                tool("click", snapshot_id=observation["snapshot_id"], x=bounds["x"] + bounds["width"] / 2,
                     y=bounds["y"] + bounds["height"] / 2)
                observe("Next page")
                assert not submissions, submissions
                activity=tool("activity",limit=500)["structuredContent"]
                assert any(e["operation"]=="cyberdog_set" and e["outcome"]=="ok" for e in activity["entries"])
                if args.monitor:
                    shared=monitor_activity()
                    assert any(e["operation"]=="cyberdog_set" and e["mode"]==("visible" if args.visible else "headless") for e in shared["entries"])
                if args.terminate_managed:
                    bridge.terminate()
                else:
                    bridge.stdin.close()
                bridge.wait(timeout=20)
                if args.managed:
                    port = next(line.rsplit(":", 1)[1].strip() for line in (Path(directory) / "browser.log").read_text().splitlines() if "CyberDog API at " in line)
                    deadline = time.monotonic() + 10
                    while time.monotonic() < deadline:
                        try:
                            with socket.create_connection(("127.0.0.1", int(port)), timeout=.2):
                                pass
                        except OSError:
                            if not list(Path(directory).glob("cyberdog-session-*")):
                                break
                        time.sleep(.1)
                    else:
                        raise AssertionError("Owned browser or temporary profile survived disconnect")
                else:
                    # Disconnecting an attached agent must leave the browser alive.
                    assert browser.poll() is None
                    request = urllib.request.Request(f"http://127.0.0.1:{port}/shutdown", data=b"", headers={"Authorization":"Bearer "+token})
                    with urllib.request.urlopen(request, timeout=5): pass
                    browser.wait(timeout=20)
                raw="".join(p.read_text() for p in (Path(directory)/"activity").glob("*.jsonl"))
                assert "Alex Morgan" not in raw and token not in raw and monitor_key not in raw
                assert "cyberdog_set" in raw
                if args.monitor:
                    retained=monitor_activity()
                    assert any(e["operation"]=="Session closed" and e["mode"]==("visible" if args.visible else "headless") for e in retained["entries"])
                    request=urllib.request.Request(f"http://127.0.0.1:{monitor_port}/shutdown",data=b"",headers={"Authorization":"Bearer "+monitor_key})
                    with urllib.request.urlopen(request,timeout=5): pass
                    monitor.wait(timeout=10)
                    print("PASS separate-process activity monitor: live calls, retained after session cleanup, private field/key redaction")
                print("PASS", "managed" if args.managed else "attached", "visible" if args.visible else "headless",
                      "MCP: discovery, navigation, text/select filling, PNG snapshot, coordinate click, verification, disconnect cleanup; zero submissions")
    finally:
        for process in (bridge, browser):
            if process is not None:
                stop(process)
        http_server.shutdown()
        http_server.server_close()


if __name__ == "__main__":
    main()
