# Built-in MCP

CyberDog includes its MCP server and stdio bridge in the Rust executable. Ship
the `.app`; agents do not need Python, Node, an extension or a separate adapter.
The 57 named tools cover navigation, reading, forms, screenshots, pointer/keyboard
actions, tabs, JavaScript, metrics and browser management. They share the same
implementation as the HTTP API and human browser controls.

## Connect to a browser a person is using

In **Settings → Agent API**, enable **API now** and **MCP tools with API**. The
MCP option is also in the API toolbar button's right-click menu. This preference
is saved and is off by default for existing/new profiles. Turning API off stops
both HTTP API and MCP access. The API startup preference applies to both.

Click **Copy MCP setup** for a stdio configuration using this app's executable
and current port. Replace the key placeholder with the key from the same panel.
For clients accepting the `mcpServers` format, the result looks like:

```json
{
  "mcpServers": {
    "cyberdog": {
      "command": "/Applications/CyberDog.app/Contents/MacOS/cyberdog",
      "args": ["--mcp", "--port", "8731"],
      "env": {"CYBERDOG_TOKEN": "PASTE_YOUR_CYBERDOG_API_KEY_HERE"}
    }
  }
}
```

Use the executable's actual installed path. Clients using other configuration
formats need the same command, arguments and environment variables. Register
and reconnect the server in the agent client to discover the tools.

`cyberdog --mcp` opens no window and does not open or modify a browser profile.
It sends MCP messages to the already-running loopback API. Disconnecting this
stdio process **leaves the person's browser running**. If no key is provided in
the environment, it reads the existing key from the default profile's
`agent-api.json`; `--profile PATH` selects another profile for this read. A
browser using an environment-supplied key needs that same key in the client.

Alternatively, an HTTP MCP client can connect directly:

```text
URL: http://127.0.0.1:8731/mcp
Authorization: Bearer <your API key>
Transport: Streamable HTTP
```

The endpoint accepts JSON MCP requests and returns JSON responses. It does not
offer an SSE stream. `/capabilities` advertises the protocol version, endpoint
and enabled state; `/api` includes `mcp_enabled` without exposing the key.

**Settings → Agent activity** shows calls from this and other local browser
sessions, including private headless work. `cyberdog_activity` reads the same
redacted history. Logs are shared outside temporary profiles; see
[activity logging](ACTIVITY.md) for storage, filters and retention.

## Let the agent own a headless browser

Use the same app executable with these MCP launch arguments:

```json
{
  "mcpServers": {
    "cyberdog": {
      "command": "/Applications/CyberDog.app/Contents/MacOS/cyberdog",
      "args": ["--mcp", "--headless"]
    }
  }
}
```

This starts a private headless child with a temporary profile, an automatically
allocated loopback port and a random private API key. It enables MCP for that
child and routes standard input/output to it. No key configuration is needed.
Closing the agent's stdio input shuts down **only that owned child**, then removes
its temporary profile after clean shutdown. It does not attach to or stop an
existing browser. `--profile PATH` explicitly selects a persistent profile for
the child; use a dedicated agent profile, not a profile open in another browser.
`--port N` optionally chooses the child's port; the default avoids port conflicts.
The child also watches a private lifetime pipe, so an unexpected exit of the
stdio process requests a clean child shutdown rather than leaving it running.

The browser and bridge are two processes from the same binary. The bridge does
not initialize Servo; rendering happens in the child. Headless still requires a
working graphics session. If a hung renderer cannot shut down within five
seconds after the shutdown request, the owned child is terminated; an unclean
shutdown may leave a temporary directory behind.

To start an independently managed API/MCP browser instead:

```sh
cyberdog --headless --temporary-profile --enable-mcp --port 8732
```

`--enable-mcp` starts the API and saves the MCP preference in that profile.
Without `--headless`, it launches a visible browser with MCP enabled. A smaller
`--api-only --enable-mcp` host exposes document/management tools but has no live
renderer for screenshots or native form interaction.

## Keys and shared control

MCP uses the same API key and loopback-only listener. `CYBERDOG_TOKEN_FILE` is an
alternative to `CYBERDOG_TOKEN` for the stdio client: a text file containing just
the key. Do not set both. Keys are not tool arguments, command-line arguments,
or included in copied configuration; **Copy MCP setup** uses a placeholder.
Rotate the key in browser settings to revoke old clients. Reconnect them with
the replacement key. The stdio bridge ignores proxy environment variables and
refuses HTTP redirects. The HTTP endpoint rejects untrusted browser Origins.

MCP's checkbox controls the MCP endpoint; it is not a separate privilege level.
The key still grants access to the underlying HTTP API while API mode is on.
Tool annotations are hints for the agent, not per-tool authorization scopes.

Start with `cyberdog_tabs` and `cyberdog_observe`. Observe again after each action,
navigation or human interaction. IDs come from the newest snapshot. Prefer
element IDs and `cyberdog_set` to screenshot-based actions for lower overhead.
`cyberdog_observe({"screenshot":true})` returns a native MCP image and matching
metadata. Coordinates are original image pixels relative to the content area.

Filling never explicitly submits. Known submit/reset clicks and Enter require
`allow_submit:true`; arbitrary site handlers may submit on other events when
JavaScript is enabled. Direct `cyberdog_submit_form` explicitly submits. File
attachments, deletion and shutdown must be authorized by the user's task.
After an error/timeout, observe before retrying: an action may have completed.
No mutation is automatically retried. Human input retains the browser's existing
cancellation and stale-snapshot protections.

## Discovery and portable descriptions

Agents discover schemas via `tools/list`. `cyberdog://guide` and
`cyberdog://commands` are embedded MCP resources, so they work from the distributed
app without this source checkout. The complete [command reference](AGENT_COMMANDS.md),
[JSON catalog](agent-commands.json) and [short handoff](AGENT_QUICKSTART.md) can also
be shared with agents that use HTTP directly.

`docs/agent-commands.json` is embedded at compile time. The development catalog
generator remains in `tools/cyberdog_commands.py`; Python is needed only to edit
and regenerate that catalog, not to build or run the browser. After changing it:

```sh
python3 tools/cyberdog_mcp.py --reference > docs/AGENT_COMMANDS.md
python3 tools/cyberdog_mcp.py --catalog > docs/agent-commands.json
```

The older Python adapter remains as a compatibility/development tool for older
CyberDog builds. New deployments should use the native executable.

## Protocol and validation

The implementation supports
[MCP 2025-06-18](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports),
including initialization/version negotiation, tools, resources, ping and errors.
Newer revisions are not advertised. HTTP is stateless with no MCP session IDs;
clients send the negotiated `MCP-Protocol-Version` header. GET and DELETE return
405. There is no SSE, WebSocket forwarding, asynchronous task protocol, or
protocol cancellation of already dispatched native input. Stdio calls run
sequentially; the renderer separately rejects conflicting operations.

Stdio requests are limited to 9 MiB; responses to 96 MiB. Network requests time
out after 30 seconds. Screenshot capture has the renderer's separate limits.
Navigation results omit large saved HTML; use `cyberdog_page` explicitly when
needed. See [renderer limits](AGENT_API.md).

Tests cover native HTTP authentication, origin/version checks, MCP opt-in,
command schemas, images, persistence and stdio lifecycle. End-to-end fixtures
exercise both attachment to a running renderer and managed headless startup,
form filling, screenshot clicks and cleanup without touching a user's profile.
