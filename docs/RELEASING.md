# Building and publishing CyberDog

The [Release workflow](../.github/workflows/release.yml) runs native builds for
Windows x64, Linux x64, macOS Apple Silicon and macOS Intel. It uses standard
GitHub-hosted runners. No signing credentials are required for preview builds.

## Publish a release

1. Set `workspace.package.version` in `Cargo.toml` and update `Cargo.lock` when
   changing the application version. Commit and push the reviewed source.
2. In GitHub Actions → Release → Run workflow, enter a matching tag, such as
   `v0.1.0-preview.1`. Leave **publish** off to test the workflow, or enable it to
   publish after every platform passes. Use **platform** to check an individual
   OS without publishing; publication requires **all**. A pushed `v*` tag also
   builds and publishes all platforms.
3. Review the resulting assets and build logs. A failed platform prevents the
   entire release from publishing. A version containing a suffix is marked as a
   prerelease. Existing public releases are never overwritten.

Each run resolves the newest published, non-prerelease Servo release once.
`tools/update_servo.py` resolves the tag to an exact commit, refreshes the
vendored networking component, reapplies CyberDog's redirect policy fix, and
records Servo's Rust toolchain. A change to that hook stops preparation for
review. Other upstream API incompatibilities stop compilation or tests.

Preparation updates `Cargo.lock` when Servo's dependency declarations change;
otherwise it keeps the committed lockfile. Every native build enforces `--locked`.
Preparation creates one source archive shared by all four builds.
`SERVO.json` records the upstream tag/revision/archive hash;
`BUILD-INFO.json` adds the CyberDog commit and lockfile hash. These files accompany
every binary package. The workflow does not commit refreshed pins back to main.

The workflow checks core tests, MCP catalog checks, packaged startup outside
the checkout, authentication, navigation, cleanup and shutdown. macOS and Linux
also capture a rendered page; Linux uses Xvfb and Mesa software rendering.
Windows CI checks the API host; interactive graphics and full desktop behavior
still require testing on real Windows machines.
Run `cargo test-portable` locally to use the same core-test features and release
profile as CI. The desktop build and packaged smoke checks are separate steps.

## Reproduce a published build

Download the release's **`CyberDog-VERSION-source.tar.gz` asset** and verify its
SHA-256 file. GitHub's automatic source ZIP/tar links contain the tagged checkout,
which may have an older Servo pin than the prepared release source. Extract the
prepared archive, install the prerequisites below, and run:

```sh
cd cyberdog
cargo build --release --locked -p cyberdog
python3 tools/package_release.py --version 0.1.0-preview.1
```

Use the version in `BUILD-INFO.json`. Rustup installs the recorded Rust version.
Do not run the Servo updater when reproducing a release. Native compilers,
system libraries and signing timestamps mean these are source-reproducible
instructions, not a promise of byte-identical archives.

To refresh a development checkout instead:

```sh
python3 tools/update_servo.py                 # newest stable release
python3 tools/update_servo.py --tag v0.9.0   # a particular published release
cargo test --workspace --locked
cargo build --release --locked -p cyberdog
```

Commit the changed manifests, `Cargo.lock`, `rust-toolchain.toml`, `SERVO.json`,
and `vendor/servo-net` together after reviewing and testing them.

## Native prerequisites

- **macOS 13+:** Xcode command-line tools, Rustup, Python 3.12+, CMake and
  pkg-config. Build on the processor architecture you intend to distribute.
- **Windows x64:** Visual Studio 2022 C++ build tools and Windows SDK, LLVM
  (set `LIBCLANG_PATH` to its `bin` directory and `CC`/`CXX` to `clang-cl`),
  CMake, Rustup and Python 3.12+.
  Run from an x64 developer command prompt so `VCToolsRedistDir` identifies
  Microsoft's redistributable runtime files. The ZIP includes those DLLs.
  Run `python tools/bootstrap_windows.py` before building to install Servo's
  checksum-pinned MozTools 4.0 bundle under `target/dependencies`.
  Set `MOZTOOLS_PATH` to that printed installation path, `PYTHON` and `PYTHON3`
  to your Python executable, and `LD` to `lld-link`. The GitHub workflow sets
  these environment variables automatically.
  Enable Git's long-path support (`git config --global core.longpaths true`)
  for Servo's test-tree filenames. Keep `CARGO_HOME` on the same drive as the
  checkout for SpiderMonkey's native build. CI uses a short cache path on that drive.
  When using Git Bash, set `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER` to the
  absolute path of Visual Studio's x64 `link.exe` so Git's utility of the same
  name cannot shadow it.
- **Linux x64:** Ubuntu 24.04, Rustup, Python 3.12+, Clang, LLVM tools, CMake, pkg-config,
  and the fontconfig, FreeType, EGL/OpenGL, X11, xkbcommon, Wayland, GTK 3,
  libxdo, OpenSSL and udev development packages listed in the workflow.
  The portable archive uses system libraries; it is not an AppImage or a
  statically linked build for every distribution.

Servo's first build is large and can take substantial time. The current feature
configuration builds SpiderMonkey from source, using MozTools on Windows.
The workflow tests and builds in the release profile to reuse compiled
dependencies and limit disk usage.

## Licenses and signing

All packages carry CyberDog's MIT license, Servo's MPL-2.0 license, a dependency
inventory and notices, credits for Martin Dvorak's FixBrowser/FixProxy scripts
and runtime, and the complete modified `servo-net` source. The recorded Servo
revision links to the unchanged upstream source. Third-party code keeps its
original license.

The current macOS workflow ad-hoc signs and verifies each app. Windows binaries
are unsigned. These previews may trigger operating-system download warnings.
For Developer ID signing and notarization, use `tools/bundle_macos.py` and the
notarization instructions in the [README](../README.md#build). Signing identities
and credentials must stay outside the repository.
