# Contributing to CyberDog

Read the [README](README.md) for setup and [STATUS.md](STATUS.md) for current
coverage and limitations. Run commands from the repository root so Cargo loads
the renderer settings in `.cargo/config.toml`.

## Development checks

Use Rust 1.99.1, a C11 compiler, CMake, and pkg-config. The desktop build compiles
the pinned Servo revision and needs substantial disk space and time on its
first run. Python 3 is used by the development and packaging tools.

```sh
cargo test --workspace --locked
python3 tools/test_cyberdog_mcp.py
```

For core and API work without building Servo or opening a desktop window:

```sh
cargo test --workspace --no-default-features --locked
```

Renderer integration checks need a graphics session. Follow
[Performance checks](docs/PERFORMANCE.md) for the opt-in renderer fixtures and
benchmarks, and [MCP](docs/MCP.md) for managed headless checks. Use temporary
profiles for experiments so tests do not change your normal browser data.

## Changes

Keep changes focused and describe the user-visible behavior and relevant
validation in the pull request. Add regression coverage for behavior changes
and update the matching API or workflow documentation. Report which platform
you tested; Windows and Linux desktop behavior remains unvalidated.

When changing MCP tools, regenerate the checked-in references and run the
catalog checks:

```sh
python3 tools/cyberdog_mcp.py --reference > docs/AGENT_COMMANDS.md
python3 tools/cyberdog_mcp.py --catalog > docs/agent-commands.json
python3 tools/test_cyberdog_mcp.py
```

Preserve upstream source and license notices. See the
[FixScript compatibility guide](docs/FIXSCRIPT_COMPATIBILITY.md) before changing
the bundled runtime or adding portable site scripts.

Keep personal profiles, API tokens, environment files, signing credentials, and
build output out of commits. Use your GitHub-provided noreply email for commit
attribution if you want to keep your personal email private.
