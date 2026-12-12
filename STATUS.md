# CyberDog status

What is in the tree, what was checked, and what is still open.

## Checked

The release build now resolves the newest stable Servo tag once, freezes its
revision and lockfile, and builds the same prepared source on Windows x64,
Linux x64, macOS Apple Silicon and macOS Intel. The current checked-in engine
is Servo v0.9.0. Packages include checksums, source metadata, the modified MPL
networking component, Servo's license, and credits and original notices for
Martin Dvorak's FixBrowser, FixProxy and FixScript work.

[CyberDog v0.1.0-preview.1](https://github.com/C13Software/cyberdog/releases/tag/v0.1.0-preview.1)
is published with all four platform packages, the prepared source archive and
SHA-256 checksums.

Local validation of the Servo v0.9.0 update passed 181 Rust tests (17 opt-in
checks ignored), nine MCP adapter/catalog tests and 12 release-tooling tests.
The Apple Silicon release build and extracted package passed startup, API
authentication, navigation, image loading, a rendered PNG capture, shutdown
and temporary-profile cleanup outside the source checkout. The
[release checks](https://github.com/C13Software/cyberdog/actions/runs/48998495804)
passed native desktop builds, portable core and MCP tests, packaging, and
extracted-package startup, authentication, navigation, shutdown and cleanup on
all four platforms. Both macOS architectures and Linux also passed image
loading and renderer screenshot checks. Windows passed its native page-fix
runtime checks; its interactive graphics still need testing on real machines.
The preview packages use ad-hoc macOS signatures and unsigned Windows
executables; the signing and notarization records below describe earlier local
bundles.

Agent activity is now shared across visible, headless and API-only browser
processes. Settings → Agent activity (also the API button context menu) provides
live refresh, pause, session/mode/error filters, search, local timestamps,
request outcomes and durations. Background reads and virtualized rows keep the
panel responsive. Private JSONL logs live outside browser profiles, survive
headless cleanup, rotate at about 1 MiB, and bound closed history to seven days /
64 MiB. `--activity-dir` / `CYBERDOG_ACTIVITY_DIR` select a shared location.

HTTP and native MCP requests, rejected authentication, errors and interrupted
handlers are recorded without keys, form values, scripts, URL paths/queries or
response bodies. Requests coalesce into one row; native MCP dispatch does not
duplicate the internal HTTP route. `/activity` and `cyberdog_activity` expose the
same authenticated history. Explicit host-shutdown finalization closes sessions
even if background workers retain the logger. Crashes may leave unfinished
requests/active files; this is an operational log, not a tamper-proof audit trail.
[Activity details and limits](docs/ACTIVITY.md).

Checks passed: 70 core tests, 15 API tests, one form integration test, 48 desktop
checks (two manual checks ignored), and nine adapter/catalog tests. API-only
compilation passed. The final packaged app passed both attached visible and
managed headless MCP workflows with a separate process monitoring live calls,
retained history after shutdown/profile cleanup, and field/key redaction; zero
forms were submitted. The visible fixture re-observes after startup snapshot
invalidation without weakening browser guards. Light/dark panel renders were
reviewed and minimum-window scrolling/filtering regressions passed.

The earlier Apple Silicon build for agent activity is `target/bundle-activity/CyberDog.app`,
with a ZIP alongside it. It is ad-hoc signed for local iteration, not notarized.
Existing browsers and older bundles were left alone. Both the visible monitor
and headless host must use a build with logging to share activity.

MCP is now built into the Rust executable: authenticated `/mcp` on the API
listener, `--mcp` for a stdio connection to an existing browser, and
`--mcp --headless` for an owned private session. The 57 tools, JSON schemas,
native image results and guide/catalog resources are embedded in the app.
Settings → Agent API and the toolbar button's context menu expose a saved,
default-off MCP checkbox. Copy MCP setup supplies the executable/port and a key
placeholder. `--enable-mcp` starts an API host with that preference enabled.
API disable/key rotation applies to MCP too; the MCP option alone does not
remove access to the existing HTTP API. Owned headless sessions use random keys
and ports, and shut down on EOF or unexpected owner exit through a lifetime pipe.
Attached sessions survive agent disconnect. No Python is required in distribution.

The earlier MCP implementation passed its native API, core, desktop, form
integration and compatibility adapter/catalog checks. API-only compilation passed. Isolated native MCP tests
covered attached headless, managed headless, unexpected owner termination,
forms, PNG/coordinate clicks and profile cleanup with zero submissions. The
final packaged binary passed managed headless and attached visible workflows.
The API panel was visually inspected in light/dark modes; scrolling tests cover
MCP setup and key controls at minimum window height.

The earlier MCP-only Apple Silicon build is `target/bundle-mcp/CyberDog.app`, with a
ZIP alongside it. It is ad-hoc signed for local iteration, not notarized. Existing
running browsers and earlier bundles were left alone. MCP revision 2025-06-18
is supported; no SSE/task protocol or protocol-level native-action cancellation.
The Python adapter remains only for compatibility/development, and generates
the checked-in command catalog used by both implementations.
[Setup and limits](docs/MCP.md), [portable handoff](docs/AGENT_QUICKSTART.md).

The live agent API now exposes `/observe`, `/elements`, `/screenshot`,
`/snapshot?live=true`, `/actions`, `/forms/set`, and `/agent-guide`. Observations
include live text, labeled interactable objects, image-pixel bounds, focus,
form values/options/validation, and optional PNG data. Screenshot capture waits
for Servo's rendered frame and revalidates the document/layout, including the
startup transition from Home to a requested URL. Old saved-document routes
remain compatible.

Actions cover native HTML value categories, selects/multiselects,
checkboxes/radios, multiline text, contenteditable, verified file attachments,
coordinates or element-ID clicks, pointer movement, scrolling, focus, keyboard
input and find. Native typing remains available separately. A separate agent
cursor appears in the page and captured images. Observation IDs, page/layout
checks, explicit submit/reset opt-in and human-input cancellation protect shared
control. Password values are redacted and screenshots are produced only on
request. Bounds limit retained observation data; observers disconnect after
invalidation rather than watching every subsequent page mutation.

`--headless` runs the same renderer and API with a hidden native window, no Dock
activation/menu on macOS, and no external computer-control harness. The smaller
`--api-only` mode still omits the renderer. Both visible and headless local
fixtures passed form, native typing, file, keyboard, cursor, scroll, find,
same-origin iframe/open-shadow-root, JS-handler, and coordinate-navigation tests.
The fixture verifies no form submission is requested during filling. Core/API
regressions (66 core, 7 API, one forms integration) and 47 desktop unit checks
(including renderer cancellation; two manual benchmarks ignored) passed. Local
release observations/actions measured about 33 ms median; settled screenshot
medians were roughly 90–105 ms in the small sample. These are local
fixture timings, not measurements of arbitrary websites.

The new local test app is packaged separately under `target/bundle-agent` so it
does not replace the app the user is running or the previously submitted signed
archive. This iteration build is ad-hoc signed and is not submitted for
notarization. [API details and limitations](docs/AGENT_API.md) include
cross-origin frame DOM, closed shadow roots, unenumerable event listeners/canvas
regions, directory uploads, and the graphics-session requirement for headless.

The Apple Silicon release pipeline now produces `target/bundle/CyberDog.app`
and a ZIP with the macOS icon, debug symbols/assertions disabled, a verified
signature, license notices and the modified MPL component's source.
The binary targets macOS 13 and links only macOS system libraries. The current
bundle is Developer ID signed as C13 Software LLC, with hardened runtime,
Apple's secure timestamp and the SpiderMonkey JIT entitlement. Signature checks,
an isolated API lifecycle benchmark and a real offscreen Servo JavaScript/DOM
check pass with the signed executable. Apple notarization was submitted as
`828d98ed-87cc-4e71-ba77-a4529a6f341a` and is pending. Both the initial and updated extracted bundles passed a local
authenticated API lifecycle benchmark with repository assets denied by a
filesystem sandbox, including clean shutdown and temporary-profile cleanup.

The release follow-up separates automatic JavaScript rules from explicit manual
tab opt-in. Address navigation and history now turn automatic JavaScript off
outside matching domains. Native main-document requests and redirects use the
same policy; child frames do not change it. Refused cross-site POSTs get an
explanatory page instead of silently becoming GET requests. The pinned
`servo-net` interception code reported the original URL after redirects; a
vendored one-line patch now reports the current hop. Real Servo fixtures verify
both domain transitions and blocklist enforcement on redirected resources.

NYT's blank shell was reproduced as `IntersectionObserver is not defined`.
Enabling Servo's native implementation restored 42 headlines and a scrollable
document in the isolated live check; 20 wheel steps retained rendered content.
The local regression checks real observer callbacks across a viewport crossing.
Some live video/personalization features still report unrelated missing-API
errors. Google's fresh-session live check reached its verification page; normal
Google search results were not verified in that run.

Iframe navigations no longer reset the whole tab to loading, and renderer wakes
are coalesced. The footer adds a completed `Loaded in … s` figure after transfer
and RAM. Native slow-resource and late-iframe tests verify timing; a minimum-width
UI test checks its position. `/metrics` includes `activity.load_duration_ms`.
Core/API tests, desktop unit tests, the native activity regression and optimized
build passed. These changes do not impose a hard JavaScript execution deadline:
the current embedding API does not expose per-tab interruption.

The site-rule/search/API-controls pass seeds persistent `google.com` and
`reddit.com` JavaScript exceptions, exposes CRUD at `/javascript/sites`, and
routes matching desktop navigations directly to the original live URL.
Host-boundary matching, specific exceptions, removal persistence, headless
behavior and blocklist precedence are covered by core/API tests. The later
release follow-up above narrows automatic enabling to matching domains.

Settings now includes DuckDuckGo HTML as the default address-bar search engine
(Google is selectable), plus an Agent API pane. The API toolbar toggle controls
the real listener; startup preference and a generated access key persist in the
profile. Tests use real loopback requests to verify unauthorized rejection,
key rotation, old WebSocket disconnection, listener shutdown and owner-only key
file permissions. The entire workspace suite passed.

Find in Page searches the rendered main document with scripts off or on. The
real Servo form fixture also checks find across inline elements, hidden-text
exclusion, Unicode/literal punctuation, match wrapping, selection and scrolling.
Minimum-window layout tests cover the find bar and its keyboard focus.

The authenticated API lifecycle benchmark also passed after these additions:
three rounds of local navigation, snapshots and search POSTs, clean shutdown,
and temporary-profile removal. The debug desktop-linked API-only process had
a sampled peak RSS of 115.6 MiB in this run; this excludes a live renderer.
Final desktop and headless checks passed. A separate native controls preview
launched, but computer-use attachment timed out, so the new controls have
automated layout/rendering coverage without a completed manual visual pass.

November 11 crash follow-up: a JavaScript-generated nested-block fixture
reproduced the Google-session `StyleThread` stack overflow with Stylo's default
512 KiB stacks. The targeted compile-time 8 MiB style-stack setting in
`.cargo/config.toml` passes that fixture, including rendering, resizing and
scrolling. The isolated live Google smoke request reached its unusual-traffic
verification page, so live search results remain unverified in this check.
The macOS texture warning still appears independently of the fixed overflow.

The stray vertical line across the address globe was a stroke-tessellation
artifact: its closed ellipse repeated the first endpoint, producing a tiny
closing edge and an oversized miter. Removing the duplicate endpoint keeps the
mesh inside the icon. A regression checks actual tessellated vertices at five
display scales; the old code fails that check. All 43 desktop unit tests passed.
Native window attachment succeeded on this follow-up: the line was visible in
the old preview and absent after restarting the preview with the rebuilt
desktop binary.

The shared-control and efficiency pass adds native `/forms/fill`, settings and
data clearing, local script management, bounded retained history, clean API
shutdown, temporary profiles and a build without desktop dependencies. The
workspace suite passed, including API script CRUD/settings/lifecycle checks and
core history-budget tests. Real Servo fixtures passed native typing and focus
interruption, plus HTTP cache/cookie/local/session-storage clearing.

Settings was rendered in both themes and checked for readable labels, visible
save controls and scroll access at the minimum window size. The OS preview
attachment still timed out; the latest visuals were reviewed through actual
egui software-rendered artifacts. The scrolling fixture verifies nested
overflow scrolling and preserves live JavaScript wheel cancellation. Repeatable
benchmarks and their scope are recorded in `docs/PERFORMANCE.md` with raw JSON
under `docs/benchmarks`.

Host: rustup stable, rustc 1.99.1, cargo 1.99.1, `aarch64-apple-darwin`.
`cargo build -p cyberdog` finished. The link step printed one warning that
the unwind section is larger than 16MB. That comes from the Servo binary
size. Cargo also prints `invalid type: boolean true, expected a map` while
reading a deliberately invalid Servo tidy test fixture. This diagnostic does
not indicate a failed build; the build exits 0.

`cargo test --workspace --offline` passed. After the final UI checks, the
desktop suite passed 39 tests; the core suite passed 57. The remaining API,
blocklist, FixScript, upstream-runtime and shared renderer-module tests also
passed. The new real Servo `page_activity` test passed with loopback networking
and software OpenGL: partial CSS progress, final image/CSS bytes, actual PNG
decoding, blocked redirects, script-free loading, full-page JS reload with
persistent state, and returning to script-free rendering. The existing real
Servo memory integration test also passed with positive document allocations. The footer's RAM,
transfer and blocking labels fit the 720 × 480 minimum window in layout tests.
A native preview launched, but computer-use attachment timed out, so that
window was not visually inspected in this pass.

The follow-up fixes include popover wheel ownership over the document, source
resource prevention counts separate from network denials, native GET/POST HTML
form submission, and a readable fallback for Reddit's JavaScript-only sign-in
shell. The popover scroll regression reaches the reload action at minimum
window size. The real Servo form test passed for button and Enter activation,
required-field validation, disabled controls, duplicate names, Unicode values,
method/action/target overrides and empty actions. The core loopback test passed
for request bodies, 303/307 redirects, blocked redirect targets, stale tab
submissions and explicit handling of POST-result refreshes.

Live DuckDuckGo checks: a direct HTTP POST returned ten search-result links.
The core's real GET-form-then-POST flow received HTTP 202 with the site's
"Select all squares containing a duck" challenge. Its text and form survived
cleanup; no challenge was solved or bypassed. Thus form transport is verified,
but live application search results remain subject to that manual site check.
The inspected Reddit document was an HTTP 200 client-rendered login shell,
not an empty network response. Its new fallback does not remove Servo's GL or
image diagnostics or bypass Reddit's sign-in/access requirements.

Coverage includes
independent tab history and cancellation, tab API operations, bookmark
persistence and validation, HTTP redirect policy, page-input coordinates,
scroll mapping, modifier release state, native Edit command delivery, document
security metadata, the minimum window layout, portable profile scripts, upstream
dispatch and resources, execution bounds, and stale JavaScript action results.

Nine additional actual Servo worker tests passed using
`cargo test -p cyberdog --test interaction_worker --offline -- --ignored --test-threads=1`.
These verify inline clicks, external listeners, asynchronous DOM changes,
navigation capture, prevented link navigation, rejection of hidden or covered
controls, errors followed by a fresh realm, and termination of an infinite
script when its parent disappears. An additional image regression checks that
cleaned Apple-style picture fallbacks actually decode and that inline CSS still
applies in Servo. These tests require a software
OpenGL adapter and are explicitly invoked rather than silently skipped on an
unsupported machine.

The conformance suite compiles all 385 unchanged official FixScript modules.
All 621 imported script/support files match their recorded SHA-256 digests and
the supplied originals. The 50 vendored native runtime/support files also match
the supplied originals. Compilation and offline behavioral fixtures do not
establish compatibility with every current live website.

The Apple image regression was reproduced through the complete rewrite pipeline:
mismatched parser/serializer scripting flags escaped noscript picture markup,
and the native DOM serializer escaped inline CSS raw text. Both adapters now
preserve the correct HTML semantics without changing official source files.
Regression tests also protect literal code text, URL entities, title/textarea
escaping, and CSS image URLs. Live page fetching from the build environment was
unavailable because DNS resolution is restricted; the image-loading check uses
local assets with the reproduced markup.

Native macOS checks verified launch without the reported `RefCell` panic,
wheel scrolling through a long local page and Apple's homepage, tab creation
and closure (including the last tab), independent history and retained scroll
positions, location selection, fragment links and links opening new tabs,
page text input, bookmark persistence and title replacement with Select All,
and separate bookmark and Settings windows with independent close behavior.
The native File, Edit, View, History, Bookmarks, and Window menus remained
installed after startup. Not every menu command or platform was verified.

The final native session did not log `GL_INVALID_OPERATION` or a panic. The
macOS graphics driver did log a one-time unsupported texture/sampler warning;
one Apple image asset did not paint. Website rendering remains limited by
Servo and by the static main document. Those native window checks preceded the
new upstream runtime and temporary JavaScript worker; the new worker was tested
through its real headless renderer fixtures.

## What works

### Crates

- `fixscript`: Rust tree-walking FixScript VM.
- `cyberdog-upstream-runtime`: original C FixScript interpreter and FixProxy
  host libraries, embedded modules/resources, and CyberDog adapters.
- `cyberdog-blocklist`: embedded StevenBlack domain list, MIT. Gzip at `assets/blocklist/domains.txt.gz` (78215 domains, fetched 8 November 2026). See `assets/blocklist/NOTICE`.
- `cyberdog-core`: fetch, policy, scripts, session. Library type is `rlib`. No Servo dependency.
- `cyberdog-api`: loopback agent API.
- `cyberdog`: desktop binary and window. Servo is a git dependency of this crate only, rev `5f401f869756b5f73b91201ca6d765c88e2ef3be`, feature `bundled`, multiprocess off.

### FixScript

Portable FixBrowser / FixProxy scripts use the original C interpreter,
`classes.fix`, token processors, and host APIs. Request, document, and redirect
dispatch use the original implementation. DOM, selectors, URL helpers,
HTTP/TLS/POST, binary streams, cryptography, resources, time, and DataStore are
provided by the upstream environment. Profile modules override bundled sources
at their original relative paths.

The local Rust VM remains for the five older CyberDog cleanup scripts. It
supports classes mode, methods, ordered hashes, statement expressions, and
short-circuit expressions. See `docs/FIXSCRIPT_COMPATIBILITY.md` for the portable
interface, behavioral coverage, bounds, and external GateOpener requirement.

### Block list

Matching walks parent domains, matches IP addresses exactly, and lets allowlist
rules override. The list applies to main navigation, script `http_get`, and
Servo subresource loads such as images, CSS, and fonts, including redirect
targets. Core HTTP fetches approve every redirect target before requesting it.

### Bundled scripts

`assets/scripts` contains all 409 official bundle files, including 385 `.fix`
modules, 12 stylesheets, 10 templates, and two licenses. Imported paths and
contents remain unchanged. Supporting modules and resources are embedded from
`assets/upstream/fixbrowser-0.4`. The import manifest records provenance and
hashes.

The five earlier CyberDog additions remain alongside the official bundle:

- `generic.fix`: strip `script` and `iframe`, promote `noscript`, copy `data-src`, AMP canonical redirect.
- `tracking.fix`: strip tracking query params on links.
- `clutter.fix`: cookie banners.
- `wordpress.fix`: admin bar.
- `reddit.fix`: redirect www and new Reddit to `old.reddit.com`.

A profile script with the same relative path replaces the bundled source.
Scripts run on a dedicated thread named `cyberdog-scripts`. The upstream runtime
applies policy before native connections and checks cancellation during Unix
connection/transfer waits. Its default execution budget is 30 seconds, with
separate aggregate 32 MiB wire and decoded transfer bounds. Native DNS and
parsing are blocking boundaries, not preemptible script instructions.

### Network and browser

Schemes are `http`, `https`, and `file`. Other schemes, including `javascript:`, fail the fetch. Body cap is about 8MB, redirects stop at 10, and the client timeout is about 20 seconds. HTTP redirect loops stop before another fetch, redirect schemes stay HTTP(S), and cross-origin redirects drop credential headers. User agent is `CyberDog/0.1 (no-js)`.

Tabs have stable IDs and independent history, loading, cancellation, and errors. Back, forward, reload, and stop operate on the originating tab. Navigation generations prevent stale results from committing, including after a tab closes. Closing the last tab creates a new start-page tab. Bookmarks have folders, search, and add, edit, and delete. Hosts can be allowed or denied, and the block list can be turned off. Last-resort JavaScript uses `boa_engine` 0.20: create a context, eval, drop the context. The welcome page is `cyberdog:home`.

### Agent API

Binds to `127.0.0.1` only. Default port is 8731. `CYBERDOG_PORT` and `--port` change it. Optional `CYBERDOG_TOKEN` accepts `Authorization: Bearer` or `X-Cyberdog-Token` on every route except `/health`.

- `GET /health`
- `POST /navigate`
- `GET /page`
- `GET /snapshot`
- `GET /screenshot`: HTTP 501 JSON. The handler has no pixel backend.
- `POST /js`
- Block list routes: read, enable, allow, deny, unallow, undeny
- Bookmarks: list, search, create, edit, delete
- `POST /reprocess`
- `POST /back`, `/forward`, `/reload`, `/stop`
- `GET /tabs`, `POST /tabs` with `{}` or `{ "url" }`
- `POST /tabs/{id}/activate`, `DELETE /tabs/{id}`
- `POST /filter`
- WebSocket `/ws` with events `Navigated`, `Error`, and `TabsChanged`

`fetch` and `filter` print cleaned HTML and do not open a window. `--api-only` serves the API and does not open a window. `--no-api` opens the desktop browser without starting the agent API. The profile is `CYBERDOG_PROFILE`, or the platform data directory plus `cyberdog`.

### Window

`crates/cyberdog/src/shell/` implements the desktop windows. Mac uses a
transparent full-size title bar, traffic lights, a 52px toolbar, a tab strip,
SF fonts when available, system light/dark appearance, and a native menu bar.
Bookmark management and Settings open in separate native windows. Bookmark
management includes folders, search, add/edit/delete, and opening in a tab.

Each tab keeps its own Servo view and scroll state. Pointer events are routed
by the page rectangle, wheel and keyboard scrolling reach Servo, and empty
chrome regions provide explicit window dragging. Background dragging across
the whole window is disabled. The renderer now captures the framebuffer blit
after a resize and paints egui in the window context, addressing the stale
framebuffer and context problems behind the earlier GL blit errors.

Native menus include tab creation/closure/switching, address focus, history,
reload/stop, bookmarking, and auxiliary windows. README lists the shortcuts.
Windows and Linux use the shared shell and platform fonts; they have not been
launched here.

Cleaned HTML is served on `cdpage:` with trusted CSP and base metadata inserted
before page content. Page scripts, objects, frames, workers, and script network
connections are disabled in the main document. Fragment links target the
presented document. Trusted JavaScript inspects the user's clicked or focused
control without loading website scripts into that view.

Eligible controls now offer an explicit full-page reload with JavaScript.
The address globe/lock popover exposes the same action and a reload without
JavaScript. Native Servo networking handles the enabled page, so site state
persists across actions and navigation in that tab until switched off. New tabs
start script-free; other tabs are unaffected. Desktop gestures no longer launch a worker.
`docs/ON_DEMAND_JAVASCRIPT.md` records scope and API limitations.

The footer measures per-document DOM/layout/image allocations and streamed
HTML plus HTTP resource bytes for script-free pages, with known totals and a
rolling transfer rate. The popover shows blocked requests, unique blocked
domains, external scripts omitted and inline JavaScript source bytes removed.
RAM is a subtotal, external script byte sizes are unknown, and live JavaScript
network byte counters are unavailable. Resource workers enforce redirects,
cancellation, concurrency, response-size and duration bounds.
`include/cyberdog.h` declares the future mobile-shell C ABI, and
`cyberdog-core` stays an rlib.

## Open

- `GET /screenshot` stays 501 until pixel capture is wired.
- Windows and Linux chrome, and the iOS and Android shells. `include/cyberdog.h` is the C ABI those mobile shells can call later.
- Auto-update of the block list and the fix scripts.
- Complete native menu and interaction coverage; current native checks are listed above.
- Restoring tab sessions after restarting the app.
- Live DOM snapshots, general live click/submit automation, file uploads and
  IndexedDB clearing. Native text-field filling is available.
- Native-display and release-build performance profiling on image-heavy live
  sites. Current measurements use local fixtures and debug builds.

## Not in this milestone

- Chrome or Firefox parity.
- An extension system.
- Sync accounts.
- Rewriting fix scripts into Rust.


### Tab-session JavaScript and agent metrics

- The toolbar now has a selected-state JS toggle. It uses the same session-only
  preference as the page popover and `GET/POST /javascript`. New tabs start off.
- Live links and forms stay in Servo while enabled; switching off cleans the
  current live URL. Home displays the bundled CyberDog vector app icon inline.
- `GET /metrics` exposes renderer measurements, source script counts/bytes,
  prevented resources/domains, sample timestamp and form generation. Unavailable
  live transfer counters and API-only renderer data are null.
- `POST /forms` accepts encoded native-form data with a document generation.
  `POST /forms/fill` types into an actual visible desktop field and yields to
  human input. Live DOM snapshots and screenshots remain unavailable.

### Settings, page fixes and resource lifecycle

- Settings separates Browsing, Data & memory, and Page fixes. HTTP cache,
  cookies/web storage, back/forward history and inactive renderers can be
  cleared independently, using the same operations as `/data/clear`.
- `/settings` exposes saved-document retention and configurable history limits.
  Defaults are 24 entries per tab and 64 MiB across tabs; current pages remain.
  This is a document payload budget, not a total RAM limit.
- `/scripts` lists the pack. Local fixes and bundled local overrides can be
  read, compiled, saved, enabled, disabled and removed without restarting.
  Invalid saves preserve the working copy. Portable upstream modules remain
  immutable through the manager.
- `/capabilities` reports support and limitations. `--temporary-profile`,
  `--profile`, `--port 0` and `/shutdown` support isolated agent sessions.
  Clean shutdown joins the API and script worker before deleting the temporary
  profile. Abrupt termination can leave a profile behind.
- `--no-default-features` builds the structured agent host without Servo/GUI
  dependencies. The ordinary build retains shared desktop control.
- Chrome shares saved page data instead of cloning it per frame. Script-free
  wheel input uses compositor scrolling; live wheel events keep their website
  semantics. New page frames repaint Servo; chrome-only redraws reuse it.
