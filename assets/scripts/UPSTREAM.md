# Official FixBrowser / FixProxy scripts

Created by **Martin Dvorak (jezek2)**, author of
[FixBrowser / FixProxy](https://www.fixbrowser.org/) and
[FixScript](https://www.fixscript.org/). Thank you for the original page fixes,
language, and runtime that power CyberDog's page-cleanup features.

This directory includes the complete script bundle from the user-supplied
FixBrowser 0.4 source distribution: 385 `.fix` files, 12 stylesheets, 10
templates, and two license files. Original paths and contents are preserved.
Finder metadata is excluded.

The existing CyberDog scripts remain alongside the upstream bundle:
`generic.fix`, `tracking.fix`, `clutter.fix`, `wordpress.fix`, and `reddit.fix`.
They are CyberDog additions, not upstream replacements.

CyberDog's `cyberdog-upstream-runtime` crate embeds the original interpreter,
shared modules, and FixProxy host environment to execute these scripts without
translating their source. See
[`docs/FIXSCRIPT_COMPATIBILITY.md`](../../docs/FIXSCRIPT_COMPATIBILITY.md) for
portable script examples, profile overrides, conformance checks, execution
bounds, and external requirements such as GateOpener.

Supporting upstream FixScript modules and resources are in
`../upstream/fixbrowser-0.4/`. The import manifest at
`../upstream/manifest.json` records each imported file's original path,
destination, byte length, and SHA-256 digest.

Scripts are CC0 unless an individual file states otherwise. Retain
`license.txt`, `license-cc0.txt`, and notices in imported CSS and other assets.
The supporting source distribution's license is preserved at
`../upstream/fixbrowser-0.4/LICENSE.txt`.
