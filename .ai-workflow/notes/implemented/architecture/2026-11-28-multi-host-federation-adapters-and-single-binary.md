# Agent Note: Multi-host federation, adapter ecosystem and standalone binary

Status: implemented

English | [中文](2026-11-28-multi-host-federation-adapters-and-single-binary.zh.md)

## Problem

Braid runs several coding agents behind one workbench on one machine, and that shape left four gaps. A
workbench session reached exactly one host, so work spread across machines forced the operator to open
each host separately and re-check its approvals by hand. Provider coverage ended at Codex and Claude
Code, while operators also run OpenCode and other agents that speak the Agent Client Protocol. Serving
the workbench required a built `dist/` directory and a Node toolchain beside the binary, which
contradicted the promise of one self-contained executable. Short generated text such as thread titles,
commit messages and a summary for a provider switch needed a model, yet no artifact generation may
block a turn.

Federation also raises a trust question the single-host design never had to answer. A page that is
allowed to reach several hosts would otherwise need a credential for each of them, which turns the
workbench into a token store and widens what a compromised page can reach. The supporting read
surfaces have the same owner problem: browsing a peer's directories, exporting diagnostics and reading
pull-request stacks all expose data that belongs to the machine, not to the page.

## Decision

Federation is a property of the desktop entry, not of the wire protocol. A local embedded host owns the
peer registry and administers peers; an ordinary headless host leaves the registry absent, so its
`/api/hosts` routes refuse every request. A registered peer is an ordinary Braid host at an
operator-supplied `base_url`, and the local host redeems the peer's one-time pairing code server-side
instead of handing it to the page. Redemption accepts only an absolute `http` or `https` address that
carries a host and no userinfo, refuses redirects, reports one generic failure for every later
transport, status or body error so the route cannot probe addresses, and stores the returned token
only after it succeeds.

Peer state is split by sensitivity. `remote_hosts` stores only public connection metadata: display
name, base URL, the derived WebSocket URL, the peer-side token identifier and the enabled flag. The
device token itself lives in the injected `SecretStore` under one stable key per host, so a database
copy never reveals a usable credential, a rotated secret never rewrites the row, and disabling a peer
takes effect on the next credential read. The workbench receives an ephemeral runtime token in memory
from the credentials endpoint and never writes it to browser storage.

Editing a peer is a credential transaction rather than a plain field update. A metadata-only edit, or
one that keeps the peer on its own origin, needs no credential; moving a peer to a different origin
requires a pairing code or token issued for that origin, because re-pointing a stored token at an
unrelated host would hand it to whoever answers there. At most one credential is accepted, a dual or
blank submission is a validation failure, and the stored host is read before any outbound redemption so
an unknown identifier never causes a request. The registry commits metadata, the peer-side token
identifier and the secret backend entry as one rotation that restores the previous credential if any
step fails, so an interrupted edit cannot leave a row naming a token that no backend holds.

The peer credential exchange is its own route with its own rules. It answers `POST` only, refuses the
session cookie with `403`, and returns `no-store` because the body is a live device token. A browser
cookie is ambient authority that any page the user visits could ride on, so a route that hands back a
peer credential must require a credential the caller itself holds.

One socket carries both subscription scopes. `global.subscribe` answers with the pending approvals,
pending action approvals and auth-required threads across the host, then forwards only host-summary
events, including thread updates and renames, pull-request updates and peer-registry updates published
on the host-scoped stream. A thread switch replaces only the thread subscription, so the approval inbox
keeps working while the operator moves between conversations, and `session.ping` measures round-trip
time on the same connection.

Directory browsing, diagnostics and pull-request reads stay host-local. `allowed_project_roots`
defaults to the canonical home directory and is re-canonicalized per request, so a root that vanished
while the host ran produces a not-found answer, a path containing `..` or escaping through a symlink is
forbidden, and one root lists directly while several roots produce a virtual root. A diagnostics bundle
carries the redacted configuration, a tail of at most 256 KiB from the newest log output and
row-free runtime counters, and it is served as a download.

Project registration reuses that sandbox instead of trusting the caller. A name must be non-blank, and
the requested root must resolve through the same canonicalization the browser uses — absolute, free of
`..`, inside an allowed root — and must not live inside the host data directory, which holds the
database, logs and credentials. Refusals reuse the listing's status codes, the stored path is canonical
so a directory reached through a symlink conflicts with a direct registration of the same directory,
and a duplicate root is reported as an invalid state. Opening a terminal against a workspace whose
recorded directory no longer exists is refused as an invalid state rather than repaired, because
recreating an empty directory would present a deleted or unmounted checkout as the project.

New project creation reuses the same boundary. `HostConfig.projects_directory` is optional: a
configured value must be absolute, not `/`, inside an allowed root and outside the data directory or
startup fails, while an omitted value derives `<home>/BraidProjects`, or
`<first allowed root>/BraidProjects` when home is not an allowed root, only while that candidate stays inside an
allowed root and outside the data directory, and otherwise resolves to `None` without failing
startup. `GET /api/projects/defaults` reports that directory or `null`, and
`POST /api/projects/init` validates a single-segment name and a single-branch ref, refuses an existing
target with `409` and a parent or target outside the allowed roots or inside the data directory
with `403`, initializes the repository through `braid-git` (which prefers `git init -b` and falls
back to `git init` plus `symbolic-ref`), removes only the newly created subtree on failure and
registers the project.

Redaction is one shared policy instead of a per-surface regex. Log sinks, the diagnostics bundle and
the desktop shell all call `braid_core::redaction`, which masks 64-character hex tokens, opaque
Base64URL tokens of at least 32 characters, a credential value introduced by a header, a quoted JSON
key, a TOML or environment assignment, a cookie pair, URL userinfo, a URL query parameter or a pairing
code, and `auth.` subprotocol values, while standard hyphenated UUIDs and `braid.v1` stay readable.

The browser surface proves its own context. Origins are parsed strictly as `scheme://authority`; an
embedded host with a configured allowlist admits exactly its entries, while every other host falls back
to comparing the request authority by host and effective port, requires a loopback authority on a
loopback bind against DNS rebinding, and refuses a plaintext origin behind a reported TLS proxy. A
cookie-authenticated WebSocket upgrade without an `Origin` is refused, because no browser omits one.
Every Cookie-authenticated unsafe HTTP method must also present an accepted `Origin` or
`Sec-Fetch-Site: same-origin`, and the session cookie gains `Secure` when the browser or a proxy reports
HTTPS. Browser CORS applies that same predicate instead of mirroring an origin the upgrade would refuse,
so an empty configuration can never widen into a wildcard.

Downloaded bytes never render in the host origin. Attachment responses always carry a download
disposition with an ASCII fallback plus an RFC 5987 UTF-8 name, `nosniff` and a sandboxing content
policy, and an active type such as HTML, SVG, XML or JavaScript is downgraded to
`application/octet-stream`; blobs are always served as opaque octet-stream downloads with the same
headers. A separate workspace-file preview route instead reads one file inside a recorded checkout:
it canonicalizes the workspace boundary, refuses `..`, a symlink escape, a non-workspace path under the host data directory (a registered checkout root inside it remains readable), a non-regular file and anything above 2 MiB, serves a raster image or UTF-8 text as a preview,
downgrades active markup and every other byte sequence to an attachment, and always sends
`nosniff`, a sandboxing content policy and `no-store`. Two additive search routes bound a recursive
read instead of returning a document: `GET /api/workspaces/{workspace_id}/files/search` and
`GET /api/projects/{project_id}/files/search` match `q` case-insensitively against the `/`-separated
relative path, rank filename matches before path-only matches, skip symlinks and the ignored
`.git`, `node_modules`, `target`, `dist` and `.venv` directories, stop at depth 12, 10,000 scanned
entries and a `1..=200` limit (default `50`), and report `truncated` when a bound cuts the walk.
Session detail and its boundaries are
recorded in [Session detail, tool evidence and parent-stream subagent threads](2026-12-02-session-detail-and-subagent-threads.md).

The adapter layer grows without changing the runtime contract. OpenCode is driven natively over its v2
HTTP and server-sent-event surface, either attaching to an operator-provided server or owning a
loopback `opencode serve` child and reading its announced URL and password. A generic Agent Client
Protocol v1 adapter spawns the configured command per turn and speaks only the standard `session/*`
methods, so an agent that implements plain ACP needs no provider-specific code. The Claude Agent SDK
bridge is an optional Bun sidecar that starts and stops independently of the native adapters; it is
registered as `claude_sdk` only when the setting is enabled and the executable exists, next to the
always-present `claude` provider. Codex and Claude Code stay registered on every host. Every adapter
also advertises whether it streams provider-native subagent events, whether a child can be steered,
cancelled or raise an approval through the parent transport, and whether its provider session can
be forked; OpenCode advertises all five, Codex, Claude Code and the SDK bridge project child events
read-only, and ACP stays read-only.

Because the OpenCode server and the SDK sidecar are shared, both run a staged silence watchdog, so a
stalled turn fails on its own instead of costing the process that serves other conversations. A turn
whose stream stays silent past its stage budget emits its own terminal failure, and the sidecar also
receives a `turn.cancel`, while the shared server or child keeps serving sibling and later turns. A
supervised SDK turn routes the SDK `canUseTool` callback through Braid's approval events and the host's
reply, so a tool call is approved per turn; a `full_access` turn auto-allows, and a request still
unanswered when the turn ends is denied. An OpenCode `session.usage.updated` frame only refreshes that
turn's running token accounting, which a completion frame without its own accounting reuses.

Registry tools install by content address. The declared digest must be 64 lowercase hexadecimal
characters and must equal the SHA-256 of the downloaded bytes before any archive entry is touched;
extraction happens inside a hidden staging directory that confines every entry name and link target,
and only a fully verified archive is atomically renamed to its destination. `braid tools list`,
`install` and `remove` expose that installer from the headless binary.

Short generated text is bounded and optional. Titles, portable handoff summaries and commit messages
ask a provider's fast model under `lightweight_generation_timeout_secs` (15 seconds by default) and
fall back to deterministic local text on a timeout, failure or empty answer. A cross-provider message
on a thread with completed turns always commits a handoff activity card, and where the summary travels
follows the dispatch decision taken for that message: a turn dispatched immediately receives the
summary in its provider dispatch context only, so the persisted user message stays unchanged, while a
queued or staged turn carries the summary inside the persisted user message, so the timeline shows it
in that message bubble and the activity card is committed with the queued turn; an explicit rename
locks the title against automatic renaming.
Pull-request stacks are read-only through the operator's logged-in `gh` CLI, ordered by stack position,
and degrade to an empty list on a missing client, an unauthenticated session or a non-GitHub remote,
because a forge read must never fail the turn that scheduled it. A manual re-read is answered
`202 accepted` and treated as fire-and-forget; the workbench refreshes from the committed
`pull_requests_updated` summary event or a fresh list read rather than from the acknowledgment.

The web client is compiled into the binary. `crates/braid-cli/build.rs` embeds the built `dist/` as an
asset table with per-file MIME types, a missing `index.html` yields an empty table so a development
build still compiles, `BRAID_REQUIRE_EMBEDDED_WEB_DIST=1` fails the build closed for a release, and
`BRAID_EMBED_WEB_DIST_DIR` redirects the source for an isolated fixture. The router serves an exact
asset, falls back to `index.html` for a client-side route, keeps an unmatched `/api` or `/ws` path at
`404`, and prefers an explicit `--web-dist` directory when one is given.

The desktop shell hardens its own surface. Logs rotate daily as `braid.log.<YYYY-MM-DD>` and keep at
most seven files including the active one, deleting the oldest history at startup, and dropping the
redacting writer flushes a trailing partial line. The diagnostics tail spends its 256 KiB budget from
the newest file backwards but joins the retained bytes oldest first, so the bundle reads
chronologically. A strict production content policy allows same-origin scripts with no inline or
evaluated code, forbids objects and a base URI, admits data, blob and `https:` images plus data fonts, and keeps
connections to the app origin, the Tauri IPC origin and http, https, ws and wss peers. The `https:` image
admission exists so an `http`/`https` Markdown image can load directly with `referrerPolicy="no-referrer"`;
Braid never proxies that image, so the remote origin still sees the reader's request without a referrer. Opening an editor
accepts only an allowlisted name, a canonical existing path that is not a URL or a flag and carries no
control characters, confined to allowed project roots outside the data directory, and spawns the
platform handler or editor binary directly with an argument terminator instead of through a shell. A
close hides the window without stopping the host, while a busy quit is confirmed once, asks again
after a cancel, and shuts the runtime and terminals down only after the operator agrees.

The workbench exposes these decisions where the operator needs them. A desktop-only host switcher shows
each host's connection state, latency and pending count from the composer's `Switch host: <display
name>` control, which anchors the panel upward above the composer and closes it on Escape, an outside
pointer press, a host selection or opening Approvals, while a browser build shows only the active host
name with its readiness dot; a dedicated dialog creates a peer from a
pairing code or token, rotates a credential when the origin changes, repairs a failed exchange and
confirms removal; a global approval inbox aggregates every host and jumps to the blocking host, project
and thread; a settings dialog revokes paired devices and downloads diagnostics; the tray badge and
status menu mirror the aggregated count and cross-host state. The status menu lists the active host's
recent threads read through the additive `GET /api/recent-threads` route, opens the aggregate or one
host's inbox, settings, the add-host dialog or one thread, and records its resident lifecycle in
[Tray-resident status menu and close-to-hide lifecycle](../feature/2026-11-30-status-bar-menu.md). A
disabled peer, or one whose credential exchange failed, stays listed with its
error and management actions while it is barred from becoming the active workspace. The inbox carries
tool approvals, Quick Action approvals and auth-required threads, renders the same ordered field
editor for a user-input question, answers every field in order through the sticky pending-question
panel and the inbox card, and the composer Host control, the switcher, the sidebar footer Approvals
icon and the tray badge count pending tool and Quick Action approvals together, while the sidebar
header itself keeps only the Braid home, Back, Forward and Collapse actions. Remote directory browsing appears only when the host
advertises the capability, pull-request badges carry stack order, a manual refresh and only http or
https links, timeline handoff cards name both providers and the generation origin, and the review
drawer generates a commit message on demand. One centered command-palette Add project modal opens from
the sidebar header, the project filter, the composer project control, the home empty state and the
Command Palette; it probes the defaults route, previews `Goes in` and `Creates`, allows a parent
override and selects the created or registered project. The review file panel gains a toolbar with
refresh, `Search files` and expand/collapse-all, `data-file-kind` icons, and a debounced backend
search that falls back to filtering loaded nodes on a `404` or `405` peer, while its workbench header
adds an expand/restore width toggle beside close. PR refresh, inline title rename, commit-message generation
and terminal opening resolve through the selected host's client and the target thread's own project and
workspace, and the Terminal tab stays gated on `supports_pty`. A host switch restarts only the project
sidebar and the thread workspace, keyed by host and by host plus thread, so per-host drafts reset while
an approval jump survives until its target data arrives. Terminal, attachment, diff, steering and
reasoning surfaces continue to gate on the host and provider capability bits. The session-detail tool
evidence, work log, sticky question panel, subagent child pane, worktree setup card, compaction and
model-switch dividers and guarded fork are recorded in [Session detail, tool evidence and parent-stream subagent threads](2026-12-02-session-detail-and-subagent-threads.md).

Delivery stays inside the existing architecture and gate. All wire additions are additive under
`braid.v1`, migration `0004` only adds `remote_hosts` and `proj_threads.title_locked`, the recent-thread
route answers the existing `ThreadsResponse`, the desktop still exposes four native IPC groups with the
tray group carrying the approval badge and the status-menu model, and `.github/workflows/ci.yml` still
runs one `pnpm verify` step.
A separate Linux workflow builds the embedded binary, stages it without `dist/`, Node or Bun, and
asserts the embedded client, SPA fallback, MIME types and API `404`. The browser acceptance check runs
two real-Chrome profiles: a pure-browser host serving the embedded client from a `dist/`-free
directory, and a desktop bridge driving one local host plus two peers.

## Alternatives considered

- Letting the page connect to each peer directly and keep its token in `localStorage`: declined because
  a script-readable, remote-capable credential in page storage widens the blast radius of any script on
  the workbench origin, and mixed-content rules already limit what a page may reach.
- Keeping the stored peer token when an edit moves the peer to another origin: declined because the
  token was issued for the old host, and re-pointing it would disclose a live credential to whatever
  answers at the new address.
- Accepting the session cookie or `GET` on the peer credential route: declined because a cookie is
  ambient authority that a foreign page can ride on, and a `GET` response can be cached by an
  intermediary that should never hold the peer token.
- Validating a project root only in the directory browser and leaving the registration route open:
  declined because any direct API caller could then register a system path or the host data directory
  that the browser would have refused.
- Adding the `open` crate for editor launching: declined because it adds a dependency for a
  shell-free spawn the platform handler and allowlisted binaries already provide, and it would force a
  lockfile change on every host build.
- Remounting the whole workbench on a host switch to reset local state: declined because it destroys a
  pending approval jump the operator is following while the target host's projects and threads load.
- Embedding Bun and the SDK bridge inside the headless binary so the sidecar is always available:
  declined because it adds a large JavaScript runtime to every host and breaks the guarantee that the
  remote binary is pure Rust; the bridge stays an opt-in child of a host that has Bun.
- Administering peers through new Tauri IPC commands: declined because it would move federation
  business logic into the shell and grow the native surface beyond the four groups; the same
  authenticated HTTP routes work for the desktop and stay testable without a window.
- Reading pull-request stacks through user-supplied GitHub or GitLab personal access tokens: declined
  because it introduces another hosted secret to provision and rotate, while the operator's existing
  `gh` login already carries the same read scope.
- Shipping a `dist/` directory or a Node launcher beside the binary: declined because it keeps a
  file tree and a JavaScript runtime on the deployment path; compile-time embedding keeps one file.
- Splitting federation, the adapter ecosystem and the embedded binary into separate deliveries:
  declined because the peer surface, the adapter registry and the static-asset provider all touch the
  same server assembly, and splitting them would leave the workbench without a coherent multi-host
  story between releases.

## Consequences

- Federation is a desktop capability: a browser build keeps one same-origin host, and multi-host
  switching never becomes a way to smuggle a second credential into the page.
- Peer tokens depend on the secret backend of the local host; moving the database to another machine
  does not move usable peer credentials, and a lost keychain entry requires re-registering the peer.
- Peer redemption is deliberately uniform: an unreachable, hostile or redirecting address fails exactly
  like a rejected code, so the embedded route cannot be used to map a network.
- Rotating a peer is one transaction: a failed redemption or secret write restores the previous
  credential, so an interrupted edit leaves either the working peer row or no change at all.
- A stored peer token only ever reaches the origin it was issued for, so pointing a peer somewhere else
  costs a fresh pairing code or token instead of silently reusing the old one.
- A peer outage degrades only that host: its connection state, approvals and projects disappear from
  the aggregate while the local host and other peers keep working.
- Ambient browser authority is bounded: a session cookie can mutate state only from this application's
  own pages, and it can never read a peer credential back out of the host.
- Project registration and the editor launcher fail closed at the same boundary the directory browser
  uses, so a path outside an allowed root or inside the data directory is refused everywhere instead
  of in one UI path.
- Project onboarding has one path: every entry opens the same modal, a host that advertises no default
  directory asks for an explicit parent instead of guessing one, and the created or registered project
  becomes the selection.
- File search returns bounded matches from the recorded root only: symlinks and ignored directories are
  skipped, and a truncated page says so instead of silently claiming completeness.
- A deleted or unmounted workspace stays visibly broken: opening a terminal reports an invalid state
  instead of recreating an empty directory that looks like the project.
- Downloads from the host origin are inert: uploaded markup, scripts and SVG never execute there, and a
  blob can only be fetched by digest.
- A stalled turn isolates itself: a silent OpenCode or SDK-sidecar turn fails on its own while the
  shared process keeps serving sibling and later turns.
- The host-wide subscription is additive, so an older client that only knows `thread.subscribe` still
  works, and a client that knows both keeps its inbox alive across thread switches.
- Directory browsing stays read-only and confined to configured roots; an operator who needs another
  tree adds a root, and a root that disappears yields a not-found answer instead of a stale listing.
- Diagnostics are safe to attach to a support request only because the shared policy covers every
  credential shape it knows; a new credential label must be added to that policy, not to a call site.
- Desktop logs cannot grow without bound, the diagnostics tail stays chronological, and closing a
  window only hides it, so a busy quit is never silent: the operator either confirms it or the shell
  keeps running.
- A peer whose credential exchange fails stays visible, repairable and out of the active pool, so an
  expired token costs one edit instead of a re-registration.
- The OpenCode and ACP adapters place upstream protocol drift behind a Rust boundary, so a changed
  server or agent protocol is an adapter change, while the runtime, wire types and workbench stay put.
- The SDK bridge remains optional, so a host without Bun reports exactly the built-in providers, and
  the advertised `supports_sdk_bridge` bit never claims a provider the registry did not register.
- Tool installation is all-or-nothing: a digest mismatch, a traversal entry or a failing extraction
  leaves no partial tool and no file outside the destination.
- Generated text never blocks a turn: a slow or unavailable fast model costs a deterministic local
  title, handoff or commit message instead of latency, and a thread without completed turns gets no
  handoff at all.
- Pull-request visibility depends on the operator's `gh` login and a GitHub remote; the workbench shows
  an empty stack rather than an error, so a missing forge read never obscures the turn.
- The single binary removes the runtime dependency on `dist/`, Node and Bun, at the cost of a larger
  executable and a rebuild whenever the workbench changes; the embedded table is deterministic so the
  build stays reproducible.
- The database remains readable by an older build: `remote_hosts` and `title_locked` are additive, and
  a peer row without a matching secret is inert rather than dangerous.
- Verification keeps one authoritative gate while the standalone Linux workflow and the two-profile
  browser check cover the single-binary and multi-host behaviour that the unit suites cannot.
