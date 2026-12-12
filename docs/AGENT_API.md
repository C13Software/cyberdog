# Live agent interaction

For named tools with automatic argument discovery, connect the
[built-in MCP server](MCP.md). It shares the authenticated API and exposes this
guide and the complete [command catalog](agent-commands.json) as MCP resources.
For direct HTTP use, share the short [agent handoff](AGENT_QUICKSTART.md).
Enable MCP in Settings → Agent API, then connect to `/mcp` or use
`cyberdog --mcp` for stdio. `cyberdog --mcp --headless` owns a private browser
and closes it when the agent disconnects. No Python installation is required.

**Settings → Agent activity** shows calls across visible and headless sessions.
`GET /activity?limit=200` and MCP `cyberdog_activity` expose the same redacted
history. Logs survive temporary-profile cleanup; see [storage and limits](ACTIVITY.md).

CyberDog's authenticated loopback API controls its own renderer. No external
screen-sharing harness, accessibility driver or browser extension is needed.
This guide is also served by `GET /agent-guide`; `/capabilities` advertises it.
Run the normal desktop, or `cyberdog --headless --temporary-profile --port 0`.
The startup message reports the chosen port. Use `Authorization: Bearer <key>`;
the usual profile key or `CYBERDOG_TOKEN` applies. Headless mode automatically
starts the API. `--api-only` remains the smaller document-only mode and returns
501 for live operations.

## Observe, act, observe

1. `GET /observe` returns the current live text, title, URL, viewport, and
   `elements`. `GET /elements` is an alias. `GET /snapshot?live=true` also works.
2. Locate a control by label, role, name, `dom_id`, type, or geometry. Its opaque
   `id` and the top-level `snapshot_id` identify the observed element.
3. `POST /actions` with one action. Observe again after every action, navigation,
   scroll, or human interaction. Do not blindly retry a timed-out mutation.

Observations are bounded to 20,000 scanned nodes, 1,000 elements, 2,000 options
across controls and 200,000 text characters. Visible viewport elements take
priority when the element cap is reached. `truncated` reports the node/element cap;
`options_truncated` and `value_truncated` report per-control truncation (field
values are capped at 4,096 characters, option labels/values at 512).
Snapshots are created on demand; only the most recent one is retained. `409`
means the action could not safely complete, including stale state, a covered or
disabled target, loading, timeout or an invalid value. Actions expire after 20
seconds and are not queued indefinitely.

Element output includes label, tag/type/role, name and DOM ID, href, form,
bounding rectangle, visibility, disabled/read-only/required state, selected
options, checked state, limits and validation messages. Password values are
redacted. File controls expose names, sizes and MIME types, never local paths.
Hidden inputs are listed as metadata but cannot be changed through live actions.

Links (including linked images), native controls, summaries, inline `onclick`,
`onclick` properties, roles, tabindex and contenteditable targets are discovered.
Open shadow roots and same-origin frames are traversed. Arbitrary listeners
registered using `addEventListener`, closed shadow roots, canvas hit regions and
cross-origin frame DOM cannot be enumerated reliably. Cross-origin frames are
reported explicitly and can still be targeted through screenshot coordinates.
Website handlers removed by script-free cleanup are marked `requires_javascript`;
actions do not silently turn website JavaScript on.

## Images and coordinates

`GET /observe?screenshot=true` adds `screenshot: {mime_type, base64}` to the same
observation. `GET /screenshot` returns a PNG directly, with its observation ID
in the `X-CyberDog-Snapshot-Id` header. Responses are marked `Cache-Control: no-store`.

Coordinates and element bounds use **original PNG pixels**, origin top-left of
the page viewport. They exclude the toolbar, tabs and footer. Do not use positions
from a scaled preview image without converting them back. The viewport includes
`image_width`, `image_height` and `device_pixel_ratio`; scroll offsets and document
dimensions use CSS pixels. Images are limited to 16 megapixels. Dynamic pages
can change between observation and action; targets are rechecked before use.
Screenshots use Servo's settled-frame capture and then revalidate the observed
layout. Pages with indefinitely pending frames/images/fonts can time out;
text/element-only observation does not wait for screenshot settling.

```json
{"action":"click","snapshot_id":12,"x":640,"y":320}
```

Or select the observed object:

```json
{"action":"click","snapshot_id":13,"element_id":"e8"}
```

`move` accepts x/y. `scroll` accepts `delta_x`/`delta_y` in image pixels; positive
y scrolls down. Optional x/y chooses the scrollable area under that point; the
default is the viewport center. For an offscreen element, use `focus` with its
element ID, then observe again before clicking. Covered targets are rejected.

The agent's colored cursor is independent of the system pointer. It appears in
the visible page and screenshots, changes color on clicks, and expires after
five seconds. `agent_cursor` reports its image coordinates. Human input cancels
pending operations and invalidates snapshots. Once an input has been delivered,
its page-side effects cannot be undone by cancellation.

## Form values

`set` accepts exactly one of `value`, `values`, or `checked`. `/forms/set` is an
alias for `/actions`. These operations use browser-owned DOM code without
enabling page scripts. They set the native control and dispatch input/change
events; checkboxes and radios use activation where applicable. With site
JavaScript enabled, handlers run normally. The result includes the final control
state and validation information. Framework handlers can transform values.

| Control | Action fields |
| --- | --- |
| Text, search, email, URL, tel, password, textarea | `value` string; multiline allowed in textarea |
| Number, range | `value` containing a valid numeric string |
| Date, month, week, time, datetime-local | `value` in the HTML input's canonical format |
| Color | `value`, for example `"#12ab34"` |
| Single select | `value` matching an enabled option value |
| Multiple select | `values` array; empty array clears selection |
| Checkbox/radio | `checked` boolean |
| Contenteditable | `value` replaces its text content |
| File | `files` action with absolute paths, or `set` with empty `value` to clear |
| Button, submit, reset, image button | `click`; submission/reset requires explicit opt-in |
| Hidden/disabled/read-only | Inspectable metadata; editing is rejected |

```json
{"action":"set","snapshot_id":14,"element_id":"e12","value":"6"}
```

For the sample DOB form, observe between setting the month, day and year selects.
The old `/forms/fill` route remains available when **native character-by-character
typing** is needed; it keeps its existing generation/selector/text contract.

```json
{"action":"files","snapshot_id":15,"element_id":"e20","paths":["/absolute/path/sample.txt"]}
```

Files are attached through Servo's native file-picker response and verified
against the resulting FileList. Up to 32 existing regular files are accepted;
single-file inputs reject multiple paths. No path is broadcast to WebSocket
listeners. Attaching a file can expose it to the page's scripts immediately;
only attach files authorized for that site. Directory upload is not supported.

Typing and setting fields do not explicitly submit forms. Site handlers can
submit or navigate in response to any input event, just as during human input.
Clicking submit/image/reset controls or sending Enter requires
`"allow_submit":true`. That flag is an API guard, not an authorization substitute.

## Keyboard and finding text

`focus` scrolls an element into view and focuses it. `key` accepts Tab, Shift+Tab,
Enter, Escape, ArrowUp/Down/Left/Right, Home, End, PageUp/Down, Backspace, Delete
and Space. Click/move/key results acknowledge native dispatch; observe again to
check their effects and any navigation. Scroll dispatch is asynchronous.

```json
{"action":"key","snapshot_id":16,"key":"Tab"}
```

Find uses browser-owned text search, works with website JavaScript disabled,
selects the match and scrolls it into view. It currently searches the top document.
`direction` is 1 (next), -1 (previous) or 0 (current). It returns index/total and
truncation information. An empty query clears the selection.

```json
{"action":"find","query":"shipping address","direction":1}
```

## Validation

`python3 tools/test_agent_api.py` launches an isolated headless instance against
a local fixture and tests all native value categories, files, submit guards,
stale snapshots, screenshot coordinates, scrolling, find, same-origin frames,
open shadow roots and custom click handlers. `--visible` runs the same fixture
in a separate desktop window. Neither mode touches a user's browser profile.
Measured release fixture results are recorded in
[`benchmarks/agent-controls.json`](benchmarks/agent-controls.json), including
the executable hashes and separate visible/headless timings.

Headless on macOS uses a hidden native graphics window, with no Dock activation
or menu. It is not yet a display-server-free Linux renderer. JavaScript can
still stall Servo's script thread on hostile pages; host RPC timeouts stop
waiting but do not interrupt arbitrary site code.
