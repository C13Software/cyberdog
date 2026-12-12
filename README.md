# CyberDog

**A calmer web. A browser you and your agents can share.**

Get to the page you came for. CyberDog cuts through clutter, blocks known ads
and trackers, and gives you control over when website JavaScript runs. When you
want a hand, an agent can read, navigate, and fill forms in the same browser
session you're using.

![CyberDog on macOS displaying Wikipedia, with its tabs, navigation toolbar, and page status visible.](docs/images/cyberdog-browser.jpg)

*CyberDog on macOS, displaying [Wikipedia's Shiba Inu article](https://en.wikipedia.org/wiki/Shiba_Inu?useskin=vector)
with images loaded and JavaScript enabled for the tab.*

- **More page, less noise.** Built-in page fixes make supported sites easier to
  read, with ad and tracker domain blocking along the way.
- **JavaScript on your terms.** Keep pages script-free, switch it on for a tab,
  or save exceptions for sites that need it.
- **Ready for your agent.** Built-in MCP and a local API support reading,
  navigation, forms, and screenshots—in your visible session or a headless one.
- **You stay in control.** See agent requests in an activity log, protect API
  access with a key, and interrupt live agent input by taking over.

CyberDog is in active development. Apple Silicon macOS is the primary platform
for interactive testing. Release builds also run automated checks on Intel
macOS, Windows, and Linux. See [project status](STATUS.md) for checked behavior
and remaining work.

[Downloads](https://github.com/C13Software/cyberdog/releases) ·
[MCP setup](docs/MCP.md) · [Agent quickstart](docs/AGENT_QUICKSTART.md) ·
[API reference](docs/AGENT_API.md) · [Contributing](CONTRIBUTING.md) ·
[MIT license](LICENSE)

## Built with thanks

Huge thanks to the **[Servo](https://servo.org/) team and contributors** for an
awesome browser engine. Servo makes CyberDog's page rendering possible and is
licensed under the [Mozilla Public License 2.0](vendor/servo-net/LICENSE).

Special thanks to **Martin Dvorak (jezek2)**, creator of
**[FixBrowser and FixProxy](https://www.fixbrowser.org/)** and
**[FixScript](https://www.fixscript.org/)**. CyberDog uses his original page-fix
scripts and runtime to make supported websites readable with JavaScript off.
The imported fixes come from FixBrowser 0.4; the scripts are CC0 unless a file
states otherwise, and the runtime is Zlib-licensed. His work is the foundation
of CyberDog's page-cleanup features. [Bundle credits and licenses](assets/scripts/UPSTREAM.md).

## Downloads

The [GitHub release workflow](.github/workflows/release.yml) builds portable
Windows x64 and Linux x64 archives, plus macOS apps for Apple Silicon and Intel.
Published packages appear on the [Releases page](https://github.com/C13Software/cyberdog/releases)
with SHA-256 checksums, license notices, and source. Linux builds target Ubuntu
24.04 or compatible systems; macOS builds require macOS 13 or later.
Preview builds are unsigned on Windows and ad-hoc signed, without notarization,
on macOS. Windows and Linux desktop behavior still needs broader testing.

## How it works

CyberDog is a small cross-platform browser. A Rust core fetches pages, blocks
tracker and ad domains, and runs the original FixBrowser / FixProxy 0.4
FixScript environment to make pages readable. Pages are script-free by default,
with saved exceptions for sites that need JavaScript. Google and Reddit are
seeded exceptions, including their subdomains. Clicking a JavaScript-dependent control offers
“Reload with JavaScript”, which reloads the full page in Servo and keeps its
scripts running for that tab session. The explicit `/js` API remains a separate
one-shot throwaway engine.

CyberDog is intended for agents and people sharing the same browser session.
Agents use structured APIs for reading and direct form submission, and native
renderer input when a task needs page interaction. JavaScript is an explicit
per-tab fallback. Startup, retained page data and resource use should stay
bounded and measurable; Rust alone does not guarantee a low memory footprint.
UI polish and repeatable startup, memory, API and scrolling benchmarks are part
of the project’s completion criteria.

The name honors the 1996 Apple browser.

## Build

The Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml).
The window embeds Servo at the exact tag and revision recorded in
[SERVO.json](SERVO.json). Normal Cargo builds use the checked-in pin and lockfile.
The first build also needs a C11 compiler, `cmake`, and `pkg-config`. It clones Servo and
compiles it, so that build is long and large. Later builds are ordinary.

Build from this repository so Cargo reads `.cargo/config.toml`. It sets
`SERVO_STYLE_THREAD_STACK_SIZE_KB=8192` at compile time: Stylo's default 512 KiB
worker stacks can overflow during nested layout in debug builds. This targets
renderer style workers only; it does not increase every thread's stack or add
renderer dependencies to the agent-only build. Changing it requires rebuilding,
not merely setting an environment variable when launching an existing binary.

```sh
git clone https://github.com/C13Software/cyberdog.git
cd cyberdog
cargo build --release --locked
cargo test --workspace --locked
```

Release preparation pulls the **newest published, non-prerelease Servo tag**,
refreshes the networking patch and lockfile, and uses that same prepared source
for every platform. To refresh it locally (Python 3.12+):

```sh
python3 tools/update_servo.py
```

The updater records Servo's tag, commit, source archive hash, and Rust toolchain.
An upstream API or redirect-hook change must pass the build and checks before
it can ship. See [release instructions](docs/RELEASING.md) for native prerequisites,
reproducing a release, and publishing packages.

For a smaller agent host with no Servo or desktop dependencies:

```sh
cargo build -p cyberdog --release --no-default-features --locked
```

This build serves the API by default. It supports structured browsing, forms,
scripts and bookmarks; native typing and live JavaScript require the desktop
build. Both variants write the same binary path, so rebuild with default features
when switching back to the desktop.

The binary is `target/release/cyberdog`. `STATUS.md` records what is
implemented and what is still open.

On an Apple Silicon or Intel Mac, `python3 tools/bundle_macos.py` builds an optimized
release and packages `target/bundle/CyberDog.app` with the macOS icon and a
shareable ZIP. This build targets macOS 13 or later, strips debug symbols and
disables debug assertions. The packaging command checks for external dylib
dependencies, includes license notices, ad-hoc signs the app and verifies its
signature. No profile or API key is included.

To sign with an installed Developer ID Application certificate, use:

```sh
python3 tools/bundle_macos.py --skip-build \
  --sign-identity 'Developer ID Application: C13 Software LLC (3RC44WLDZH)'
```

Omit `--skip-build` to compile first. Developer ID signing enables the hardened
runtime, a secure timestamp, and the JIT entitlement required by SpiderMonkey.
Apple notarization is still a separate step before distribution; macOS may
block downloaded builds that have not been notarized. After notarization,
staple the ticket to the app, recreate the ZIP, and update its SHA-256 file.

With notarization credentials stored in the Keychain, submit the signed ZIP:

```sh
xcrun notarytool submit target/bundle/CyberDog-0.1.0-macOS-arm64.zip \
  --keychain-profile cyberdog-notary
python3 tools/finish_notarization.py SUBMISSION_ID \
  target/bundle/CyberDog-0.1.0-macOS-arm64.zip \
  --keychain-profile cyberdog-notary
```

Use the submission ID returned by Apple. The finishing command waits up to two
hours (rerun with the same ID if needed), checks Apple's accepted archive hash,
staples and validates the ticket, checks Gatekeeper, and recreates the ZIP and
checksum. It refuses to overwrite a ZIP changed during the wait. It also staples
the adjacent app if it still matches the submitted executable. Credentials stay
in Keychain; do not put passwords in the repository or command arguments.

## Run

```sh
cargo run
cargo run -- https://example.com
cargo run -- --no-api https://example.com
cargo run -- --api-only
cargo run -- --api-only --port 8731
cargo run -- --api-only --temporary-profile --port 0
cargo run --release -- --headless --temporary-profile --port 0
cargo run -- fetch https://example.com
cargo run -- filter https://example.com
```

`fetch` and `filter` print cleaned HTML to stdout. `filter` also prints the
script summary on stderr. `--no-api` opens the desktop browser without starting
the loopback agent API. `--api-only` serves the document API without a renderer.
`--headless` runs the full renderer and agent API with no visible window or Dock
activation on macOS. It supports the same live controls and screenshots as the
desktop; the lightweight `--api-only` mode does not.
`--profile PATH` selects an explicit profile. `--temporary-profile` creates a
private profile and removes it on clean shutdown. `--port 0` chooses an available
port, printed on stderr. Agents can finish with `POST /shutdown`; an abrupt kill
or crash may leave the temporary profile for manual cleanup.

The profile directory is `$CYBERDOG_PROFILE`, or the platform data directory
plus `cyberdog`. It holds bookmarks, the allow list, extra blocked domains,
user scripts, and the JavaScript draft. A user script with the same file name
as a bundled script replaces that bundled script.

The app requires `Authorization: Bearer …` or `X-Cyberdog-Token` on every route
except `/health`. A random 256-bit key is generated for each profile. Settings →
Agent API lets you show/copy it or generate a replacement. The key and startup
preference are stored in `agent-api.json`, with owner-only permissions on Unix.
Key rotation disconnects existing agents and invalidates the previous key.
Set `CYBERDOG_TOKEN` to supply a key instead; the UI cannot rotate an environment
override. Keys are never included in `/api`, `/capabilities`, or browser events.

The **API** toolbar button starts or stops the listener without closing the
browser. Settings has a separate startup checkbox (initially enabled).
`--no-api` starts with it off regardless of the saved preference; `--api-only`
explicitly starts it even when the desktop startup preference is off.

## Agent API

The API listens on `127.0.0.1` only. The default port is 8731.

For automatic agent tool discovery, use [built-in MCP](docs/MCP.md).
It exposes 57 named tools with argument schemas and native screenshot results,
and works with visible or headless browsing. Enable **MCP tools with API** in
Settings → Agent API (or the API button's right-click menu). Agents can connect
to `/mcp`, run `cyberdog --mcp` for stdio, or use `cyberdog --mcp --headless` to
own a private browser that closes on disconnect. No Python adapter is required.
`--enable-mcp` enables the endpoint when launching a normal/headless API host.
For agents without
MCP, share the [quickstart](docs/AGENT_QUICKSTART.md) and the complete
[command reference](docs/AGENT_COMMANDS.md) / [JSON catalog](docs/agent-commands.json).

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/health` | Liveness |
| GET | `/api` | Listener state, port, startup preference and key source; no secret |
| GET | `/activity` | Recent redacted API/MCP activity across sessions; optional `?limit=200` |
| GET | `/capabilities` | Available features, limits and renderer availability |
| GET | `/agent-guide` | Built-in guide to live observations, actions, and headless operation |
| POST | `/shutdown` | Close this browser process after acknowledging the request |
| GET/PUT | `/settings` | Read settings/retained data, or save history limits |
| POST | `/data/clear` | Clear selected cache, site data, history or background renderers |
| GET | `/scripts` | Script inventory, enabled state, editability and errors |
| GET/PUT/DELETE | `/scripts/{name}` | Read, save `{ "source" }`, or remove a local fix/override |
| PATCH | `/scripts/{name}` | Set `{ "enabled": false }` |
| POST | `/scripts/reload` | Reload profile scripts from disk |
| POST | `/navigate` | Open `{ "url" }` |
| GET | `/page` | Current page, including cleaned HTML |
| GET | `/snapshot` | Saved title, text, and links; `?live=true` uses live observation |
| GET | `/observe`, `/elements` | Live text, interactive elements, form state, bounds, and snapshot ID; optional `?screenshot=true` |
| GET | `/screenshot` | Viewport PNG with `X-CyberDog-Snapshot-Id` header; renderer required |
| POST | `/actions` | Set fields, click, move, scroll, focus, keyboard input, files, and find |
| POST | `/forms/set` | Alias for `/actions`, primarily for structured form values |
| POST | `/js` | Run JavaScript once: `{ "source", "timeout_ms" }` |
| GET/POST | `/javascript` | Read or set the tab-session mode: `{ "enabled": true }`; desktop required to enable |
| GET | `/javascript/sites` | List saved automatic-JavaScript rules |
| PUT/DELETE | `/javascript/sites/{host}` | Save `{ "enabled": true, "include_subdomains": true }`, or remove a rule |
| GET | `/metrics` | Measured activity, RAM subtotal, download progress, prevented domains, skipped scripts, and document generation |
| POST | `/forms` | Submit an encoded GET/POST form against a document generation; script-free mode |
| POST | `/forms/fill` | Type into a visible field in the shared desktop tab without submitting |
| GET/POST | `/blocklist` | Read the lists, or `{ "enabled": false }` |
| POST | `/blocklist/allow`, `/deny`, `/unallow`, `/undeny` | `{ "host" }` |
| GET/POST | `/bookmarks` | List, search with `?q=`, or create |
| PUT/DELETE | `/bookmarks/{id}` | Edit or delete |
| POST | `/reprocess` | Run fix scripts on the current page again |
| POST | `/back` `/forward` `/reload` `/stop` | History and loading |
| GET | `/tabs` | Tabs, active ID, loading state, and history availability |
| POST | `/tabs` | Create and select a tab: `{}` or `{ "url" }` |
| POST | `/tabs/{id}/activate` | Select a tab |
| DELETE | `/tabs/{id}` | Close a tab |
| POST | `/filter` | Clean a URL without changing the open page |
| GET | `/ws` | Navigation, error, and tab-change events |

Navigation, page, snapshot, and history routes act on the active tab. Each tab
has its own history and loading state; closing the last tab opens a start page.

**Settings → Agent activity** provides a live log of API/MCP calls from visible
and headless sessions. Logs use shared storage outside temporary profiles and
omit keys, field values and private URL parts. [Activity log details](docs/ACTIVITY.md).

The **JS** toolbar button and `/javascript` share the same per-tab preference.
Changing it reloads the displayed HTTP(S) page asynchronously (`202` from the API).
It lasts until switched off or the tab closes; new tabs always start with scripts
off until a matching site rule enables them. Enabled site rules take precedence
over switching their matching page off: disable/remove the rule first. In `--api-only` mode enabling live JavaScript returns `501`; `/js` still
provides independent one-shot execution. While live mode is on, `/back`,
`/forward` and `/reload` also queue desktop actions and return `202`. `/stop`
returns `501` for live mode because Servo does not expose load cancellation.

Settings → Browsing manages the same site rules as `/javascript/sites`.
`google.com` and `reddit.com` are seeded once in `javascript-sites.json`;
deleting them persists across launches. Rules match exact host boundaries and,
optionally, subdomains. The most specific rule wins. An unchecked/disabled rule
opts out of automatic enabling; it does not turn off an already-live tab.
Rules apply on navigation/reload, without discarding current page state when
edited. A matching desktop navigation loads the original URL directly in Servo,
avoiding script-free redirects such as Reddit → old Reddit. Blocked hosts stay
blocked. Automatic enabling is scoped to matching domains: leaving them returns
to script-free browsing, including address-bar navigation, links and redirects.
Explicit manual enabling still lasts for the tab session. A native cross-domain
POST outside an automatic rule is stopped with an explanation; add a destination
rule and submit again. Its body is never silently discarded or replayed as GET.

`GET /javascript` includes the matching `site_rule`. API-only hosts can edit
rules but do not construct a renderer or enable live JavaScript. For a desktop
navigation routed directly to Servo, `/page` and `/snapshot` contain an explicit
live-page placeholder (`status: 0`, not an HTTP response); they do not claim to
be the live DOM. `/metrics` supplies the renderer's sampled URL/title/activity.

For agents, `GET /metrics` returns `activity` (the last desktop sample),
`sampled_at_unix_ms`, `core_download`, `privacy`, and deduplicated `prevented`
counts/domains. Renderer activity is null without the desktop. Inactive tabs may
have older samples. Live JavaScript transfer bytes and skipped external-script
sizes are unknown; unavailable measurements are null. RAM is the attributable
DOM/layout/image-cache subtotal, not total process or GPU memory.

`POST /forms` accepts `generation` from `/metrics` plus `url`, `method`,
`content_type`, and encoded `body`. For example:

```json
{"generation":3,"url":"https://html.duckduckgo.com/html/","method":"POST","content_type":"application/x-www-form-urlencoded","body":"q=cyberdog"}
```

GET form fields belong in the URL query with an empty body. Stale generations
are rejected before networking. API form submissions use the core's cleaned
page flow, not live Servo cookies or DOM controls. Turn live JavaScript off first.

`POST /forms/fill` fills the actual desktop control using native key-down/key-up
events, with website JavaScript either off or on. It replaces the existing value
and waits for the renderer to acknowledge input and verify the result:

```json
{"generation":3,"selector":"input[name=q]","text":"apple vision pro"}
```

Use the current `generation` from `/metrics`. The selector must match exactly
one visible, enabled, writable text input or textarea in the top document.
This first version accepts up to 1024 characters without tabs/newlines or other
control characters; it never sends Enter or requests submission. It does not
assign `.value`, enable website scripts, or broadcast field contents to `/ws`.
Site input handlers still run if that tab already has JavaScript enabled.

The footer indicates agent typing. Human clicks, typing, scrolling, focus changes,
page navigation and tab switches interrupt remaining typing; partially entered
text may remain. A character already handed to the renderer may finish. Concurrent
fills in one tab are rejected, and the operation times out after 15 seconds.
Hidden/disabled/read-only controls, ambiguous selectors and values rejected or
transformed by the page return errors. Input `change` handlers normally wait for
blur, just as when a person types. API-only mode returns `501` for native typing.

For dropdowns, checkboxes, radios, date/time/number/color fields, multiline text,
editable content and files, use the new live [agent interaction API](docs/AGENT_API.md).
It works with site JavaScript off or on, in desktop and `--headless` modes.
`/page` and the default `/snapshot` retain the saved-document contract; `/js`
still runs in a separate engine. Use `/observe` or `/snapshot?live=true` for
the actual renderer state, and `?screenshot=true` to include its image.


## Desktop browsing

Settings has **Browsing**, **Data & memory**, **Page fixes**, and **Agent API** sections. The
data controls and API use the same operations:

```json
{"cache":true,"site_data":false,"history":true,"background_tabs":true}
```

Send this to `POST /data/clear`, choosing the categories needed. Cache means the
renderer HTTP cache. Site data means cookies and local/session web storage;
IndexedDB clearing is not available. Open pages can recreate site data. History
clearing keeps each tab's current document. Releasing background tabs destroys
their renderer and unsaved form state; selecting one loads it again. API-only
mode reports renderer cache/site data as `not_present`.

`PUT /settings` accepts `history_entries_per_tab` (2–128, default 24) and
`history_budget_mib` (1–512, default 64). The budget counts saved document
payloads across tabs, not process RAM. Current documents are preserved even if
they alone exceed the budget; `GET /settings` reports that condition. Desktop
HTTP caching is limited to 128 cache entries, not a fixed byte budget.

The address bar accepts search terms as well as addresses. Its default search
engine is **DuckDuckGo HTML**, using `https://html.duckduckgo.com/html/?q=…` with
encoded terms. Settings → Browsing can select DuckDuckGo HTML or Google; the
choice persists. Agents can set `search_engine` to `duckduckgo_html` or `google`
through `PUT /settings`, alongside the history settings. Explicit URLs, hostnames
with dots, IP addresses, local addresses/ports and absolute file paths still open
directly. The API's `/navigate` remains an explicit URL operation.

**Find in Page** in the View menu (⌘F, or Ctrl+F on other platforms) opens a
search bar. Enter/Shift+Enter and the arrow buttons move between matches with
wrapping; Escape or Done closes it. It searches visible text in the main document,
including text split across inline elements, highlights the current match and
scrolls it into view. It works with website scripts off. Input values, frames
and shadow roots are not included. Large documents are bounded to 100,000 text
nodes, roughly two million text characters and 5,000 matches; a `+` marks a
limited result count.

The page-fix editor and `/scripts` API manage local `.fix` files, including
overrides for the five bundled local cleanup scripts. Names use letters,
digits, hyphens and underscores; source is limited to 256 KiB. Saving compiles
before replacing the working file and reloads the script pack. Invalid syntax
leaves the previous source intact. Changes apply to subsequent loads; use
**Apply fixes to current page** or `POST /reprocess` for the current document.
Disabling a fix persists across launches. Deleting an override restores its
bundled version. The portable upstream modules remain read-only through this
manager; their existing profile-path override mechanism is unchanged.

Agents can read a local source with `GET /scripts/wordpress.fix`, save a new
scoped fix with `PUT /scripts/example-com.fix` and a JSON `source` field, and
preview the result with `POST /filter`. See the bundled local scripts for their
`@domain`, `@priority` and `adjust_document` conventions. Prefer fixes scoped
to the site that needs them.

Repeatable speed and memory tests are documented in [Performance](docs/PERFORMANCE.md).

The tab strip supports opening, selecting, and closing tabs. Each tab keeps its
rendered document and scroll position while you browse another tab. Bookmarks
and Settings open in separate desktop windows. The bookmark manager supports
search, folders, adding, editing, deleting, and opening a bookmark in a tab.

On macOS, the system menu bar provides these shortcuts:

| Shortcut | Action |
| --- | --- |
| `⌘T` | New tab |
| `⌘W` | Close the current tab, or the focused auxiliary window |
| `⇧⌘W` | Close the browser window |
| `⌘L` | Focus and select the address |
| `⌘F` | Find in page |
| `⌘R` | Reload |
| `⌘.` | Stop loading |
| `⌘[` / `⌘]` | Back / forward |
| `⇧⌘[` / `⇧⌘]` | Previous / next tab |
| `⌘D` | Bookmark the current page |
| `⌥⌘B` | Manage bookmarks |
| `⌘,` | Settings |

Only empty toolbar and tab-strip areas drag the window. Page clicks, wheel and
trackpad scrolling, and keyboard input go to the page. The chrome follows the
system light or dark appearance.

HTML forms work in the default script-free view. Trusted browser code uses
native validation and `FormData` to preserve successful controls, duplicate
field names, submit buttons and their action/method overrides. GET query strings
and POST bodies reach the core's policy-checked HTTP loader, and response pages
run through normal cleanup and tab history. Enter and submit-button activation
are supported. Text forms support URL encoding, plain text and multipart
encoding; nonempty file uploads are not yet supported in this mode. A POST
result asks you to resubmit the form when refreshing, rather than dropping its
fields or silently repeating a potentially destructive action.

Reddit's legacy address can redirect to a JavaScript-only sign-in shell. That
case shows an explanation and an explicit reload option instead of a blank
page. The reload uses the originally requested address. Site sign-in and access
checks still apply.

## What a fix script can do

The complete official bundle lives in `assets/scripts/`: 385 FixScript modules,
12 stylesheets, 10 templates, and the original licenses. CyberDog embeds the
original C interpreter, class/token processors, and FixProxy host libraries.
Official scripts keep their original paths and source bytes. Request, document,
and redirect dispatch use the upstream implementation.

Portable community scripts use the usual `use "classes";`, `util/common`
imports, typed `Request` and `Element` hooks, and FixProxy site layout. Place
an override at, for example,
`$CYBERDOG_PROFILE/scripts/site/com/ex/example.com/entry.fix`.
DOM manipulation, URLs, HTTP/TLS/POST and binary streams, resources, clocks,
cryptography, and persistent DataStore use the upstream implementations.
CyberDog adds network policy, cancellation, and execution bounds.

[FixScript compatibility and contribution guide](docs/FIXSCRIPT_COMPATIBILITY.md)
documents the environment, portable examples, limits, and conformance suite.
The import manifest in `assets/upstream/manifest.json` records original hashes
and licenses. FixBrowser / FixProxy and its native libraries are by Martin
Dvorak and their respective contributors; original notices are retained.

The five earlier CyberDog cleanup scripts continue to use the local Rust
interpreter. Their `@domain`, `@priority`, `@hook`, and `applies()` interface
remains available for backward compatibility. New cross-application scripts
should use the upstream environment instead.

The block list is derived from Steven Black's hosts file. See
`assets/blocklist/NOTICE`.

## Rendering

The window shell follows the Rust target. A Mac build draws a Mac toolbar in
the transparent title bar, uses the system font and the native menu bar, and
keeps the traffic lights. Windows and Linux use the shared shell with their
platform fonts. Those targets have not been launched.
The page area is [Servo](https://servo.org/), pinned in `crates/cyberdog`.
Servo is not a dependency of `cyberdog-core`.

CyberDog fetches the page, applies the block list, and runs fix scripts.
Servo paints that cleaned document. HTML is served on the `cdpage:` scheme
with a `<base>` tag and `script-src 'none'`. Page scripts are removed first.
Servo still links SpiderMonkey. Trusted code detects a clicked control without
running website scripts. The footer then offers **Reload with JavaScript**;
the same option is always available from the address field's globe/lock icon.
This loads the actual HTTP(S) URL through Servo, preserving its origin, cookies,
response policies and JavaScript state. The setting applies to the tab session;
links and forms keep using native Servo navigation while it is enabled. The JS
toolbar button changes the mode directly. The popover also
provides **Reload without JavaScript**. Reloading starts the page over, so
unsaved page state is not carried across modes. The explicit `/js` API still
uses the separate throwaway `boa` engine.

[JavaScript reload behavior](docs/ON_DEMAND_JAVASCRIPT.md) describes the mode
switch, scope and renderer checks.

The footer shows a measured tab RAM subtotal and transfer progress such as
`25 MiB / 150 MiB @ 10 MiB/s`. For script-free pages, progress includes the main
HTML and HTTP image, CSS and font bodies. The total covers resources discovered
so far and can increase; `?` means an active response has no known length.
Script-free resource downloads use six bounded workers, with a 30-second
request deadline and a 64 MiB per-resource limit. Redirect destinations are
checked before fetching. Transfers stop contributing to the next document's
counters when a tab navigates or closes. Byte counts are decoded payload bytes,
not HTTP/TLS overhead, and omit private FixScript helper requests.

Click the globe/lock icon for RAM, transfer totals and speed, resources prevented,
network requests blocked, resource URLs removed before loading, affected domains,
omitted external script counts, and removed inline script source bytes. The
popover owns its wheel/trackpad input while it overlaps the document. Protection
counts include concrete resource URLs removed during cleanup; they do not guess
requests that disabled ad scripts would have generated. A listed domain can
still serve other allowed resources. External script sizes are
unknown because those scripts were never downloaded. RAM covers attributable
DOM, layout and image-cache allocations; shared engine memory, GPU allocations
and unreported heaps are excluded. In JavaScript mode, Servo's native networking
does not expose byte counters, so transfer bytes are marked unavailable. RAM
is also unavailable when multiple live tabs share a URL and Servo cannot
separate their allocations.

Servo's image, CSS, and font requests, including redirect targets, pass through
CyberDog's block-list policy before loading. Core HTTP fetches also check every
redirect target before requesting it, reject non-HTTP redirect schemes, and
remove credential headers when an origin changes.

Each tab has its own Servo view. The renderer captures the current offscreen
framebuffer after resizing and uses the window context for egui painting.
`/screenshot` captures that page framebuffer on demand. `include/cyberdog.h` is
the C ABI a future iOS or Android shell can call.

## Limits

CyberDog is not trying to match Chrome or Firefox. There is no extension
system or sync account. Website JavaScript requires a saved site exception or
an explicit reload. Tabs are session state;
bookmarks and settings are saved in the profile. Windows, Linux, and mobile
shells need platform testing or implementation. Headless mode currently uses
a hidden native rendering window and still needs a working graphics session;
display-server-free Linux operation has not been validated.

## Repository layout

| Path | Contents |
| --- | --- |
| `crates/cyberdog` | Desktop shell, command-line entry point, and headless renderer |
| `crates/core` | Browsing sessions, networking, page cleanup, profiles, and agent actions |
| `crates/api` | Authenticated loopback HTTP API and built-in MCP server/client |
| `crates/upstream-runtime` | FixBrowser / FixProxy C runtime and Rust adapter |
| `crates/fixscript` | Local Rust interpreter for CyberDog cleanup scripts |
| `crates/blocklist` | Domain filtering and allow/block overrides |
| `assets` | Bundled scripts, upstream resources, blocklist, and application artwork |
| `vendor/servo-net` | Patched Servo networking component with its original license |
| `docs` | Agent setup, API reference, compatibility, and performance notes |
| `tools` | Cross-platform releases, Servo updates, notarization, benchmarks, and development checks |

## License

CyberDog's original code is licensed under the [MIT License](LICENSE).
Bundled third-party code and assets retain their own licenses and notices:

- Martin Dvorak's [FixBrowser / FixProxy runtime](crates/upstream-runtime/vendor/LICENSE.txt), Zlib,
  and [supporting resources](assets/upstream/fixbrowser-0.4/LICENSE.txt).
- [Official FixScript bundle](assets/scripts/UPSTREAM.md), CC0 unless a file
  states otherwise.
- [Servo](https://github.com/servo/servo), MPL-2.0, including the
  [modified networking component](vendor/servo-net/CYBERDOG-PATCH.md).
- [Blocklist attribution](assets/blocklist/NOTICE).

Every release package includes Servo's MPL-2.0 license, its exact upstream source
URL, dependency notices, and the modified networking component's complete source
in `Sources/servo-net` (inside `CyberDog.app/Contents/Resources` on macOS).
That component and CyberDog's changes to it remain available under MPL-2.0.
Other dependencies retain their own licenses; CyberDog's MIT license applies
to its original code.
