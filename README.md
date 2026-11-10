# CyberDog

CyberDog is a small cross-platform browser. A Rust core fetches pages, blocks
tracker and ad domains, and runs [FixScript](https://www.fixscript.org/) to
make the page readable. JavaScript is not kept alive. When a page cannot be
fixed any other way, you can run a script once in a throwaway engine that is
destroyed as soon as it returns.

The name honors the 1996 Apple browser.

## Build

Stable Rust is enough. The window embeds Servo at rev
`5f401f869756b5f73b91201ca6d765c88e2ef3be`, which is built with Rust 1.99.
The first build also needs `cmake` and `pkg-config`. It clones Servo and
compiles it, so that build is long and large. Later builds are ordinary.

```sh
cargo build --release
cargo test --workspace
```

The binary is `target/release/cyberdog`. `STATUS.md` records what is
implemented and what is still open.

## Run

```sh
cargo run
cargo run -- https://example.com
cargo run -- --api-only
cargo run -- --api-only --port 8731
cargo run -- fetch https://example.com
cargo run -- filter https://example.com
```

`fetch` and `filter` print cleaned HTML to stdout. `filter` also prints the
script summary on stderr.

The profile directory is `$CYBERDOG_PROFILE`, or the platform data directory
plus `cyberdog`. It holds bookmarks, the allow list, extra blocked domains,
user scripts, and the JavaScript draft. A user script with the same file name
as a bundled script replaces that bundled script.

Set `CYBERDOG_TOKEN` to require `Authorization: Bearer …` or
`X-Cyberdog-Token` on every route except `/health`.

## Agent API

The API listens on `127.0.0.1` only. The default port is 8731.

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/health` | Liveness |
| POST | `/navigate` | Open `{ "url" }` |
| GET | `/page` | Current page, including cleaned HTML |
| GET | `/snapshot` | Title, text, and links |
| GET | `/screenshot` | `501`. There is no pixel backend yet. Use `/snapshot`. |
| POST | `/js` | Run JavaScript once: `{ "source", "timeout_ms" }` |
| GET/POST | `/blocklist` | Read the lists, or `{ "enabled": false }` |
| POST | `/blocklist/allow`, `/deny`, `/unallow`, `/undeny` | `{ "host" }` |
| GET/POST | `/bookmarks` | List, search with `?q=`, or create |
| PUT/DELETE | `/bookmarks/{id}` | Edit or delete |
| POST | `/reprocess` | Run fix scripts on the current page again |
| POST | `/back` `/forward` `/reload` `/stop` | History and loading |
| GET | `/tabs` | The single history stack |
| POST | `/filter` | Clean a URL without changing the open page |
| GET | `/ws` | Navigation and error events |

## What a fix script can do

Bundled scripts live in `assets/scripts/`. They use a Rust interpreter for the
base language plus the class syntax those scripts need (`use "classes"`,
methods, string `+`). This is not the upstream FixBrowser `classes.fix` token
processor, and unmodified FixBrowser 0.4 scripts are not claimed to run.

Comment tags select a script:

```
// @domain *
// @priority 0
```

`@domain example.com` matches that host and its subdomains. No domain and no
`applies()` function means the file is a library. Lower priority runs first.
Entry points are `handle_request` and `adjust_document`.

The block list is derived from Steven Black's hosts file. See
`assets/blocklist/NOTICE`.

## Rendering

The window shell follows the Rust target. A Mac build draws a Mac toolbar in
the transparent title bar, uses the system font and the native menu bar, and
keeps the traffic lights. Windows and Linux builds compile their own toolbar
metrics and fonts in the same shell. Those two layouts have not been launched.
The page area is [Servo](https://servo.org/), pinned in `crates/cyberdog`.
Servo is not a dependency of `cyberdog-core`.

CyberDog fetches the page, applies the block list, and runs fix scripts.
Servo paints that cleaned document. HTML is served on the `cdpage:` scheme
with a `<base>` tag and `script-src 'none'`. Page scripts are removed first.
Servo still links SpiderMonkey. There is no switch in current Servo to leave
it out, and CyberDog does not call `evaluate_javascript`. Last-resort
JavaScript stays in the throwaway `boa` engine.

On this Mac, a debug window painted `https://example.com/` and a local page
with CSS, an inline SVG, and a PNG fetched by Servo. The blit callback logged
`GL_INVALID_OPERATION`. The pages still painted.

Images and CSS are loaded by Servo from the page's own URL. Those subresource
requests do not pass through the CyberDog block list yet. `/screenshot` stays
`501` until a pixel capture is wired. `include/cyberdog.h` is the C ABI a
future iOS or Android shell can call. `--api-only` does not open a window.

## Limits

CyberDog is not trying to match Chrome or Firefox. There is no extension
system, no sync account, and no long-lived JavaScript. The window paints
pages, and `/screenshot` still returns an error. Subresource loads are
classified with the block list when a script calls `http_get`. Servo's own
image and CSS fetches are not.
