# CyberDog

CyberDog is a cross-platform browser and agent host, named in honor of the 1996 Apple browser. The application core is Rust. It renders modern HTML and CSS, blocks trackers and ads by default, and uses existing FixProxy-style fix scripts as the primary way to make pages usable. JavaScript runs only as an explicit last resort: a temporary context is created, the script runs, and the context is destroyed.

It is meant to be comfortable for people, with a useful interface and bookmarks, and easy for agents to drive through a local API.

## Principles

- Rust for the core, the fix-script interpreter, the network layer, and the API.
- Existing fix scripts stay in their original form. Only the interpreter is written in Rust.
- No permanent client-side JavaScript.
- Fix scripts are the primary path. On-demand JavaScript is the last resort and never leaves a long-lived engine running.
- An embedded blocklist stops tracker and ad domains. Allowlist overrides come from the API and the interface.
- The local API is agent-first, and resource use stays low.

## Behavior

Requests are intercepted and checked against an embedded blocklist derived from StevenBlack Unified, or an equivalent MIT-licensed list. Matching domains are blocked.

After a page is fetched, applicable fix scripts rewrite it into usable HTML and CSS. That includes site-specific and generic handlers such as WordPress, Disqus, and comment systems. Servo renders the rewritten page, or the original page when no fix applies. JavaScript does not run unless a person or an agent explicitly asks for it.

The localhost API, over HTTP, WebSocket, or both, can navigate, read cleaned page content, take a screenshot or DOM snapshot, trigger temporary JavaScript with a timeout, manage the blocklist and bookmarks, and force a page through the fix scripts again.

The interface has an address bar, back, forward, reload, and stop, plus bookmarks with folders and search. It shows when fix scripts rewrote the page and offers a clear control for last-resort JavaScript. Settings cover the blocklist, updates, and preferences. The layout works on desktop and mobile.

Bookmarks are stored on disk and are available both in the interface and through the API.

## Platforms

macOS, Windows, Linux, iOS, iPadOS, and Android. The shared core is Rust. Platform-specific interface code exists only where that core is not enough. Each platform ships as a single binary or a simple package where possible, with the blocklist and fix scripts bundled. Blocklist and fix-script auto-update is optional.

The rendering backend is Servo, and it can be replaced if a mobile target requires a different engine.

## Non-goals

CyberDog does not aim for full Chrome or Firefox parity. It does not keep JavaScript running, ship an extension system, add sync or cloud accounts, or rewrite the fix scripts in Rust.

## Workspace

| Crate | Package | Role |
| --- | --- | --- |
| `crates/fixscript` | `fixscript` | Tree-walking FixScript interpreter for CyberDog fix scripts |
| `crates/blocklist` | `cyberdog-blocklist` | Embedded tracker and ad domain blocklist |
| `crates/core` | `cyberdog-core` | Browser core |
| `crates/api` | `cyberdog-api` | Local agent HTTP API |
| `crates/cyberdog` | `cyberdog` | Desktop application binary |

The workspace uses Rust edition 2021 and is licensed under the MIT License.

## Build

```bash
cargo test
cargo build
```

`cargo test` runs the workspace tests. `cargo build` produces the `cyberdog` binary.

## Assets

`assets/images` holds the robot-dog logo and the platform icon kits for macOS, Windows, Linux, and iOS. `assets/images/README.txt` describes each file.

`assets/blocklist/domains.txt.gz` is a compressed hostname list derived from [StevenBlack/hosts](https://github.com/StevenBlack/hosts), which is MIT licensed. See `assets/blocklist/NOTICE` for the fetch date and attribution. Local comments, allowlist overrides, and the surrounding loader are part of CyberDog.
