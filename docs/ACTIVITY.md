# Agent activity log

**Settings → Agent activity** shows recent API and MCP requests across browser
sessions on this computer, including headless instances. Open it from the API
button's right-click menu or **View agent activity** in API settings.

The view refreshes once per second, with pause/manual refresh, a session selector,
visible/headless/API-only mode filters, an errors filter and text search. Reads
happen off the UI thread; the list renders only its visible rows. Times are local.
Hover an action for its process, session, request, tab and HTTP status details.

Each request records its start, operation, browser mode, tab/site, finish time,
duration and outcome. MCP tool failures are errors even when HTTP returns 200.
HTTP authentication failures, invalid requests, health checks and WebSocket
upgrades are included. A cancelled handler records an interrupted outcome;
an abrupt process termination may leave a start with no completion. Neither
means the page action was necessarily undone. Success describes the API request,
not proof that a site's background work or resulting navigation has finished.

The log captures requests received by the API listener. It is not a website
network-resource log or a record of human page input. Requests that never reach
the browser, such as a connection refused before the API is enabled, cannot
appear in its log. A session identifies a browser process, not a verified agent
identity; multiple clients may use the same browser.

## Shared storage and headless sessions

Logs are written automatically to a common folder independent of profile storage:

- macOS: `~/Library/Application Support/cyberdog/agent-activity`
- Other platforms: `agent-activity` beneath CyberDog's local application-data folder.

**Copy log folder** provides the exact path. Each process writes its own JSONL
files to avoid interleaved records. The viewer merges sessions and coalesces a
request's start/update/finish records into one row. A private headless profile
can be deleted at shutdown while its activity remains available to your visible
browser. Logs from older builds without this feature cannot be reconstructed.

Use `--activity-dir /path/to/logs` or `CYBERDOG_ACTIVITY_DIR` to choose another
folder. All sessions you want to monitor must use that same folder. For
`--mcp --headless`, the explicit folder is passed to the owned child. An attached
`--mcp` client uses its existing browser's recording location.

Active files rotate at about 1 MiB. Closed history is retained for up to seven
days and 64 MiB across sessions. Active files are excluded from pruning so a
live writer is never silently unlinked. A crashed session may leave an
`.active.jsonl` file; it stays available for inspection and can be removed
manually after confirming that session has stopped. Readers scan bounded tails
(8 MiB total) and the UI shows at most 500 recent entries. The API allows up to
1,000. A truncated-history indicator explains when older rows are omitted.

Logging failures appear in the activity view instead of preventing browsing.
Writes do not force a disk sync on every call, so abrupt power loss can lose
recent records. This is an operational activity log, not a tamper-proof audit
trail. The app and other processes running as your user can modify its files.

## Data recorded

Entries intentionally omit access keys, headers, request/response bodies, form
values, search terms, script source, screenshot bytes and file names/paths.
Only website origins are retained: URL credentials, paths, queries and fragments
are removed; local documents appear as `local file`. Actions can include an opaque
element ID, screenshot coordinates, a named key, scroll amounts, enabled/disabled
state, an item/tab ID, selected data-clear categories, a file count or an explicit
submit/reset opt-in. Error details are limited
to status/outcome, so a website or API error cannot echo private input into logs.

Files are created owner-readable/writable, and the activity directory is private
on Unix. Site origins and activity times still describe your browsing; share log
files deliberately.

## API and MCP access

`GET /activity?limit=200` returns recent coalesced entries, the directory,
truncation/read-error information and recording errors. It requires the same API
key as browser control and is marked `Cache-Control: no-store`. The API key grants
access to activity in that browser's shared folder, including other sessions.

MCP exposes `cyberdog_activity({"limit":200})`. Reads through HTTP/MCP are logged
like other API calls. The built-in UI reads local files directly, so its refreshes
do not generate extra API activity.
