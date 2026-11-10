# CyberDog

CyberDog is a desktop browser and agent host. This repository is the Rust workspace for that application. The FixScript interpreter is implemented. The browser core, domain blocklist loader, and local agent API are reserved crates and do not run yet.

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

`cargo test` runs the FixScript interpreter tests. `cargo build` produces the `cyberdog` binary.

## Assets

`assets/images` holds the robot-dog logo and the platform icon kits for macOS, Windows, Linux, and iOS. `assets/images/README.txt` describes each file.

`assets/blocklist/domains.txt.gz` is a compressed hostname list derived from [StevenBlack/hosts](https://github.com/StevenBlack/hosts), which is MIT licensed. See `assets/blocklist/NOTICE` for the fetch date and attribution. Local comments, allowlist overrides, and the surrounding loader are part of CyberDog.
