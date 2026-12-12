#!/usr/bin/env python3
"""Dependency-free stdio MCP adapter for an already-running CyberDog browser.

Implements the 2025-06-18 MCP revision. Only JSON-RPC messages go to stdout.
Credentials come from CYBERDOG_TOKEN or CYBERDOG_TOKEN_FILE, never tool arguments.
"""
import argparse
import base64
import json
import math
import os
from pathlib import Path
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

from cyberdog_commands import INSTRUCTIONS, TOOLS, catalog, reference

PROTOCOL = "2025-06-18"
MAX_REQUEST = 9 * 1024 * 1024
MAX_RESPONSE = 96 * 1024 * 1024
ROOT = Path(__file__).resolve().parent.parent
BY_NAME = {tool["name"]: tool for tool in TOOLS}
RESOURCES = [
    {"uri": "cyberdog://guide", "name": "CyberDog agent guide", "mimeType": "text/markdown"},
    {"uri": "cyberdog://commands", "name": "Complete command catalog", "mimeType": "application/json"},
]


def validate(value, schema, path="arguments"):
    """Validate the JSON Schema subset used by this catalog before doing any I/O."""
    kind = schema.get("type")
    valid = {
        "object": lambda: isinstance(value, dict),
        "array": lambda: isinstance(value, list),
        "string": lambda: isinstance(value, str),
        "boolean": lambda: type(value) is bool,
        "integer": lambda: type(value) is int,
        "number": lambda: type(value) in (int, float) and math.isfinite(value),
    }
    if kind and not valid[kind]():
        raise ValueError(f"{path} must be {kind}")
    if "enum" in schema and value not in schema["enum"]:
        raise ValueError(f"{path} must be one of {schema['enum']}")
    for key, predicate in [("minimum", lambda v, n: v >= n), ("maximum", lambda v, n: v <= n),
                           ("minLength", lambda v, n: len(v) >= n), ("maxLength", lambda v, n: len(v) <= n),
                           ("maxItems", lambda v, n: len(v) <= n)]:
        if key in schema and not predicate(value, schema[key]):
            raise ValueError(f"{path} violates {key}={schema[key]}")
    if isinstance(value, dict):
        missing = set(schema.get("required", [])) - value.keys()
        if missing:
            raise ValueError(f"{path} missing {', '.join(sorted(missing))}")
        props = schema.get("properties", {})
        if schema.get("additionalProperties") is False and value.keys() - props.keys():
            raise ValueError(f"{path} has unknown fields")
        for key, item in value.items():
            if key in props:
                validate(item, props[key], path + "." + key)
        for key, dependencies in schema.get("dependentRequired", {}).items():
            if key in value and not set(dependencies) <= value.keys():
                raise ValueError(f"{path}.{key} requires {dependencies}")
    if isinstance(value, list) and "items" in schema:
        for index, item in enumerate(value):
            validate(item, schema["items"], f"{path}[{index}]")
    def matches(subschema):
        try:
            validate(value, subschema, path)
            return True
        except ValueError:
            return False
    if "oneOf" in schema and sum(matches(sub) for sub in schema["oneOf"]) != 1:
        raise ValueError(f"{path} must select exactly one alternative")
    if "anyOf" in schema and not any(matches(sub) for sub in schema["anyOf"]):
        raise ValueError(f"{path} must select an alternative")
    if "not" in schema and matches(schema["not"]):
        raise ValueError(f"{path} has mutually exclusive fields")


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        # Never forward the API key to a redirected endpoint.
        return None


class BrowserAPI:
    def __init__(self, port, token):
        if not 1 <= port <= 65535:
            raise ValueError("Port must be between 1 and 65535")
        if not token or any(c.isspace() for c in token):
            raise ValueError("Set CYBERDOG_TOKEN or CYBERDOG_TOKEN_FILE to the browser API key")
        self.base = f"http://127.0.0.1:{port}"
        self.token = token
        # Loopback only, no environment proxy and no redirect credential forwarding.
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

    def request(self, method, path, body=None):
        req = urllib.request.Request(self.base + path, method=method,
                                     headers={"Authorization": "Bearer " + self.token,
                                              "Content-Type": "application/json"},
                                     data=None if body is None else json.dumps(body, allow_nan=False).encode())
        try:
            with self.opener.open(req, timeout=30) as response:
                data = response.read(MAX_RESPONSE + 1)
                if len(data) > MAX_RESPONSE:
                    raise ValueError("API response exceeds the 96 MiB adapter limit")
                if response.headers.get_content_type() == "image/png":
                    return {"snapshot_id": int(response.headers["X-CyberDog-Snapshot-Id"]),
                            "screenshot": {"mime_type": "image/png", "base64": base64.b64encode(data).decode()}}
                if response.headers.get_content_type() == "application/json":
                    return json.loads(data)
                return data.decode("utf-8")
        except urllib.error.HTTPError as error:
            with error:
                detail = error.read(8192).decode("utf-8", "replace").replace(self.token, "[redacted]")
            raise ValueError(f"CyberDog HTTP {error.code}: {detail}") from None
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            raise ValueError("Cannot reach CyberDog or request timed out. Check API is enabled, port and key. If this was a mutation, observe before retrying; it may have completed.") from None

    def call(self, name, args):
        tool = BY_NAME.get(name)
        if tool is None:
            raise ValueError("Unknown tool: " + name)
        validate(args, tool["inputSchema"])
        route = tool["http"]
        body = dict(args)
        path = route["path"]
        for key in re.findall(r"\{(\w+)\}", path):
            segment = str(body.pop(key))
            if segment in (".", "..") or "/" in segment or "\\" in segment:
                raise ValueError("Path parameter must be a single non-traversing segment")
            path = path.replace("{" + key + "}", urllib.parse.quote(segment, safe=""))
        query = {key: str(body.pop(key)).lower() if isinstance(args[key], bool) else body.pop(key)
                 for key in route["query"] if key in body}
        if query:
            path += "?" + urllib.parse.urlencode(query)
        if route["action"]:
            body["action"] = route["action"]
        value = self.request(route["method"], path, None if route["method"] in ("GET", "DELETE") else body)
        if route["compact"] and isinstance(value, dict) and "html" in value:
            value = {key: value[key] for key in ("url", "requested_url", "title", "tab_id", "generation") if key in value}
            value["next_step"] = "Call cyberdog_observe for the current rendered page."
        contents = []
        if isinstance(value, dict) and "screenshot" in value:
            value = dict(value)
            shot = value.pop("screenshot")
            contents.append({"type": "image", "mimeType": shot["mime_type"], "data": shot["base64"]})
        contents.insert(0, {"type": "text", "text": value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)})
        result = {"content": contents, "isError": False}
        if isinstance(value, dict):
            result["structuredContent"] = value
        return result


class ProtocolError(Exception):
    def __init__(self, code, message):
        self.code, self.message = code, message


class Server:
    def __init__(self, api):
        self.api = api
        self.initialized = False
        self.ready = False

    def dispatch(self, request):
        if not isinstance(request, dict) or request.get("jsonrpc") != "2.0" or not isinstance(request.get("method"), str):
            raise ProtocolError(-32600, "Invalid JSON-RPC request")
        if "id" in request and type(request["id"]) not in (str, int):
            raise ProtocolError(-32600, "Request id must be a string or integer")
        method, params = request["method"], request.get("params", {})
        if not isinstance(params, dict):
            raise ProtocolError(-32602, "params must be an object")
        if "id" not in request:
            if method == "notifications/initialized" and self.initialized:
                self.ready = True
            # No automatic mutation retries or cancellation of already delivered native input.
            return None
        if method == "initialize":
            if self.initialized:
                raise ProtocolError(-32600, "Already initialized")
            if not isinstance(params.get("protocolVersion"), str) or not isinstance(params.get("capabilities"), dict) or not isinstance(params.get("clientInfo"), dict):
                raise ProtocolError(-32602, "initialize requires protocolVersion, capabilities and clientInfo")
            self.initialized = True
            return {"protocolVersion": PROTOCOL, "serverInfo": {"name": "cyberdog", "version": "0.1.0"},
                    "capabilities": {"tools": {"listChanged": False}, "resources": {"subscribe": False, "listChanged": False}},
                    "instructions": INSTRUCTIONS}
        if method == "ping":
            return {}
        if not self.ready:
            raise ProtocolError(-32600, "Initialize and send notifications/initialized first")
        if method in ("tools/list", "resources/list", "resources/templates/list"):
            if params.get("cursor"):
                raise ProtocolError(-32602, "No pagination cursor is supported")
            if method == "tools/list":
                return {"tools": [{k: v for k, v in tool.items() if k != "http"} for tool in TOOLS]}
            return {"resources": RESOURCES} if method == "resources/list" else {"resourceTemplates": []}
        if method == "resources/read":
            uri = params.get("uri")
            if uri == "cyberdog://guide":
                text = (ROOT / "docs" / "AGENT_API.md").read_text()
                mime = "text/markdown"
            elif uri == "cyberdog://commands":
                text, mime = json.dumps(catalog()), "application/json"
            else:
                raise ProtocolError(-32602, "Unknown resource URI")
            return {"contents": [{"uri": uri, "mimeType": mime, "text": text}]}
        if method == "tools/call":
            name = params.get("name")
            if not isinstance(name, str) or name not in BY_NAME:
                raise ProtocolError(-32602, "Unknown tool name")
            try:
                return self.api.call(name, params.get("arguments", {}))
            except (ValueError, OSError) as error:
                return {"content": [{"type": "text", "text": str(error).replace(self.api.token, "[redacted]")}], "isError": True}
        raise ProtocolError(-32601, "Method not found")

    def serve(self, source, sink):
        while True:
            line = source.readline(MAX_REQUEST + 1)
            if not line:
                return
            if len(line) > MAX_REQUEST:
                # Stop rather than interpreting an oversized message's remainder as a new request.
                sink.write(json.dumps({"jsonrpc": "2.0", "id": None, "error": {"code": -32600, "message": "Request exceeds 9 MiB"}}) + "\n")
                sink.flush()
                return
            request, result = None, None
            try:
                request = json.loads(line, parse_constant=lambda _: (_ for _ in ()).throw(ValueError("Non-finite JSON number")))
                result = self.dispatch(request)
                if "id" not in request:
                    continue
                reply = {"jsonrpc": "2.0", "id": request["id"], "result": result}
            except (json.JSONDecodeError, UnicodeError, ValueError):
                reply = {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": "Parse error"}}
            except ProtocolError as error:
                if isinstance(request, dict) and "id" not in request and request.get("jsonrpc") == "2.0" and isinstance(request.get("method"), str):
                    continue
                request_id = request.get("id") if isinstance(request, dict) else None
                if type(request_id) not in (int, str):
                    request_id = None
                reply = {"jsonrpc": "2.0", "id": request_id, "error": {"code": error.code, "message": error.message}}
            except Exception:
                reply = {"jsonrpc": "2.0", "id": request.get("id") if isinstance(request, dict) else None,
                         "error": {"code": -32603, "message": "Internal bridge error"}}
            sink.write(json.dumps(reply, ensure_ascii=False, allow_nan=False) + "\n")
            sink.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=os.environ.get("CYBERDOG_PORT", "8731"))
    exports = parser.add_mutually_exclusive_group()
    exports.add_argument("--reference", action="store_true", help="Print portable Markdown command reference; no connection required")
    exports.add_argument("--catalog", action="store_true", help="Print machine-readable tool schemas and HTTP mapping; no connection required")
    parser.add_argument("--check", action="store_true", help="Check connection/authentication without changing the browser")
    args = parser.parse_args()
    if args.reference:
        print(reference(), end="")
        return
    if args.catalog:
        print(json.dumps(catalog(), indent=2))
        return
    try:
        token = os.environ.get("CYBERDOG_TOKEN", "")
        token_file = os.environ.get("CYBERDOG_TOKEN_FILE")
        if token_file:
            if token:
                raise ValueError("Set only one of CYBERDOG_TOKEN and CYBERDOG_TOKEN_FILE")
            token = Path(token_file).expanduser().read_text().strip()
        api = BrowserAPI(args.port, token)
        if args.check:
            print(json.dumps(api.request("GET", "/capabilities"), indent=2))
            return
        Server(api).serve(sys.stdin.buffer, sys.stdout)
    except (ValueError, OSError) as error:
        print("cyberdog-mcp: " + str(error), file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
