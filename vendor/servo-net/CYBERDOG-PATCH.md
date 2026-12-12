# CyberDog networking patch

Source: Servo [v0.9.0](https://github.com/servo/servo/releases/tag/v0.9.0), commit `d3c09dcb1e33f1106af961a2bb2e9db953b1edf8`, `components/net`.

Servo is licensed under MPL-2.0. Its license, source headers, and tests are retained.

CyberDog changes `WebResourceRequest.url` from `request.url()` to
`request.current_url()` so policy checks see each redirect destination
before network access. This is the only Rust modification.

The component's workspace metadata and dependencies are expanded into its
manifest. All Servo dependencies use the same exact Git revision.
Regenerate this directory with `python3 tools/update_servo.py`.
