#!/usr/bin/env python3
"""Protocol, HTTP transport and catalog regression checks; no user browser needed."""
import base64
import http.server
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import unittest

from cyberdog_commands import TOOLS, catalog, reference
from cyberdog_mcp import BrowserAPI, ProtocolError, Server, validate

ROOT = Path(__file__).resolve().parent.parent
TOKEN = "test-only-mcp-token"
PNG = b"\x89PNG\r\n\x1a\nfixture"


class FakeAPI:
    token = TOKEN

    def call(self, name, args):
        raise AssertionError("Unexpected browser mutation")


class ProtocolTests(unittest.TestCase):
    def setUp(self):
        self.server = Server(FakeAPI())

    def call(self, method, params=None, identifier=1):
        return self.server.dispatch({"jsonrpc": "2.0", "id": identifier, "method": method, "params": params or {}})

    def initialize(self):
        result = self.call("initialize", {"protocolVersion": "2099-01-01", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}})
        self.assertEqual(result["protocolVersion"], "2025-06-18")
        self.server.dispatch({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def test_lifecycle_discovery_and_resources(self):
        with self.assertRaises(ProtocolError):
            self.call("tools/list")
        self.initialize()
        tools = self.call("tools/list")["tools"]
        self.assertEqual(len({t["name"] for t in tools}), len(TOOLS))
        self.assertTrue(all("http" not in t for t in tools))
        self.assertEqual(self.call("ping"), {})
        for resource in self.call("resources/list")["resources"]:
            self.assertTrue(self.call("resources/read", {"uri": resource["uri"]})["contents"][0]["text"])
        with self.assertRaises(ProtocolError):
            self.call("tools/call", {"name": "unknown"})

    def test_wire_errors_and_notifications_keep_stream_alive(self):
        wire = b'not-json\n[]\n{"jsonrpc":"2.0","method":"notifications/cancelled"}\n{"jsonrpc":"2.0","id":3,"method":"ping"}\n'
        output = io.StringIO()
        self.server.serve(io.BytesIO(wire), output)
        replies = [json.loads(line) for line in output.getvalue().splitlines()]
        self.assertEqual([r["id"] for r in replies], [None, None, 3])
        self.assertEqual(replies[0]["error"]["code"], -32700)
        self.assertEqual(replies[1]["error"]["code"], -32600)
        self.assertEqual(replies[2]["result"], {})

    def test_action_schema_rejects_ambiguous_or_malformed_input(self):
        by_name = {t["name"]: t["inputSchema"] for t in TOOLS}
        for name, arguments in [
            ("set", {"snapshot_id": 1, "element_id": "e1", "value": "x", "checked": True}),
            ("set", {"snapshot_id": 1, "element_id": "e1"}),
            ("click", {"snapshot_id": 1, "element_id": "e1", "x": 1}),
            ("click", {"snapshot_id": 1, "x": 1}),
            ("click", {"snapshot_id": True, "element_id": "e1"}),
            ("move", {"snapshot_id": 1, "x": float("nan"), "y": 2}),
            ("scroll", {"snapshot_id": 1, "x": 1}),
            ("key", {"snapshot_id": 1, "key": "Invalid"}),
            ("navigate", {"url": "https://example.com", "token": "leak"}),
            ("save_settings", {"search_engine": "google"}),
        ]:
            with self.subTest(name=name, arguments=arguments), self.assertRaises(ValueError):
                validate(arguments, by_name["cyberdog_" + name])
        for name, arguments in [
            ("set", {"snapshot_id": 1, "element_id": "e1", "checked": False}),
            ("set", {"snapshot_id": 1, "element_id": "e1", "values": []}),
            ("click", {"snapshot_id": 1, "element_id": "e1"}),
            ("click", {"snapshot_id": 1, "x": 1, "y": 2}),
            ("scroll", {"snapshot_id": 1, "delta_y": 500}),
        ]:
            validate(arguments, by_name["cyberdog_" + name])

    def test_exports_match_catalog(self):
        self.assertEqual(json.loads((ROOT / "docs/agent-commands.json").read_text()), catalog())
        self.assertEqual((ROOT / "docs/AGENT_COMMANDS.md").read_text(), reference())

    def test_catalog_covers_every_http_path_except_aliases_and_events(self):
        import re
        source = (ROOT / "crates/api/src/lib.rs").read_text().split("fn put_delete_bookmark")[0]
        paths = set(re.findall(r'\.route\(\s*"([^"]+)"', source))
        known = {t["http"]["path"] for t in TOOLS} | {"/forms/set", "/elements", "/ws", "/mcp"}
        self.assertEqual(paths, known)


class HTTPTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.requests = []
        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                self.handle_request()

            do_POST = do_PUT = do_DELETE = do_PATCH = do_GET

            def handle_request(self):
                length = int(self.headers.get("Content-Length", 0))
                body = json.loads(self.rfile.read(length)) if length else None
                cls.requests.append((self.command, self.path, body, self.headers.get("Authorization")))
                code, mime, headers = 200, "application/json", {}
                if self.headers.get("Authorization") != "Bearer " + TOKEN:
                    code, value = 401, {"error": "unauthorized"}
                elif self.path == "/screenshot":
                    mime, value, headers = "image/png", PNG, {"X-CyberDog-Snapshot-Id": "42"}
                elif self.path == "/observe?screenshot=true":
                    value = {"snapshot_id": 42, "elements": [], "screenshot": {"mime_type": "image/png", "base64": base64.b64encode(PNG).decode()}}
                elif self.path == "/navigate":
                    value = {"url": body["url"], "title": "Fixture", "html": "large" * 10000}
                elif self.path == "/actions" and body.get("snapshot_id") == 0:
                    code, value = 409, {"error": "Stale observation"}
                elif self.path == "/page":
                    code, value, headers = 302, {}, {"Location": f"http://127.0.0.1:{cls.http.server_port}/should-not-follow"}
                else:
                    value = {"ok": True, "received": body}
                payload = value if isinstance(value, bytes) else json.dumps(value).encode()
                self.send_response(code)
                self.send_header("Content-Type", mime)
                self.send_header("Content-Length", str(len(payload)))
                for key, val in headers.items():
                    self.send_header(key, val)
                self.end_headers()
                self.wfile.write(payload)
        cls.http = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        cls.thread = threading.Thread(target=cls.http.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.http.shutdown()
        cls.http.server_close()
        cls.thread.join()

    def setUp(self):
        self.api = BrowserAPI(self.http.server_port, TOKEN)

    def test_routes_auth_query_and_default_submit_guard(self):
        self.api.call("cyberdog_click", {"snapshot_id": 42, "element_id": "e1"})
        method, path, body, auth = self.requests[-1]
        self.assertEqual((method, path, auth), ("POST", "/actions", "Bearer " + TOKEN))
        self.assertEqual(body, {"action": "click", "snapshot_id": 42, "element_id": "e1"})
        self.api.call("cyberdog_bookmarks", {"q": "cats & dogs"})
        self.assertEqual(self.requests[-1][1], "/bookmarks?q=cats+%26+dogs")
        self.api.call("cyberdog_save_javascript_site", {"host": "example.com", "enabled": False})
        self.assertEqual(self.requests[-1][:3], ("PUT", "/javascript/sites/example.com", {"enabled": False}))
        with self.assertRaises(ValueError):
            self.api.call("cyberdog_script_source", {"name": "../secret"})

    def test_image_content_and_compact_navigation(self):
        for name, args in [("cyberdog_observe", {"screenshot": True}), ("cyberdog_screenshot", {})]:
            result = self.api.call(name, args)
            self.assertEqual(result["structuredContent"]["snapshot_id"], 42)
            self.assertEqual(base64.b64decode(result["content"][1]["data"]), PNG)
            self.assertNotIn("base64", result["content"][0]["text"])
        result = self.api.call("cyberdog_navigate", {"url": "https://example.com"})
        self.assertNotIn("html", result["structuredContent"])

    def test_auth_and_stale_errors_are_tool_errors_and_redirects_are_blocked(self):
        server = Server(self.api)
        server.initialized = server.ready = True
        result = server.dispatch({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "cyberdog_click", "arguments": {"snapshot_id": 0, "element_id": "e1"}}})
        self.assertTrue(result["isError"])
        self.assertIn("409", result["content"][0]["text"])
        with self.assertRaisesRegex(ValueError, "401"):
            BrowserAPI(self.http.server_port, "wrong-key").call("cyberdog_tabs", {})
        with self.assertRaisesRegex(ValueError, "302"):
            self.api.call("cyberdog_page", {})
        self.assertFalse(any(r[1] == "/should-not-follow" for r in self.requests))

    def test_real_stdio_subprocess(self):
        messages = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "cyberdog_observe", "arguments": {"screenshot": True}}},
        ]
        env = dict(os.environ, CYBERDOG_TOKEN=TOKEN)
        env.pop("CYBERDOG_TOKEN_FILE", None)
        result = subprocess.run([sys.executable, str(ROOT / "tools/cyberdog_mcp.py"), "--port", str(self.http.server_port)],
                                input="\n".join(map(json.dumps, messages)) + "\n", text=True,
                                capture_output=True, env=env, timeout=10, check=True)
        replies = list(map(json.loads, result.stdout.splitlines()))
        self.assertEqual([r["id"] for r in replies], [1, 2, 3])
        self.assertEqual(replies[-1]["result"]["structuredContent"]["snapshot_id"], 42)
        self.assertEqual(result.stderr, "")
        self.assertNotIn(TOKEN, result.stdout)


if __name__ == "__main__":
    unittest.main()
