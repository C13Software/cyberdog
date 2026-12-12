# CyberDog networking patch

Source: Servo `5f401f869756b5f73b91201ca6d765c88e2ef3be`, `components/net`.
Upstream source is MPL-2.0; license headers and upstream tests are retained.

The only Rust change is in `request_interceptor.rs`: populate
`WebResourceRequest.url` with `request.current_url()` instead of `request.url()`.
The latter returns the first URL in the redirect chain. Policy checks must see
the current hop before network access, including for main documents and ads.

Cargo workspace metadata and dependencies are expanded in this crate's manifest;
dependencies on other Servo components use the same pinned Git revision. The
crate is excluded from CyberDog's workspace test members. No Cargo cache files
are modified, and ordinary Cargo builds apply the root manifest's patch.

CyberDog's native `page_activity` regression covers redirects, subframes and
cross-domain POST refusal. Remove this vendored patch once the pinned Servo
revision contains the equivalent fix.
