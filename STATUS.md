# CyberDog status

What is in the tree, what was checked, and what is still open.

## Checked

Host: rustup stable, rustc 1.99.1, cargo 1.99.1, `aarch64-apple-darwin`.
`cargo build -p cyberdog` finished. The link step printed one warning that
the unwind section is larger than 16MB. That comes from the Servo binary
size. Cargo also prints `invalid type: boolean true, expected a map` while
reading a Servo tidy test fixture. The build still finishes.

A debug launch opened a window, printed `CyberDog API at http://127.0.0.1:8731`,
and painted `https://example.com/` plus a local page. The local page showed
a blue CSS heading, a blue border, an inline SVG, and the Rust logo fetched
by Servo from `https://www.rust-lang.org/logos/rust-logo-32x32.png`.
`GET /health` returned ok. `GET /screenshot` returned 501
`{"error":"no pixel backend","snapshot":"/snapshot"}`. The blit callback
logged `GL_INVALID_OPERATION` on the first paint and again in the last
seconds before the process exited 0. `--api-only` was not started again
while that window held port 8731.

A previous session reported `cargo test --workspace --offline --no-fail-fast`
exited 0: fixscript 10, blocklist 2, core 3, api 1. This file does not
re-run that suite. A previous curl check of `--api-only --port 18731`
covered `/health`, `/navigate`, `/snapshot`, `/screenshot` 501, bookmarks,
and `/page`.

## What works

### Crates

- `fixscript`: Rust tree-walking FixScript VM.
- `cyberdog-blocklist`: embedded StevenBlack domain list, MIT. Gzip at `assets/blocklist/domains.txt.gz` (78215 domains, fetched 8 November 2026). See `assets/blocklist/NOTICE`.
- `cyberdog-core`: fetch, policy, scripts, session. Library type is `rlib`. No Servo dependency.
- `cyberdog-api`: loopback agent API.
- `cyberdog`: desktop binary and window. Servo is a git dependency of this crate only, rev `5f401f869756b5f73b91201ca6d765c88e2ef3be`, feature `bundled`, multiprocess off.

### FixScript

The VM covers the subset the bundled scripts use: classes mode (`use "classes"`), methods, `.length`, string `+` in classes mode, ordered hashes, statement expressions, and short-circuit `&&` / `||`. That subset is local to this crate. Upstream FixBrowser `classes.fix` is separate, and unmodified FixBrowser 0.4 scripts stay outside the supported set.

### Block list

Matching walks parent domains, matches IP addresses exactly, and lets allowlist rules override. The list applies to main navigation and to script `http_get`.

### Bundled scripts

Files in `assets/scripts`:

- `generic.fix`: strip `script` and `iframe`, promote `noscript`, copy `data-src`, AMP canonical redirect.
- `tracking.fix`: strip tracking query params on links.
- `clutter.fix`: cookie banners.
- `wordpress.fix`: admin bar.
- `reddit.fix`: redirect www and new Reddit to `old.reddit.com`.

A profile script with the same filename replaces the bundled source. Scripts run on a dedicated thread named `cyberdog-scripts`.

### Network and browser

Schemes are `http`, `https`, and `file`. Other schemes, including `javascript:`, fail the fetch. Body cap is about 8MB, redirects stop at 10, and the client timeout is about 20 seconds. User agent is `CyberDog/0.1 (no-js)`.

History, back, forward, reload, stop, and a generation counter so a stale navigation does not commit. Bookmarks have folders, search, and add, edit, and delete. Hosts can be allowed or denied, and the block list can be turned off. Last-resort JavaScript uses `boa_engine` 0.20: create a context, eval, drop the context. The welcome page is `cyberdog:home`.

The four earlier `cyberdog-core` dead-code warnings were fixed in source. `Bookmarks::search` walks `Bookmarks::list`. `set_html` sets `ACTION_CONTENT_REPLACE`. `MapLoader` is test-only. The Servo build did not print those warnings.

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
- `GET /tabs`
- `POST /filter`
- WebSocket `/ws` with events `Navigated` and `Error`

`fetch` and `filter` print cleaned HTML and do not open a window. `--api-only` serves the API and does not open a window. The profile is `CYBERDOG_PROFILE`, or the platform data directory plus `cyberdog`.

### Window

`crates/cyberdog/src/shell/` is the window. The shell follows `cfg(target_os)`. Mac uses a transparent full-size title bar, a 52px toolbar, SF fonts when those files exist, and a muda menu bar. Windows and Linux use their own toolbar metrics and fonts in the same functions. Those two layouts compile here and were not launched. Menu commands were not clicked one by one.

HTML documents are served on `cdpage:` with a CSP of `script-src 'none'; object-src 'none'` and a `<base>` tag. Non-HTML responses load the original URL. SpiderMonkey is still linked. `evaluate_javascript` is not called. `include/cyberdog.h` declares the C ABI. `cyberdog-core` stays an rlib.

## Open

- The egui blit callback logs `GL_INVALID_OPERATION`. Checked pages still painted.
- Servo image and CSS loads do not pass through the CyberDog block list. A remote PNG did paint.
- `GET /screenshot` stays 501 until `WebView::take_screenshot` is wired. A stand-in PNG stays out.
- Windows and Linux chrome, and the iOS and Android shells. `include/cyberdog.h` is the C ABI those mobile shells can call later.
- Full upstream `classes.fix` and the FixBrowser 0.4 script pack.
- Auto-update of the block list and the fix scripts.
- Menu commands were not exercised one by one.

## Not in this milestone

- Chrome or Firefox parity.
- A permanent JavaScript engine for pages.
- An extension system.
- Sync accounts.
- Rewriting fix scripts into Rust.
- Vendoring FixBrowser.
