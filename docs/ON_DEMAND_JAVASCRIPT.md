# Full-page JavaScript reload

CyberDog normally starts with cleaned, script-free pages. Desktop navigation to
a matching enabled site rule loads the original URL with JavaScript instead.
New profiles seed `google.com` and `reddit.com`, including subdomains. Settings
→ Browsing and the authenticated `/javascript/sites` API manage these persistent
rules. Changes apply on the next navigation or reload; disabled rules opt out of
automatic enabling. An enabled matching rule must be disabled or removed before
turning JavaScript off on that site. API-only mode never starts a live renderer.

Clicking a control that may
need JavaScript offers **Reload with JavaScript** in the footer. Ordinary
links, editable fields and native controls keep their normal behavior. The
inspector returns only a classification; it no longer captures form values,
replays a gesture or launches a temporary worker.

The address globe/lock popover always exposes the same reload action for
HTTP(S) pages. Clicking it starts a fresh load of the real URL through Servo's
native network stack, with website JavaScript enabled. State remains alive
between subsequent interactions. This preserves the site's actual origin,
response CSP, cookies and native request handling. Ad/tracker domain checks
remain in place, including redirect targets.

The JS toolbar button and the popover option apply to the selected tab session.
Reload, links and native form submissions preserve that mode until switched off
or the tab closes. New tabs start with scripts off unless a site rule enables
them. Automatic rules apply only to matching domains and expire on leaving them;
explicit manual enabling retains tab-session scope. **Reload without JavaScript**
unloads the running document and fetches a fresh cleaned copy of the URL actually
being viewed. Switching modes resets unsaved form and application
state. Other tabs are unaffected.

The core API's `/page` and `/snapshot` describe the saved cleaned document,
not a live DOM snapshot of the optional JavaScript view. `/js` remains an
independent one-shot engine. `GET/POST /javascript` controls the same session
preference, with changes applied asynchronously by the desktop. `GET /metrics`
exposes measured activity and source-script metrics; `POST /forms` submits encoded
forms in script-free mode. Live JavaScript requires the desktop renderer. Back, Forward and Reload use
native session history while it is on (the API returns `202` for these queued
actions). Private `cdpage:` history entries are skipped. Live `/stop` returns
`501`; Servo does not expose load cancellation. The old standalone `--interaction-worker` and its
fixtures remain for compatibility testing; desktop controls no longer launch it.

`POST /forms/fill` provides native typing in the same visible tab with either
JavaScript mode. It takes a document generation, one text-field CSS selector
and replacement text. Trusted inspection focuses the field, then native key
events enter the text and the renderer verifies the value. It never submits the
form or enables scripts. Human input, navigation and focus changes interrupt
the operation. The README documents limits and errors. This endpoint requires
the desktop renderer; structured `/forms` remains available in the smaller
agent-only build.

The footer and page-information pane report live resource activity. Transfer
bytes for JavaScript pages are unavailable because Servo's native networking
does not expose them. Script-free pages count decoded HTML and resource bodies.
Skipped external scripts are counted without fetching them; their byte sizes
are unknown. Removed inline JavaScript is reported in source bytes.

The footer displays `Loaded in … s` after the transfer and RAM figures once the
document finishes loading. Script-free timing includes core fetch/cleanup plus
renderer loading; live timing follows the native document load. It freezes at
completion, resets on navigation, and excludes subsequent background work.
The API exposes it as `/metrics` → `activity.load_duration_ms`; API-only mode
exposes core fetch/cleanup timing as `core_download.completed_duration_ms`.

Native `IntersectionObserver` is enabled in the desktop preferences; the pinned
Servo version implements it but defaults it off. This prevents NYT's application
shell from failing during hydration and enables its lazy-loaded content.
Only main-document load notifications reset the tab's loading indicator; iframe
navigations do not restart it. Renderer wake notifications are coalesced so a
resource burst cannot enqueue a separate UI event for every notification.

The vendored `servo-net` patch reports the current redirect URL to the embedder
before fetching each hop. Main-document transitions out of automatic JavaScript
scope receive an inert response, then load through the cleaned pipeline. Native
cross-domain POSTs without permission receive an explanatory page rather than
being replayed as GET. The current Servo embedding API has no per-tab JavaScript
interrupt primitive; these changes do not promise a hard runaway-script budget.

## Verification

`cargo test -p cyberdog --test page_activity --offline -- --ignored --test-threads=1`
runs a real Servo document against a local HTTP fixture. It checks partial
resource progress, final payload totals, unique blocked domains and blocked
redirects, a script-free initial document, a full native reload with persistent
JavaScript across clicks, and returning to a script-free document. It requires
loopback networking and a software OpenGL adapter.

The normal suite covers byte aggregation, unknown lengths, rates, source script
inventories, memory attribution, generation isolation and desktop UI layout.

## Native HTML forms

Script-free pages install a trusted submit listener after the document head is
parsed. It uses the renderer's native form validation and `FormData` collection
so current field values, checked controls, repeated names, selected options and
submit-button overrides survive. The private navigation notification carries
no field values in its URL; the host reads and clears the pending submission,
checks its document generation, and sends GET or POST through the core. Results
are cleaned before rendering. Failed submissions preserve the current form.

POST redirects follow browser method rules (301/302/303 become GET; 307/308 keep
the body), with destination policy checked before each hop. Reloading a POST
result requires resubmission from its form. Nonempty multipart file uploads
remain unsupported in the script-free path.

`cargo test -p cyberdog --test forms --offline -- --ignored --test-threads=1`
checks actual Servo form controls, button/Enter submission, validation, duplicate
fields, GET overrides, empty actions, trusted native typing and interruption
when a page moves focus. `cargo test -p cyberdog-core --test forms`
checks the HTTP bodies, redirects, history and blocked destinations on loopback.
