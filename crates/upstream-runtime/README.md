# Upstream FixScript runtime

This crate compiles the original FixBrowser 0.4 FixScript interpreter and the
native libraries used by FixProxy. Sources under `vendor/` retain their original
bytes and license notices. Their upstream Zlib-style licenses and third-party
notices apply; this adapter does not relicense those files as CyberDog code.

`build.rs` embeds both the supporting FixBrowser modules and CyberDog's
`assets/scripts` tree. Binaries therefore do not need the Downloads folder or a
source checkout at runtime. Profile `scripts/` entries override bundled site
modules and resources. The original class/token processors, import semantics,
DOM/query implementation, URL logic, cryptography, time, and datastore helpers
are executed by the upstream runtime rather than reimplemented by Rust.

The small `src/bridge.c` adapter provides rooted loaders, profile paths,
string-based host callbacks, captured diagnostics, embedded resources, and heap
lifetimes. Compile-time symbol substitutions adapt the executable-relative
loader and nested-heap setup without modifying vendored sources. Builds on
Windows also provide a narrow `unistd.h` compatibility header for
`crypto.c`, whose Windows path uses CryptoAPI instead of POSIX file APIs.
A Windows-only FixIO wrapper maps wide error formatting to MSVC's CRT and gives
the process-handle sentinel its proper Windows type. These adaptations live
under `src/windows/`; the upstream files and their attribution remain intact.
Native TCP operations pass through `src/network_guard.c` for domain approval, cancellation,
transfer bounds, and bounded connect/read/write waits. DNS resolution and native
parser calls remain synchronous boundaries. The VM's own time limit bounds
FixScript loops, including nested script heaps.

The Rust `Runtime` is intentionally bound to its creating thread. It passes one
JSON string to a runner function and receives one JSON string. This is only the
integration boundary; actual script values, handles, classes, imports, and token
processors retain upstream semantics.

`selector_guard.c` supplies a narrow compatibility extension for the legacy
`[first,second]` attribute selectors present in the official AMP script. It
normalizes those selectors to adjacent attributes while preserving standard
selectors, quoted commas, and escapes. The bundled scripts remain unchanged.
