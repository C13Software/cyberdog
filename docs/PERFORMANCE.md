# Performance checks

UI polish, responsive shared control, startup speed and bounded retained data
are acceptance criteria for CyberDog. Test changes with actual input and a
repeatable workload. Rust and disabled JavaScript help, but do not by themselves
establish a memory or speed guarantee.

## Reproduce

Run from the repository root. Use the same machine, build profile and fixture;
avoid concurrent compilation while collecting timings.

```sh
cargo build -p cyberdog
python3 tools/benchmark.py --output /tmp/cyberdog-api.json
cargo test -p cyberdog --bin cyberdog benchmark_chrome_large_document -- --ignored --nocapture --test-threads=1
cargo test -p cyberdog --test scroll_performance -- --ignored --nocapture --test-threads=1
```

The Python harness uses the standard library, starts its own loopback fixture
and authenticated API process, and creates an isolated temporary profile. It
measures startup to health, cold navigation, eight rounds of small/large
navigation, snapshot extraction and a search POST, sampled process RSS, and
shutdown. It checks returned content, the history cap, clean process exit and
temporary-profile removal. It does not touch an existing browser session.
Use `--binary PATH` and `--iterations N` to compare builds. RSS is sampled every
100 ms and may miss short peaks.

To compare the smaller agent build, keep copies of each binary:

```sh
cargo build -p cyberdog --no-default-features
cp target/debug/cyberdog /tmp/cyberdog-agent-benchmark
python3 tools/benchmark.py --binary /tmp/cyberdog-agent-benchmark
cargo build -p cyberdog
```

The final command restores the desktop build. Use `--release` consistently for
release comparisons; measurements below are debug builds. First launches of
newly copied macOS binaries can have substantial extra cost, so record both
first and subsequent launches instead of conflating them.

The scrolling test uses real Servo wheel input on 2,000 article cards at
1000 × 700, six warmups and 60 samples per path. It compares DOM wheel dispatch
with direct compositor scrolling for script-free pages. It also checks nested
overflow scrolling, live JavaScript `preventDefault()` and absence of new
frames during a short idle interval. It requires a software OpenGL adapter.
Its 1 ms event-loop polling, software rendering and lack of the OS compositor
mean it is **not a physical display latency or desktop FPS measurement**.

The chrome test renders 240 egui frames around a saved 12,000-paragraph
document after 12 warmups. It measures chrome CPU work only, excluding Servo.

## Baseline and changes, November 2026

Host: Apple M4, macOS arm64, Rust 1.99.1. Raw samples are in
[`benchmarks/`](benchmarks/). These runs are local fixtures, not internet
benchmarks or results for every website.

| Measurement | Before | After |
| --- | ---: | ---: |
| Chrome frame CPU, median | 8.96 ms | 0.21 ms |
| Chrome frame CPU, p95 | 9.19 ms | 0.23 ms |
| Script-free wheel to next painted frame, median | 44.24 ms | 23.09 ms |
| Script-free wheel to next painted frame, p95 | 45.78 ms | 24.37 ms |

Chrome reads now share immutable page documents instead of cloning their HTML,
source and blocks on every frame. Popup invalidation uses document generations
instead of hashing the full source. Desktop redraws paint Servo only when a new
page frame or resize requires it; chrome updates reuse the existing framebuffer.

Script-free pages route wheel movement directly to Servo's hit-tested
compositor path. Live pages still dispatch DOM wheel events so website handlers
can cancel scrolling. The benchmark's idle interval produced zero new frames.

| API-only workload | Desktop-linked binary | Agent-only binary |
| --- | ---: | ---: |
| Debug executable size | 433 MiB | 66 MiB |
| Warm launch to health, fresh profile | 230 ms | 198 ms |
| Sampled peak process RSS | 118.5 MiB | 62.5 MiB |
| Clean shutdown | 19 ms | 9 ms |

Neither API-only process constructs a renderer; the agent-only binary also
omits its dependencies. Warm launches were measured sequentially after both
binaries had previously launched. First launches of copied binaries took
roughly 4.3 s for the desktop-linked build and 1.1 s for the agent build, so the
warm numbers should not be presented as first-launch promises. The small
navigation and search POST medians were around 4 ms. The larger fixture still
costs roughly a quarter second in debug mode; parsing and fix processing remain
areas to profile on more representative workloads.

History defaults to 24 entries per tab and 64 MiB of saved document payload
across tabs, with current documents preserved. This workload finished with 24
entries and about 4.7 MiB retained. That budget excludes renderer, allocator and
GPU memory. Settings exposes the limits and an explicit background-tab release
action. HTTP cache weighting is capped at 128 entries, not 128 MiB.

## UI and regression checks

```sh
cargo test --workspace --offline
cargo test -p cyberdog --test forms --test page_activity -- --ignored --test-threads=1
cargo test -p cyberdog --test layout_stack -- --ignored --test-threads=1
cargo test -p cyberdog --bin cyberdog render_settings_review_artifacts -- --ignored --nocapture
```

The settings review renders the actual egui controls in both themes to PPM
files under `/tmp/cyberdog-ui-review` (override with `CYBERDOG_REVIEW_DIR`). Layout
tests cover the minimum browser window, footer metrics, popover scrolling and
reaching settings actions at 650 × 460. Native form tests exercise input events
and focus interruption; activity tests verify cache and web-storage clearing.
The OS-level preview attachment timed out in this pass, so these rendered
artifacts and input tests do not substitute for a final desktop smoke test.

Next profiling targets are real-site scrolling on the native display, release
builds, image-heavy pages and sustained multi-tab memory. Timing tests report
distributions instead of imposing machine-specific CI cutoffs. Smooth behavior
on a hypothetical PowerPC port is an efficiency aspiration; this work has not
implemented or measured that platform.

## Style-worker stack regression

The November 11 Google search crash report shows `StyleThread#1` overflowing
while recursively laying out blocks through Rayon. A deterministic fixture
reproduced the same process abort with 64 nested wrappers, sibling blocks and
30 JavaScript-created result cards. No Google content or network is needed.

The pinned Stylo version defaults to a 512 KiB worker stack, even in debug
builds. `.cargo/config.toml` now uses its supported compile-time
`SERVO_STYLE_THREAD_STACK_SIZE_KB` setting to reserve 8 MiB per style worker,
matching Servo's script-thread stack. Parallelism stays unchanged. Reserved
address space is distinct from resident memory; deeper layouts can commit
more stack pages. The API-only build without desktop dependencies is unaffected.

The fixture aborted with the old setting and passed rendering, three viewport
resizes and scrolling with the new setting. It still emitted the macOS texture
warning, demonstrating that warning can occur independently of this crash.
The earlier timing baselines above predate this stack-size change.

An optional live smoke check can follow the deterministic fixture in the same
fresh renderer session:

```sh
CYBERDOG_LAYOUT_SMOKE_URL='https://www.google.com/search?q=apple+vision+pro' cargo test -p cyberdog --test layout_stack -- --ignored --nocapture --test-threads=1
```

Its report includes the final URL, title, heading count and a short text sample
so a challenge/error page cannot be mistaken for verified search results.
