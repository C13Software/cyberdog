# FixBrowser / FixProxy script compatibility

CyberDog runs the FixBrowser 0.4 script environment through the original
FixScript interpreter and FixProxy host libraries. Official scripts are not
translated into CyberDog's smaller Rust interpreter.

The compatibility target is an unchanged script that can be used in both
FixProxy and CyberDog. Compilation of the complete bundled corpus and offline
behavioral fixtures establish the current coverage. They do not establish that
every supported website works against its current live service.

## Bundled environment

The `cyberdog-upstream-runtime` crate compiles the original C interpreter and
native libraries, preserving the vendored source bytes and license notices.
Its build embeds the script bundle and supporting modules, so the built browser
does not require the original Downloads folder or a source checkout.

| Component | Implementation |
| --- | --- |
| Language, imports, classes, and token processors | Original FixScript runtime and upstream modules |
| Script selection and request, document, and redirect dispatch | Original FixProxy dispatcher |
| DOM creation, traversal, mutation, queries, and multiqueries | Upstream DOM and selector implementation |
| URL parsing and manipulation | Upstream URL modules |
| HTTP, TLS, POST, binary streams, and repeated headers | Upstream networking and stream implementation with CyberDog policy guards |
| Resources, time, SHA and other bundled cryptography, and DataStore | Upstream helpers and native libraries |
| Browser integration | CyberDog adapter connecting script results to the Rust navigation pipeline |

The official bundle in `assets/scripts/` contains 385 `.fix` modules, 12 CSS
files, 10 templates, and two license files. Its original directory structure and
contents remain unchanged. Another 203 supporting `.fix` modules and the
distribution's resources and documentation are in
`assets/upstream/fixbrowser-0.4/`.

The five existing CyberDog scripts, `generic.fix`, `tracking.fix`, `clutter.fix`,
`wordpress.fix`, and `reddit.fix`, remain available through the older tagged
script interface for local cleanup and backward compatibility. That interface
is separate from the upstream environment. Community scripts intended for both
applications should use the upstream API and layout below.

## Writing a portable script

Use the upstream classes and shared modules, the standard hook signatures, and
the same site directory structure as FixProxy. CyberDog-specific `@domain`,
`@priority`, or `@hook` tags are not needed for these modules.

For example, `site/com/ex/example.com/entry.fix` can contain:

```fixscript
use "classes";

import "util/common";

function adjust_document(request: Request, document: Element)
{
    foreach (var banner in document.query_all(".cookie-banner")) {
        banner.remove();
    }
}
```

To override this module in a CyberDog profile, save it at:

```text
$CYBERDOG_PROFILE/scripts/site/com/ex/example.com/entry.fix
```

Keep imported modules and resources under the same relative paths they use in
FixProxy. Profile script files override bundled modules without editing the
official copies in the repository.

The supported hook phases retain the upstream action restrictions. Use
`handle_request(request: Request)` for request changes,
`adjust_document(request: Request, document: Element)` for document changes, and
`handle_redirect(request: Request, new_url: String)` for redirect handling.
An operation prohibited in its phase returns an error; the adapter does not
silently treat it as a successful change.

DataStore values persist under the profile's `upstream/store.json`. Bundled
resources are available through the upstream Resource API; profile resources
can override them using the corresponding relative path under `scripts/`.

## Selector compatibility

The host accepts the legacy combined-attribute form used by the official
bundle, such as `[rel='canonical',href]`, by normalizing it to adjacent attribute
selectors, `[rel='canonical'][href]`, before matching. Quoted attribute values
are preserved. This allows the unchanged official AMP script to work while
keeping normal selector behavior intact.

For new shared scripts, prefer standard adjacent attribute selectors where
possible.

## Execution and networking bounds

CyberDog applies its blocklist policy before script connections open. The
upstream HTTP, TLS, POST, binary-stream, and repeated-header behavior is retained
behind that boundary, including connections made while following redirects.

The browser's default script execution has a 30-second VM and network budget.
On the verified macOS/Unix path, native connection and transfer waits check
cancellation in 100-millisecond slices. Windows needs separate platform testing.
Script networking has separate aggregate 32 MiB limits for transferred
wire bytes and decoded bytes copied into the script heap. These limits apply to
an execution, rather than granting each individual request another full budget.

DNS resolution and synchronous native parsing are blocking boundaries. The
limits are not an operating-system-level preemption guarantee for those calls.
Scripts that require more execution time or transfer volume than these bounds
can fail in CyberDog even when they complete in an unrestricted FixProxy host.

## Conformance checks

Run the upstream compatibility suite from the repository root:

```sh
cargo test -p cyberdog-upstream-runtime --test conformance --offline
```

The suite compiles all 385 unchanged official FixScript modules. Behavioral
fixtures check:

- Reddit request dispatch, AMP canonical redirects, Angular cleanup, and
  WordPress dispatch and same-domain declarations.
- Shared classes, DOM queries and mutations, URL operations, cryptography,
  resources, time helpers, and DataStore persistence across fresh heaps.
- Errors for invalid phase operations and missing entry points.
- Bounded execution of an infinite loop inside a nested site-script heap.

Fixtures deny real network access. An unexpected remote fetch fails before a
connection, so an offline test cannot accidentally depend on a live website or
conceal a missing local fixture. Separate runtime tests cover the native adapter
and its networking guards.

HTML serialization regressions also verify that inline CSS, JavaScript and other
raw-text elements retain their literal contents while ordinary text, attributes,
title and textarea entities remain escaped correctly. The browser adapter keeps
its parser and serializer scripting flags consistent so noscript image fallbacks
survive the round trip between the Rust and upstream DOMs.

## Remaining external requirements

The GateKeeper API is present, but challenge-solving flows require the original
external GateOpener service and a matching `gateopener.json` configuration.
CyberDog does not start or configure that service. Compiling the
challenge-related scripts does not mean CyberDog can automatically complete
those challenges.

Live websites can change markup, APIs, authentication requirements, and challenge
systems independently of script-language compatibility. Verify affected sites
and their expected behavior when adding or updating community scripts.

## Provenance and licenses

`assets/upstream/manifest.json` records original paths, destinations, byte sizes,
and SHA-256 digests for the 621 imported script, module, resource, and distribution
documentation files. Imported script files are CC0 unless a file states
otherwise; retain their license files and imported asset notices. The supporting
FixBrowser / FixProxy distribution and native runtime retain their original
licenses and source notices. CyberDog's adapters are identified separately from
the unchanged upstream source.
