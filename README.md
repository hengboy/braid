# Braid

<img src="public/braid-mark-black-1024.png" width="96" alt="Braid logo" />

[![ci](https://github.com/hengboy/braid/actions/workflows/ci.yml/badge.svg)](https://github.com/hengboy/braid/actions/workflows/ci.yml)

English | [中文](README.zh.md)

Braid is a local orchestration tool for cross-harness Agent Team workflows. One Rust host drives the
coding-agent harnesses already installed on your machine, carries work across them with portable
handoffs, persists everything in a single SQLite database, and serves a React workbench over a
loopback HTTP and WebSocket surface.

- **One host, two entries.** The headless `braid` binary and the `braid-desktop-host` sidecar behind
  the Electron desktop shell assemble the same core runtime and the same HTTP/WebSocket router.
  Neither reimplements persistence, scheduling or the wire protocol, and the headless binary can
  embed the workbench so one file runs with no `dist/`, Node or Bun beside it.
- **Federated peers.** The desktop shell registers other Braid hosts as peers, switches between
  them, aggregates their pending approvals and mirrors the total onto the tray badge. Peer tokens
  live in the OS keychain or the host secret file, never in browser storage, and a browser build
  still talks only to its own same-origin host.
- **Several provider paths, one interface.** Codex `app-server`, Claude Code `stream-json`, a native
  OpenCode v2 server client, any generic Agent Client Protocol v1 agent, and an optional Claude
  Agent SDK bridge all normalise into the same events. Registry tools install only after their
  SHA-256 digest matches.
- **Durable turns.** A turn is an at-most-once supervised actor. Text and tool output stream
  through a bounded hot buffer; committed events land in an append-only log so a reconnect replays
  exactly the gap.
- **Session detail.** Tool calls become a categorised work log with typed evidence and bounded
  inspectors, workspace files preview through a confined read-only route, questions answer every
  field in order, provider-native subagents project into the parent stream behind capability-gated
  controls, and worktree setup, context compaction, model switches and guarded forks have their own
  timeline records.
- **Native provider protocols.** Codex is driven as `codex app-server` over JSON-RPC, Claude Code
  as `claude -p --output-format stream-json --input-format stream-json --verbose`. No vendor SDK
  and no PTY scraping.
- **Fail-closed network surface.** Credentials never appear in a query string: the socket must
  echo `braid.v1`, and a device token is accepted only as an `auth.<token>` subprotocol or a
  same-origin `HttpOnly` cookie. A non-loopback bind needs an explicit credential or an active
  pairing flow.

## Status

Braid runs the complete local loop: register a project, create a thread, submit a message, watch
the turn stream, answer approvals, cancel or queue turns, reconnect and recover, review the
isolated worktree, restore a checkpoint, run a Quick Action in a terminal, browse a peer's
directories, read pull-request stacks, export redacted diagnostics and switch between federated
hosts. The session view adds a categorised work log, live work state, workspace-file previews,
multi-field questions, parent-stream subagents, worktree setup, compaction and model-switch
dividers, and a guarded conversation fork. The sidebar is one project-grouped list with a fixed
Archived section above the footer, durable pin and archive, bounded title-and-message search, Usage,
Pull requests and Issues tool pages, transient undo and composer references, and supported provider
CLI update checks. The
database schema stays additive apart from migration `0009`, which drops the retired snooze column,
so a build that predates that migration still reads its own rows.

## Repository layout

The workspace has one direction of dependency. A crate may depend only on lower layers, and the
frontend stacks the same way.

| Layer | Path | Owns |
| --- | --- | --- |
| L1 wire schema | `crates/braid-protocol` | `braid.v1` domain, RPC, HTTP, host and error types; the TypeScript export source |
| L2 host core | `crates/braid-core` | SQLite schema and pools, host identity, credentials, peer registry, blob store, read-only directory browsing, diagnostics, tool classification, subagent projection, turn runtime |
| L3 adapters | `crates/braid-adapters` | Codex, Claude Code, OpenCode v2 and ACP v1 drivers, optional `claude_sdk` bridge, provider registry, native subagent events and capability bits, tool installer |
| L3b git workspace | `crates/braid-git` | isolated worktrees, checkpoints, diff, pull-request stack reads, file watching |
| L3c terminal | `crates/braid-pty` | bounded interactive and Quick Action terminal sessions |
| L4 server | `crates/braid-server` | `axum` router, `/ws/rpc`, `/api` including the confined workspace-file preview, static hosting, Origin and pairing enforcement |
| L5 entry | `crates/braid-cli` | headless `serve`, `pair`, `auth` and `tools` commands, embedded web client |
| L5b desktop shell | `desktop/` + `desktop-host/` | Electron 45.8.2 main process, sandboxed preload and React renderer at `app://braid`; `braid-desktop-host` sidecar with embedded host, peer administration, native helpers and keyring credentials |
| S1 optional sidecar | `sidecars/sdk-bridge` | Bun/TypeScript bridge over the Claude Agent SDK, only when enabled |
| F1 bindings | `packages/protocol-ts` | generated TypeScript declarations |
| F2 client runtime | `packages/client-runtime` | per-host state store with subagent projections, multi-host pool, JSON-RPC, HTTP and PTY clients, query keys |
| F3 platform | `src/platform` | `desktop`/`web` mode boundary: browser adapter, Electron adapter over `window.braidDesktop`, endpoint contracts |
| F4 workbench | `src/` | React app, feature views, session detail, composer host switcher, persisted composer defaults, approval inbox, shared components |

`braid-protocol` declares zero `braid-*` dependencies. `desktop-host` depends only on the shared
host crates, and no workspace crate or manifest declares a Tauri dependency; the legacy Tauri
shell is deleted. `packages/client-runtime` must not declare `react`, `react-dom`, `electron` or
`@tauri-apps/*`, and the renderer never imports Electron or `@tauri-apps/*`: desktop access goes
only through `window.braidDesktop` and `src/platform/electron-adapter.ts`. A headless host needs
no Node, Bun or `dist/` directory at runtime: only the optional SDK bridge child uses a JavaScript
runtime, and the desktop shell still loads its bundled client.

## Overall architecture design

Braid is one host per machine, and a desktop workbench can federate several of those hosts without
merging their state. A single Rust process owns the database, the agent subprocesses and the
schedule; a browser or the Electron renderer only ever reaches it through the HTTP and WebSocket surfaces. That
shape follows from five constraints:

| Constraint | Where it lands |
| --- | --- |
| One writer owns persisted state | `braid-core` applies every command in one SQLite transaction |
| Agent work runs at most once per provider run | `ActiveRunSupervisor` ends a crashed turn as `interrupted`; the host then resumes the newest one on its persisted provider session |
| The wire schema has one authority | `braid-protocol` defines it; `packages/protocol-ts` is generated |
| The transport owns no state | `braid-server` translates and enforces, never persists |
| Memory stays bounded | `ActiveTurnBuffer` caps a turn at 4 MiB and spills overflow to blobs |

### Process topology

Both entry points assemble the same crates in the same order: open the data directory, build the
runtime, reconcile the turns that survived a crash, then bind the listener. Only the process around
the listener differs.

```text
  braid serve | pair | auth        desktop-host (braid-desktop-host sidecar)
  \                                  ^
  \                         NDJSON stdio | from desktop/ (Electron 45)
  \                                  /
      `--------- same assembly path ---------'
                       |
                      braid-server
             /ws/rpc   /api   static dist/
                       |
                     braid-core runtime
   serial actor / ActiveRunSupervisor / EventBus / OutboxWorker
                       |
        +-----------------------------------+
        |                                   |
        ~/.braid/                           braid-adapters
        braid.db (SQLite, WAL)              codex app-server
        blobs/  host.json                   claude stream-json
        pairing_codes.json  secret
```

The headless binary takes its credential from `BRAID_AUTH_TOKEN` or the `secret` document. The
desktop sidecar instead generates a per-process 256-bit token, keeps it in process memory and
returns it to Electron main over the ready handshake pipe; the sandboxed preload hands the
endpoint to the renderer, so the token never reaches disk, argv or the environment.

### Runtime components

| Component | Module | Responsibility | Invariant |
| --- | --- | --- | --- |
| Serial actor | `braid-core/src/runtime/orchestrator.rs` | applies commands and provider events on one ordered path | one transaction per command covering receipt, events and projections |
| Run supervisor | `braid-core/src/runtime/supervisor.rs` | starts, steers, cancels and answers live provider turns | at most once per provider run; the startup resume pass re-dispatches the newest crashed turn on its persisted session |
| Turn buffer | `braid-core/src/runtime/hot_buffer.rs` | holds in-flight text, reasoning and tool progress | 4 MiB cap, 256 KiB tool spill, 64 KiB trailing window |
| Event bus | `braid-core/src/runtime/event_bus.rs` | sequences committed and transient events for subscribers | subscribe-before-snapshot, no missed or duplicated frame |
| Approval router | `braid-core/src/runtime/approval_router.rs` | wakes a turn blocked on a human decision | first decision wins, duplicates are inert |
| Outbox worker | `braid-core/src/runtime/worker.rs` | runs short idempotent side effects | leased claim, bounded retries, never an agent turn |
| Storage | `braid-core/src/storage.rs` | migrations, projections, receipts and blob access | one write connection, four read-only connections |

### Persistence model

One database holds all of it. Groups below follow the migration that creates them.

| Group | Tables | Role |
| --- | --- | --- |
| Command and event log | `command_receipts`, `events`, `outbox_effects` | idempotency, ordered history, leased side effects |
| Domain projections | `proj_projects`, `proj_workspaces`, `proj_threads`, `proj_turns`, `proj_approvals` | the read model every endpoint serves |
| Subagent evidence | `proj_subagents`, `proj_subagent_items` | one run per provider-native child and its ordinal-ordered items |
| Access | `auth_tokens` | SHA-256 digests of paired device tokens |
| Federation | `remote_hosts` | public peer connection metadata; the device token stays in the secret backend |
| Delivery state | `proj_pull_requests`, `checkpoints`, `attachments`, `proj_action_approvals` | PR stacks, undo points, uploads, three-way action approvals |

Additive migrations follow the initial tables: persisted turn outputs, worktree rollback and action
approvals, peer hosts plus the thread title lock, hidden projects and thread archives, the nullable
pin marker, subagent runs plus their items, and the nullable thread fork source. A final migration
drops the retired `snoozed_until` column, so the schema is additive except for that one removal. No
applied migration is ever edited, and every added column is nullable or defaulted.

WAL mode, epoch-millisecond timestamps from `braid_core::now_ms` and UUIDv7 identifiers keep
appends sequential and comparable across tables. A read goes to the read-only pool, which fails at
the SQLite level if a read path ever tries to write.

### Ownership boundaries

- `braid-core` depends on the wire crate only: no adapter, no transport, no desktop shell.
- `braid-adapters` may call `braid-core` ports but never opens the database.
- `braid-server` may read core APIs but holds no durable state of its own.
- `desktop/` and `desktop-host/` keep native shell and IPC responsibilities only (window, tray
  status menu, approval popover, updater, notification display, endpoint and environment,
  dialogs, editor and file-manager launch, notification preferences); business logic stays behind
  the HTTP and WebSocket surfaces, so peer administration adds no native command.
- `packages/client-runtime` keeps one isolated store per host id, imports no React, Electron or
  Tauri package, and never writes a host token to browser storage.

### Federation, adapters and generated text

The desktop shell boots a local embedded host that owns the peer registry; an ordinary headless
host refuses peer administration. A registered peer is an ordinary Braid host reached over its own
loopback URL, and the local host exchanges its one-time pairing code server-side for a device
token. Only public connection metadata is stored in SQLite; the token lives in the OS keychain or
the `0600` secret file, is re-checked against the enabled flag on every read, and is handed to the
workbench as an in-memory runtime token.

Directory browsing is read-only and lists any existing absolute directory: an omitted path opens
the canonical home directory, a relative path or a `..` component is refused, entries are sorted by
name without following symlinks, and a missing or non-directory path is `404`. Braid runs no
host-side filesystem sandbox or project-root allowlist; each provider agent's own native
permissions and sandbox mechanisms own isolation. Diagnostics export the redacted configuration, a
bounded tail of the newest logs and row-free counters, all through the same redaction policy as the
log files.

Agent coverage stays behind the adapter interface. OpenCode is driven through its v2 HTTP and
server-sent-event surface, either attached to a running server or by owning a loopback child; a
generic Agent Client Protocol v1 adapter serves any agent that speaks that stdio protocol; and the
optional Claude Agent SDK bridge is a Bun sidecar that coexists with the native `claude` provider
instead of replacing it. Titles, portable handoffs and commit messages come from a provider's fast
model under a bounded timeout and fall back to deterministic local text, so a slow model never
blocks a turn. Pull-request stacks are read through the operator's logged-in `gh` CLI and degrade
to an empty list.

### Session detail, subagents and boundaries

The session view is built from additive projections rather than a second persistence path. A tool
call keeps its provider name but gains a shared category, a bounded input preview, timestamps, an
exit code and typed metadata whose strings are bounded with an explicit ellipsis; the timeline
folds those rows into a collapsed work log with category-specific inspectors, and at most 30 entries
mount behind a paged window. A changed file opens the review drawer on its path, while a file read
loads one workspace file through `GET /api/workspaces/{workspace_id}/file`: the checkout is the
canonical boundary, `..`, a symlink escape, the data directory (except a registered checkout root
that itself lies inside it), a non-regular file and anything above 2 MiB are refused, and the
response is a raster image, UTF-8 text or an opaque attachment with `nosniff`, a sandboxing content
policy and `no-store`. Active markup never renders in the host origin. The file-change, file-search, web-search, web-fetch and todo-list inspectors also fall back
to the row's bounded output preview.

Assistant Markdown keeps its inert raw-HTML rule, with one narrow exception: a single-line or block
`<details>`/`<summary>` disclosure is pre-parsed into a controlled disclosure and everything else
stays text. Code blocks share one on-demand highlighter with copy and wrap controls, images open a
shared lightbox, and a user message above 800 characters collapses. An `http`/`https` image loads
with `referrerPolicy="no-referrer"` under the desktop `img-src 'self' data: blob: https:` policy;
the desktop Electron renderer routes through the host's loopback network relay, so the remote origin sees
the proxy's request without a referrer (browser mode follows the browser's own proxy policy). A structured question answers one field at a time, each offered option on its own numbered row
with a recommendation mark and a final custom-answer row, and a resolved question becomes the reader's
own reply bubble at the end of that turn, below the assistant output, so it stays where the reader
answered instead of jumping when the turn finishes.

A subagent is a parent-stream projection, not a child thread: its run summary rides the parent
snapshot, its ordered items are read through `subagent_history`, its progress is a snapshot string
refreshed by history and item deltas rather than a separate live progress event, and its child
approvals stay in the child pane. The child controls and approvals appear only when the adapter
advertises the matching capability, so a provider without native child events shows a read-only
launch and result, and a cancelled or interrupted parent turn closes each nonterminal child run with
a completion event. Worktree setup, context compaction and model switches are timeline records, and
a setup action whose retained terminal no longer reports output is shown unavailable rather than as
a stale running or succeeded state. A fork requires an idle shared-main thread with at least one
completed turn; the top-bar action is offered and the host refuses an unsupported provider, an
active turn or an isolated worktree. The fork copies the completed turns and copies each referenced
attachment into a target-owned row with the same blob and metadata while the source keeps its
conversation and attachment list, copies no subagent runs or per-turn approvals, and writes only a
source `Fork` activity with `Open fork`, never a target-side source link.

The wire and storage changes stay additive: optional fields, enum fallbacks, new events and
commands under `braid.v1`, and defaulted or nullable migration `0006` and `0007` columns and
tables. An older host answers the file route with `404` and the client shows a preview-unavailable
fallback; an older client ignores the new projections. Native subagent parity is proven by adapter
fixtures, and the live CLI suites remain the optional layer that would prove provider behaviour
against authenticated binaries.

## Agent Team workflow

Protocol v5 (`PROTOCOL_VERSION = 5`, `MIN_COMPATIBLE_PROTOCOL = 5`) unifies the vocabulary around
three concepts: an **Agent** is a configured team member (built-in `scout`, `implementer`,
`reviewer` and read-only `orchestrator`, or a custom Agent), an **Agent Worker** is one running
instance attached to a thread, and a **Playbook** is a persisted collaboration state machine. The
legacy role/run wire and database names, and the legacy role mention syntax, are gone without a
compatibility shim; migration `0042_agent_team_v5.sql` renames the profile/worker tables and adds
`proj_agent_team_worker_turns`, `proj_agent_team_playbook_runs` and the generic host
`proj_thread_artifacts` table.

- **Composer mentions and quick dispatch.** The `@` menu groups Team Agents, Agent Workers,
  Artifacts & Files and Plugin Mentions — there is no Playbooks group because Playbooks live in
  Settings → Automatic Workflow — while skills and commands are invoked as bare `/name` tokens
  from a `/` slash menu (line-start commands, inline skills, path-like slash text excluded, the
  chosen kind executes and a manually typed `/name` defaults to the skill, each entry expanded to
  its provider-native invocation on send, dynamic ACP protocol commands included). A line-start
  `@<agent>` quick-dispatches an Agent Worker with the edited Task Packet (context checkboxes,
  engine override, isolation mode, read/write scope, verify commands), keeps draft attachments and
  records a lightweight Main Session delegation turn; a manually typed line-start
  `@<playbook>` still starts a playbook without menu discoverability; a line-start
  `@worker:<short_id>` steers or follows up a worker; inline mentions stay ordinary
  Main Session messages with worker references folded into `upstream_worker_ids`. The Task Packet
  drawer sits collapsed above the composer, expands on demand and dismisses through the shared
  Escape layer.
- **Isolation, review and verification.** Team Agents inherit the Main Session permission mode by
  default: `FullAccess` grants full access to `scout`, `reviewer`, `implementer`, custom Agents and
  every playbook stage, while under Supervised `scout`/`reviewer` default to `read_only` and
  `implementer` resolves to `isolated_write`; under `AutoAcceptEdits` the default policy is
  `isolated_write` and under `Auto` it is `auto_write`, and child workers still clamp to their
  parent. Worker spawn and playbook start persist the caller's `permission_mode` on the thread so
  playbook stage workers inherit it. `@reviewer` mounts an unmerged isolated worker worktree
  read-only via `workspace_from_worker_id` and receives the deterministic `git diff --stat`
  baseline; worker completions backfill `changed_files`, parse a structured `VERDICT:`
  (`approved`, `changes_requested`, `blocked`, `gap`, `done`) and run host-executed verification
  commands with real exit codes and bounded output previews.
- **Structured worker conversations and relay.** Each worker conversation is stored as structured
  turns reusing the Main Session item, tool and usage shapes, with segment-merged in-memory hot
  snapshots throttled by delta count and time. The worker detail tab renders those turns with the
  shared conversation components, per-turn and cumulative cost, `Task Packet & routing` details,
  diff view, failed-worker retry (optionally switching provider/model/effort), handoff to lead, and
  steer/follow-up inputs; Main Session cards expose status/verdict-aware one-click relay actions.
- **Playbooks, heterogeneous routing and directed wakes.** Built-in `feature-flow`, `review-gate`
  and `parallel-implement` playbooks persist stages with automatic, human-confirm and human-merge
  gates and a review-round budget. Heterogeneous routing avoids the union of upstream worker
  providers and the Main Session provider and records a `routing_note`. Finished root workers may
  create one deduplicated host-directed wake turn whose `wake_source` distinguishes
  `agent_team_feedback` from background-task wakes and deduplicates against `agent_team_wait`
  consumption, and the timeline renders a source-specific banner.
- **Artifacts, usage and core Agent Team settings.** Thread Artifacts (`proj_thread_artifacts`) belong to the
  generic host: only formal Markdown document cards from Main Session turns auto-save as
  `card_document` rows and enter the one Artifacts section (legacy `workspace`/`main_session` and
  `agent_worker` rows stay in the API but out of the panel), and pinned rows become the default
  handoff context. Worker cost accumulates across follow-ups and is
  merged into `GET /api/usage` as `sources` and `by_agent` (with UsagePanel source filtering and
  BY AGENT cards shown when the payload carries Agent Team worker data). Team Agents, Agent Workers,
  Playbooks, the Task Packet drawer, relay actions, heterogeneous routing and every `agent_team_*`
  RPC/HTTP/MCP surface are core Braid features, always available without a plugin dependency.
  Settings → Agent Team (under the core System group) hosts the native `Built-in Roles`,
  `Collaboration Policy` and `Automatic Workflow` tabs directly (zh `内置角色` / `协作策略` /
  `全自动工作流`), with the built-in playbooks and the `orchestrator-delivery` workflow under
  Automatic Workflow.

## Communication architecture design

Braid splits its surfaces by payload shape, not by convenience. Control traffic is small, ordered
and bidirectional; reads are idempotent and cacheable; bulk bytes are addressable by digest. Keeping
them apart is what stops a 4 MiB tool output from delaying an approval decision.

| Channel | Protocol | Direction | Owns |
| --- | --- | --- | --- |
| `/ws/rpc` | JSON-RPC 2.0 over WebSocket | bidirectional | commands, thread and host-wide subscriptions, subagent and session-boundary events, committed and transient events |
| `/api/*` | HTTP/JSON | request/response | identity, pairing, device administration, read projections, recent-thread reads, peer registry, directory listing, diagnostics, pull requests, commit messages, confined workspace-file previews, blob bytes |
| static | HTTP | request/response | the built workbench (`dist/`) or the copy compiled into the binary |
| Electron IPC | preload whitelist (`invoke` / `sendSync`) | renderer → Electron main → sidecar | endpoint, directory/path/editor/URL launches, window control, tray badge and status menu, approval popover, notification preferences, updater |

Only `/api/health` and `/api/auth/pair` are unauthenticated; every other `/api` route and `/ws/rpc`
requires a valid credential — the in-memory host token, a paired device token or a same-origin
session cookie. Compressed responses and a 16 MiB request-body limit apply to every route.

### Handshake and authentication

The socket is authenticated before a single frame is read. Failure is a plain HTTP status, never a
JSON-RPC error, so an unauthenticated peer learns nothing about the protocol.

```text
  GET /ws/rpc
    Sec-WebSocket-Protocol: braid.v1, auth.<token>
    Origin: <page origin>
  |
  +--> origin present but neither same-origin nor allow-listed ... 403
  +--> query string present ...................................... 401
  +--> braid.v1 missing from the subprotocols ................... 401
  +--> no valid auth.<token> and no session cookie .............. 401
  |
  +--> 101 Switching Protocols: echo braid.v1 only
       braid.ready { host, session_id } follows immediately
```

- A token is accepted only as the `auth.<token>` subprotocol or as a same-origin `braid_session`
  cookie. Any query-string credential is rejected.
- The host echoes exactly `braid.v1`; no other subprotocol is ever selected.
- An absent `Origin` is allowed for non-browser clients; a present one must equal `Host` or an
  explicitly allowed origin.
- A non-loopback bind needs a paired device, an active pairing flow or an in-memory credential
  before the listener opens.
- Pairing exchanges a one-time code for a persisted device token and sets the `HttpOnly`,
  `SameSite=Strict` cookie. Only the SHA-256 digest of a token is stored.

### Frame contract

Every frame is a JSON object; nothing is positional and nothing is length-prefixed.

| Frame | Shape | Meaning |
| --- | --- | --- |
| request | `{jsonrpc,id,method,params}` | one client call |
| success | `{jsonrpc,id,result}` | the call completed |
| failure | `{jsonrpc,id,error:{code,message,data}}` | the call was refused |
| ready | `{jsonrpc,method:"braid.ready",params:{host,session_id}}` | sent unsolicited once the socket is live |
| event | `{jsonrpc,method:"braid.event",seq,stream_id,event}` | one committed or transient server event |

`seq` is the committed position of the event in its stream, and `stream_id` is
`thread:<id>`. A transient frame such as a hot snapshot carries `seq: 0` because it is not in the
log.

Methods are accepted in both dotted and underscored spelling (`thread.subscribe` and
`thread_subscribe`), which keeps a hand-written client and the generated bindings compatible.

### Command path

```text
    client                 server                     serial actor
    |                      |                          |
    |  1 command           |                          |
    +--------------------->|                          |
    |                      |  2 map to a Command      |
    |                      |    stamp command_id      |
    |                      +------------------------->|
    |                      |                          |  3 one transaction
    |                      |                          |    receipt, events, projections
    |                      |                          |  4 commit
    |                      |  5 publish  <-------------------------+
    |  6 response  <---------------------+
    |                      |                          |
```

1. The client sends a method with its parameters.
2. `braid-server` validates the shape, maps the method onto a `Command` variant and stamps a
   `command_id` for that frame.
3. The command enters the runtime's bounded channel. Nothing else may mutate persisted state.
4. The actor writes the receipt, the events and the projection updates in one transaction.
5. Only after the commit does it publish, start or steer a provider turn and schedule outbox work.
6. The response reaches the client before the events that command produced, because the command
   path and the event forwarder share one gate per connection.

The receipt is keyed by `command_id`, so a `command_id` the runtime has already recorded answers
`already_accepted` instead of applying twice. `rejected` carries a structured `ErrorBody` and leaves
state untouched.

### Subscription and replay

A subscriber must never miss a frame and never see one twice. The ordering below is the whole
mechanism:

1. Attach a live receiver to the broadcast channel.
2. Read the thread's committed watermark.
3. Take the hot snapshot of the active turn, if one exists.
4. Read pending approvals.
5. Load committed events with `last_seq < seq <= committed_seq`.

Anything published during steps 2–5 stays queued on the receiver. Delivery then filters by two
rules: a committed frame at or below the captured watermark is already covered by the replay, and a
text or reasoning delta at or below the snapshot's `delta_seq` is already reflected in the
snapshot. The reply to `thread.subscribe` carries the thread, its turns, its queued turns, the
pending approvals, the bounded subagent summary list, `committed_seq` and the `hot` snapshot, so a
reconnecting client can rebuild the whole view from one ordered handshake. Child evidence items are
read separately through `subagent_history` with `after_sequence`, so the parent stream stays the
only thread forwarder.

When a subscriber falls further behind than the broadcast capacity, the host emits
`thread_resync_required` and the client re-subscribes from its own last sequence rather than
guessing what it missed.

### Provider data plane

Agent traffic never enters the control channel directly. An adapter owns its subprocess and
translates the provider's own protocol into `NormalizedAgentEvent` values, which the actor applies
on the same ordered path as commands.

| Provider | Invocation | Transport | Framing |
| --- | --- | --- | --- |
| Codex | `codex app-server` | stdio | JSON-RPC 2.0 with `initialize`, `thread/start`, `turn/start` |
| Claude Code | `claude -p --output-format stream-json --input-format stream-json --verbose` | stdio | NDJSON, with `control_request`/`control_response` for approvals |
| OpenCode | attached `OPENCODE_SERVER_URL` or `opencode serve --hostname 127.0.0.1 --port 0` | loopback HTTP + server-sent events | v2 session, prompt, permission and interrupt endpoints |
| ACP agent | the configured `acp_agents` command | stdio | newline-delimited JSON-RPC from the pinned Agent Client Protocol v1 schema |
| Claude Agent SDK bridge | enabled `sdk-bridge` executable | stdio | NDJSON `turn.start`/`turn.cancel` frames tagged by turn id |

Each turn owns one long-lived child process. On Unix the child leads its own process group, so
cancellation signals the whole tree; on every platform termination is staged as a graceful stop, a
bounded grace period and then a force kill, so no orphan survives. Events flow adapter →
`mpsc` (1024) → actor → database and bus; the adapter never writes state itself. A provider-native
subagent is normalised into the same stream: the adapter reports `supports_subagent_events`,
`supports_subagent_steer`, `supports_subagent_cancel` and `supports_child_approval` truthfully, and
`supports_session_fork` when it can fork a provider session. OpenCode advertises all five; Codex,
Claude Code and the SDK bridge project child events read-only; an ACP agent stays read-only. An
unsupported control is hidden or refused rather than offered as a no-op.

### Approvals, cancellation and steering

An approval is persisted before it is announced, so a client that connects later still sees it. The
decision travels back through the same command path, is committed, and only then wakes the blocked
turn through the in-memory router; the first decision wins and later duplicates are inert.
A structured question answers one field at a time through `ApprovalDecision.answers`, with the
legacy single `answer` kept for a one-field payload; the pending question lives in the sticky panel
above the composer, while the approval inbox uses the same field editor and the resolution writes a
reply activity that renders as the reader's own bubble. A child approval carries `subagent_id` and
appears only in its subagent pane, so the parent inline approval path never mixes two runs.

Cancellation and steering reuse that path. A stopping turn, a slash command and a provider switch
can never merge into the running turn, so the dispatch policy queues them instead. Because the
decision function is pure, two clients acting on different views of one thread converge on the same
outcome. A live subagent reuses the same command path through `subagent_steer` and
`subagent_cancel` only when the adapter advertises those capabilities.

### Versioning and failure behaviour

Both sides declare `protocol_version` and `min_compatible_protocol`; currently
`protocol_version` is `5` and `min_compatible_protocol` is `5`, and `WS_SUBPROTOCOL` is
`braid.v1`. A client refuses a host whose minimum is higher than the version it
speaks and stops retrying that host, while additive fields and unknown enum strings degrade to
`Unknown` instead of failing a decode.

| Failure | Observable behaviour |
| --- | --- |
| stream gap | `thread_resync_required`, then a fresh subscribe from `lastSeq` |
| socket drop | exponential backoff from 1 s to 30 s, then `session.hello` again |
| provider exit without a terminal frame | the streaming watchdog fails the turn; it is never replayed automatically |
| host restart | unfinished turns become `interrupted` before the listener binds, then the newest turn of each eligible thread is resumed on its provider session |
| side effect failure | leased retry with a bounded budget, then `dead_letter` |

## Requirements

| Tool | Version | Why |
| --- | --- | --- |
| Rust | 1.94 | pinned by `rust-toolchain.toml`; workspace MSRV 1.91, edition 2024 |
| Node.js | 26 | matches CI |
| pnpm | 12.23.0 | `packageManager` field; workspace catalog |
| `codex`, `claude` | any authenticated build | optional at runtime, required by the live suite |
| `gh` | any authenticated build | optional; pull-request stacks stay empty without it |
| Bun | 1.x | only to build or test the optional `sidecars/sdk-bridge` |
| Electron + electron-builder | 45.8.2 / 26.18 | workspace dev dependencies; only needed to run, build or package `desktop/` |

The Rust crates are the only thing you need to run the host. The frontend bundle is a static
directory that the host can serve.

## Quick start

```bash
# 1. Frontend workspace and bundle
pnpm install --frozen-lockfile
pnpm build

# 2. Run the headless host with the built workbench
cargo run -p braid-cli -- serve --web-dist dist
#   braid listening on http://127.0.0.1:7420

# 3. Mint a one-time pairing code (valid five minutes, burns on first use)
cargo run -p braid-cli -- pair
#   pairing code: <20 hex characters>

# 4. Open http://127.0.0.1:7420 and paste the code into the pairing dialog
```

Useful host options:

```bash
braid serve --bind 127.0.0.1:7421        # different port
braid serve --pair                       # mint a code at startup; permits a non-loopback bind
braid auth list                          # one JSON object per paired device
braid auth revoke <token_id>             # revoke a device
```

`pnpm dev` starts Vite on its own origin. The host accepts only same-origin or explicitly
allow-listed origins, so the UI served that way cannot open `/ws/rpc`; use `pnpm build` plus
`braid serve --web-dist dist` for a working end-to-end loop.

To ship the workbench inside the binary, build both and enforce the embed:

```bash
pnpm build
BRAID_REQUIRE_EMBEDDED_WEB_DIST=1 cargo build --release -p braid-cli --locked
```

The copied `braid` then serves the workbench with no `dist/` beside it, and `--web-dist` still
overrides it. `braid tools list|install|remove` manages registry tools under `~/.braid/tools`, and
`braid serve --local-embedded` boots the loopback-only host that administers peer hosts.

### Desktop shell

The desktop shell is `desktop/` (Electron 45.8.2 main process, sandboxed CommonJS preload and React
renderer) around `desktop-host/`, the Rust `braid-desktop-host` sidecar that runs the same embedded
host on an ephemeral loopback port. Electron main spawns the sidecar and speaks NDJSON over
stdin/stdout: the ready handshake returns the endpoint, host descriptor, desktop environment and
notification preferences, and the per-process 256-bit token lives only in process memory and the
pipe — never on disk, argv or environment. The renderer is served only at `app://braid` from the
built `dist/` under a strict content policy (`default-src 'self'; script-src 'self';
object-src 'none'; base-uri 'none'; connect-src 'self' http: https: ws: wss:;
img-src 'self' data: blob: https:; font-src 'self' data:; style-src 'self' 'unsafe-inline'`);
the sandboxed preload exposes only `window.braidDesktop` method whitelists and every IPC handler
validates sender origin and window. The default session allows only sanitized clipboard writes for
the app origin, blocks new windows, foreign navigation, webviews and `file:` requests, saves
downloads under `~/.braid/downloads`, and fixes Chromium `userData` at `~/.braid/electron`; the
renderer session and updater partition route through the host relay with loopback bypass and
QUIC/WebRTC/preconnect disabled. The sidecar registers `keyring-core` (Apple Keychain, Windows
Credential Manager, Linux keyutils; tests use the in-memory mock store), owns the peer registry,
plans and dedupes notifications, and is the single writer of
`~/.braid/desktop-preferences.json`. Closing the main window hides it to the tray instead of
exiting, so the host, running turns and live terminals keep working; the tray's **Open Braid**, the
Dock icon and an app reopen show, unminimize and focus the same window, and an active turn or live
terminal triggers one native confirmation before a menu or tray quit. macOS uses a hidden title bar
with `trafficLightPosition` 12/14 and `data-drag-region="deep"` regions mapped to
`-webkit-app-region`; a browser tab or non-macOS shell renders neither and keeps native chrome.
The one-time bridge-release UI-state import runs through `public/desktop-migration.js`, importing
only absent `braid.*` keys from `~/.braid/desktop-ui-state.json` into `app://braid` localStorage
before the module script starts, writing `~/.braid/desktop-ui-state.migrated.json` and deleting the
source, and showing an explicit notice when the export is corrupt.
Release, signing, feed cutover, rollback and uninstall live in `docs/desktop-release-runbook.md`.

```bash
# build the renderer, Electron main/preload and sidecar
pnpm build
cargo build -p braid-desktop-host --locked

# run the desktop shell in development (optionally with BRAID_ELECTRON_DEV_URL=http://localhost:5173)
pnpm dev
pnpm --dir desktop start

# package installers
pnpm --dir desktop pack:mac   # macOS arm64 dmg/zip
pnpm --dir desktop pack:win   # Windows x64 NSIS
```

### Tray status menu

The tray icon carries a status menu built from a bounded, credential-free model the workbench
publishes; its native entries keep working while the window is hidden.

- **Host header** names the active host; **Open Braid** reveals, unminimizes and focuses the window.
- **Hosts** marks the active host with a check mark, keeps a failed peer listed but disabled, and
  offers **Add Remote Host…**, which opens Settings on Hosts beside the Add remote host dialog.
- **Recent Threads** lists at most eight threads across the active host's projects, read through the
  additive `GET /api/recent-threads?limit=<n>` route (default 8, clamped to `1..=20`). A peer that
  predates the route shows an empty section instead of an error.
- **Settings…**, **About Braid** (a native dialog with the app version, protocol version and host
  identity) and **Quit Braid**, which shares the quit confirmation used by macOS Cmd+Q and stops
  the sidecar before exiting.

The tray badge (macOS menu-bar title and tooltip) and the Dock tile mirror the aggregated
pending-approval count. The workbench publishes at most 12 hosts and 8 recent threads with labels
clamped to 60 characters, publishes only a changed signature through `Platform.updateTrayMenu`
(preload `updateTrayMenu`, IPC `braid:update-tray-menu`), mirrors the count through
`Platform.updateTrayBadge` (`braid:update-tray-badge`), and receives selected entries through the
`braid://tray-action` event. The native shell receives labels, ids and counts only — never an
endpoint or a credential.

## Sidebar, tool pages and updates

The sidebar is the primary navigation surface: one project-grouped conversation list with a fixed
Archived section above the footer.

- **Header, host switching and startup.** The sidebar top bar shows a static, display-only Braid
  logo and wordmark on the left with the Collapse sidebar control on the right; the
  always-visible `New Thread` toolbar button below it returns to the No Project draft. Host
  status and switching live in the composer context bar's `Switch host: <display
  name>` trigger, which opens the upward-anchored host switcher panel in desktop mode, shows the
  host name and readiness dot as static text in a browser, and leaves a standalone composer on its
  legacy Host listbox. The panel only lists hosts and switches between them; adding, editing,
  enabling or removing a remote peer belongs to Settings → Hosts, which is desktop-only, so a
  browser build shows just the active host descriptor there. Startup, `New Thread` and a host switch
  without an explicit thread jump land on the No Project draft with no historical thread
  auto-selected, while an explicit thread row still opens that conversation.
- **Draft composer.** Host, Project and Branch render in the initial draft and in a 0-turn empty
  thread; the draft names the target project's current main-checkout branch, refreshed from Git by
  the host's workspace listing. A populated or busy thread detail hides the Host, Project and
  Branch controls; its session context panel shows the checkout's live uncommitted `Changes` totals,
  file count and `+/-` with a compact status icon for uncommitted, committed, pushed or conflicted
  work rather than a badge or status word, and does not render a branch row or a Push Repository
  disclosure. Review's diff tab carries the Commit and Push actions and auto-generates the commit
  message into its editable field when the tab opens with a blank message (a still-blank Commit
  fills it too), while the left sidebar hover preview shows the current branch's source branch
  (`From <base>`) only when one exists;
  switching Project from a 0-turn thread moves to a draft for the chosen project without changing
  that thread's own `project_id`. `braid.preferences` persists a validated `composerDefaults` group
  resolved by `resolveComposerDefaults`: a stored provider, model or effort survives only while the
  host still
  offers it, otherwise the first ready provider, its first model and that model's default effort
  take over, and the permission mode is clamped to what the provider declares. New Thread entry
  points are the fixed toolbar's always-visible New thread control, which opens the No Project
  draft, the project rows, the command palette and the composer Branch menu. The model picker
  marks Codex and Claude in their brand colours, keeps OpenCode and the generic mark theme-coloured,
  and shows a separate danger dot for an agent needing attention.

- **Project-grouped list.** `src/features/thread/thread-sections.ts` exports `buildProjectGroups`,
  which returns one `ProjectGroup` per visible project in the host's display order plus a global
  pinned list, a working list and an archived list. Pinned conversations leave their project for one
  top-most Pinned section, newest pin first; every thread that is neither archived, pinned nor in
  flight appears under its project, newest first; No Project
  appears last only while it owns a listed conversation, and a project with no unarchived
  conversation is hidden. Each header toggles collapse without a leading chevron
  and carries its `ProjectBadge` (or dashed folder for No Project), count, highest-priority status
  dot, shortest parent-path disambiguator when project names collide, and hover/focus `New thread`
  and `Project actions` controls; collapsed project ids persist in
  `braid.preferences.sidebar.collapsedProjects` and reset on host switches. Clicking a collapsed
  header also makes that project the target of the next New Thread, an expanded-header click only
  collapses it, and no header click opens a conversation. Grouped active cards omit the redundant
  project header line while cross-project Pinned, Working and Archived cards retain full three-row cards;
  every card's hover preview card displays its branch (including No Project), its source branch
  when one exists, and splits `Model` and `Reasoning effort` onto separate rows. Archived starts
  collapsed; opening it shows 10 rows and
  reveals 25 more per **Show more**, keeping the revealed count across a collapse.
- **Fixed Archived and global Working.** The Archived section sits outside the scroll area, fixed
  immediately above the footer action row, with its count on the left, its trailing chevron as the
  sidebar's only disclosure control, and its rows opening above the header inside a bounded scroll.
  Its rows keep unarchive, rename, copy, delete, selection, drag and single or batch context menus,
  and the section still accepts archive drops. Every in-flight run and every conversation a host
  restart interrupted leaves its project for the bottom `Working` section inside the scroll area
  and stays there across the restart: the interrupted card
  carries a muted `Interrupted` chip titled `Host restarted during this run`, keeps its place until
  the host resumes that turn as `preparing`, or until the next message starts a fresh run when the
  turn cannot be resumed automatically.
- **Durable arrangement.** `thread_pin` and `thread_unpin` write or clear the nullable `pinned_at`
  column from migration `0006_thread_arrangement.sql`, while `thread_archive` and `thread_unarchive`
  write or clear the nullable `archived_at` marker from `0005_hidden_projects_and_thread_archives.sql`.
  A pin rejects an archived thread, and archiving keeps the pin marker. Rows support Cmd/Ctrl and
  Shift selection, batch context menus, pin and archive actions, drag to Archived, and a composer
  drop that inserts one `braid-ctx://v1/thread/<id>` reference per row.
- **Search, filter and history.** The fixed toolbar searches thread titles and persisted turn text
  through `GET /api/threads/search`, bounded to 50 rows, with title matches first, deduplicated
  threads and a local title fallback for a host that predates the route. Arrow keys move the
  highlight and Enter opens a result, and an active search replaces the scrollable list while the
  fixed Archived header stays in place. The project filter narrows the project groups and the live
  Archived projection and shows a No Project choice only while that space has threads;
  `Alt+ArrowLeft`/`Alt+ArrowRight` step through a bounded 50-entry thread history (there are no
  Back/Forward history buttons). `Mod+B` and the desktop collapse control persist
  `layout.sidebarCollapsed`, and
  eight-second undo notice reverses the latest accepted arrangement, also through `Mod+Z`. The
  sidebar has no view switch or Working-shelf preference: `sidebar.mode`, `sidebar.workingShelf` and
  `SidebarPreferences` are removed, and an old stored `sidebar` group is ignored and dropped on the
  next preference write while every other group survives.
- **Tool pages.** Usage aggregates `proj_turns.usage_json` over trailing local calendar days clamped
  to `1..=365` by provider, model and project, resolving project names and the No Project label.
  Its Overview/Cost/Tokens views share a summary hero (a cost is complete only while every included
  turn reports one; otherwise it shows the reported partial sum and missing-cost counts), a
  Daily/Weekly trend over zero-filled local-day and Monday-start-week buckets (7/30-day periods open
  daily, 90-day weekly), and relative-bar distribution cards; token numbers are abbreviated, and an
  older host payload without cost coverage or trend buckets still renders the hero and cards.
  Pull requests and Issues read live forge data per project and gate on `supports_pr_sync` and
  `supports_issue_sync`; an older peer without a bit hides that entry, and a missing or
  unauthenticated `gh`, a non-GitHub remote or a timeout renders an explicit unavailable state
  instead of a page failure. The footer keeps Worktrees (when supported), Pull requests, Issues and
  Usage as a left-aligned group of icon-only buttons, with the right-aligned Updates entry beside
  Settings and no divider between the groups; the work tools and Settings each have an accessible
  name and a matching title, while Updates has the accessible name `Updates` and a dynamic status
  title; approvals stay reachable from the composer host switcher and the command palette. Settings is a two-pane dialog whose System section lists Appearance, Composer, Agent Team, Shortcuts,
  Notifications, Network, Projects, Providers, Hosts, CLI & Skills, Devices and About & Diagnostics,
  plus a Plugins group for active plugin settings sections; Agent Team is a core System settings
  category with Built-in Roles, Collaboration Policy and Automatic Workflow tabs. It holds the theme and Seasonal Effects
  switches, new-draft composer defaults and favorite models, keyboard chords, desktop notification
  preferences, per-project Auto worktree, provider updates, remote-host management, paired devices
  with inline revoke confirmation, and host identity, desktop updates and diagnostics; the
  notification and host-management groups show a browser build a desktop-only notice.
- **Provider maintenance.** Only compiled descriptors can run: `codex update`, `claude update`,
  `opencode upgrade` and `agy update`. A client sees the exact command and starts it only by
  confirming its digest;
  one host-wide slot runs at most one job, bounded to fifteen minutes with a 16 KiB output tail, and
  success is reported only after a post-update health probe reaches at least the expected latest
  version. ACP agents and the Claude Agent SDK bridge have no descriptor and report unsupported.
- **Desktop update.** The desktop shell reports OS, architecture and the Apple-Silicon hardware
  flag through `desktop_environment`, and runs Braid's own app-update check, download and restart
  through `electron-updater` on a fixed `idle → checking → up_to_date | available → downloading →
  restart | error` state machine with `autoDownload=false` and `autoInstallOnAppQuit=false`; the
  restart action stops the sidecar before `quitAndInstall(false, true)`. The controls render in
  Settings → About & Diagnostics and in the sidebar Updates popover on desktop only; a browser
  build hides the Braid app row while still showing Agent CLI provider updates. Settings → Providers
  shows provider versions, state, command confirmation, job output and unsupported rows. Release,
  signing and feed details live in `docs/desktop-release-runbook.md`.

## Desktop notifications

The `braid-desktop-host` sidecar plans and filters native OS notifications for the local embedded
host and Electron main displays them: authentication failures and terminal turn outcomes. A banner
names the action and the project and thread; the host display name is never included. Tool
approvals and structured questions stay in the menu-bar approval popover, and browser approvals
stay in their thread-scoped browser card; neither posts a desktop banner. Completed, interrupted
and cancelled turns post a silent banner, while authentication failures and failed turns use the
alert sound. Clicking a banner reveals and focuses the Braid window. macOS asks for notification
permission on first launch.

Settings → Notifications edits the persisted preferences — banners, alert sound and quiet while
Braid is focused — stored as camelCase JSON at `~/.braid/desktop-preferences.json` (banners on,
sound on, quiet while focused off by default) and read or written through the sidecar's
`get_desktop_preferences`/`set_desktop_preferences` commands, exposed to the workbench as
`getNotificationPreferences`/`setNotificationPreferences`; the sidecar is the single writer and
also receives window focus through `set_window_focused`. A browser build shows a desktop-only
notice instead. Turning banners off suppresses every native notification, turning sound off keeps
the banner and drops its sound, and quiet-while-focused suppresses banners only while the main
window is focused.

Notifications describe the local host only. A remote headless host does not post banners on the
desktop machine: remote and browser clients receive the same notifiable observation events on the
host event stream and fold them into the client runtime's bounded attention stream, while native
desktop banners and the approval popover stay local. The sidecar's notification consumer is a
built-in subscriber of the host's unified hook event stream
(`RuntimeHandle::subscribe_hook_events()`): it plans, filters and deduplicates `auth.required` and
`turn.ended` drafts while reading its preferences from `~/.braid/desktop-preferences.json`, and
Electron main shows each accepted draft as a native `Notification`; waiting tool approvals and
structured questions stay in the menu-bar popover and browser approvals stay in their
thread-scoped browser card, with no desktop banner for either. Host-level hooks remain the right
tool for headless automation.

## Session hooks

The host reads `<data dir>/hooks.toml` at startup, can hot reload it on a running local embedded
host, and turns session lifecycle events into observer-only external commands; `hooks.example.toml`
shows approval, question, turn-end and opt-in development-automation entries. These hooks are for
headless hosts and external automation: the desktop app consumes the same host hook events as a
built-in notification consumer for `auth.required` and `turn.ended`, while approvals and questions
never post desktop banners, so copying the `osascript` approval/question entries into a desktop
host would duplicate the in-app popover reminder rather than a desktop banner.

- Events cover the 34 admitted low-frequency lifecycle observers: `thread.started`, `thread.idle`,
  `thread.archived`, `thread.deleted`, `thread.status_changed`, `thread.renamed`,
  `prompt.submitted`, `turn.started`, `turn.ended`, `approval.waiting/resolved`,
  `question.waiting/resolved`, `action_approval.waiting/resolved`, `auth.required`,
  `changes.committed/pushed`, `project.deleted`, `workspace.updated`,
  `checkpoint.created/restored`, `pull_requests.updated`, `queue.changed`,
  `subagent.started/completed`, `providers.updated`, `remote_hosts.updated`,
  `browser.session_opened_by_agent`, `background_task.started/finished`,
  `browser_approval.waiting/resolved` and `agent_team.guardrail_blocked`; waiting for an approval and
  waiting for a selection are separate events. A commit or push observed in a session checkout
  arrives as `changes.committed` or `changes.pushed` with `workspace_id`, `branch`, `head` and, for
  a commit, `subject`. Streaming and high-frequency progress events (text/reasoning deltas, tool
  progress, browser cursor and subagent steps, download progress) are permanently excluded, and
  `background_task.*` reports state transitions only. `braid hooks events` prints the catalog with
  each event's source (`committed`, `detached` or `direct`) and description.
- Each matching hook is enqueued as a `run_hook` outbox effect inside the host transaction and runs
  on a dedicated worker. The command reads a `braid.hook.v1` JSON envelope from standard input,
  receives event identity through `BRAID_*` variables, and runs in the thread workspace for
  `cwd = "thread"` or the data directory for `cwd = "host"`. The hook stdin envelope stays
  `braid.hook.v1` compatible with its existing `event_id` unchanged. The host event stream
  `EventEnvelope` carries an optional stable `hook_event_id` on notifiable observation events
  (approval/question/action/browser approvals, `auth.required`, `turn.ended`,
  `background_task.started/finished` and `agent_team.guardrail_blocked`), qualified by event kind and a
  stable identity so duplicate thread/global deliveries, replay and reconnect keep one id; repeated
  `background_task_updated` progress frames share the transition identity, while streaming deltas
  and tool progress carry none. The host-wide summary whitelist also forwards `turn_completed`,
  `turn_updated`, `turn_interrupted` and `agent_team_guardrail_blocked`. `@braid/client-runtime` folds
  accepted frames from every host into the bounded in-memory attention stream
  (`BraidState.attention.events` with `onAttention`), deduplicating by `host_id:hook_event_id` and
  synthesizing the same key from payload identity for legacy peers that omit the field; the workbench
  does not mount an in-app notification center from that stream, while remote hosts still post no
  OS banners.
- Existing `hooks.toml` documents keep working unchanged. This host implements the additive `when`
  (or `filter`) matcher with keys `outcome`, `status`, `provider`, `workspace_id`,
  `workspace_id_contains`, `thread_id` and `origin`, plus wildcard events written `<namespace>.*`
  such as `turn.*` or `approval.*`; unknown keys, empty values, wrong types, malformed patterns and
  unknown exact events are rejected fail-closed. Every condition must hold, and external enqueue,
  outbox recheck and dedupe use the same matcher. `status` and `outcome` stay interchangeable and
  look through each event's real nested payload field (`thread`, `workspace`, `turn`, `approval`,
  `run`, `task`, `session` or a transition's `to`); `BackgroundTaskSummary` carries no provider
  field, so a `provider` condition never matches a background-task event. An older host rejects
  unknown fields fail-closed and refuses to start, so `hooks.example.toml` documents the new syntax
  only in comments. Hot reload applies a candidate through the shared `HookRegistry` without
  rebuilding it: `PUT /api/hooks` validates the document with the same `parse_hooks` rules, writes
  `<data dir>/hooks.toml` atomically through a sibling temporary file and swap-replaces the active
  specs, while `POST /api/hooks/reload` re-reads an operator-edited file and applies it; the
  transition tracker, built-in event subscription and proxy environment stay attached, and an
  invalid candidate or failed write keeps both the old file and the old active specs. Writes are
  limited to the local embedded host (`HostKind::LocalEmbedded`; a remote headless host answers
  `403 forbidden`) and reads (`GET /api/hooks`) stay available to every authenticated client; every
  candidate follows the existing `/api` Bearer/cookie, Origin and CSRF rules. Rolling back a host
  that accepted new fields requires stopping the new event sources or clearing pending `run_hook`
  outbox rows first.
- Hooks only observe. A timeout, non-zero exit or large output is recorded and retried, never
  failing a turn, approval or card; no hook can block, deny or mutate state. `hooks.toml` is
  host-level only; repository-provided project-level hooks are out of scope. Provider-native hooks
  stay isolated in the provider adapter layer: observation-only callbacks may map into host
  observer events, while interception callbacks never enter `hooks.toml`.
- The MCP surface adds only two read-only polling tools over committed observation events,
  `hooks_events_list` and `hooks_events_follow`, served over the existing `POST /mcp`. Both accept
  an optional `since_cursor` (documented opaque format `v1:<sequence>`) and optional `limit`
  (default 50, clamped to 1..=200), and return ascending `events` records carrying `event`,
  `hook_event`, `hook_event_id`, `thread_id`, `seq`, `cursor`, `occurred_at` and bounded
  credential-free `data`, plus `next_cursor` and `has_more`; `hooks_events_list` returns the newest
  window while `hooks_events_follow` returns the earliest events after the cursor for incremental
  polling without duplicates, blocking, long connections or SSE, and an invalid cursor returns a
  `validation_failed` tool error. Results are filtered by the caller's token project/thread/turn
  scope (only committed thread-stream events exist in the persistent source, so tokens carrying a
  browser space or session scope are rejected), and space/session scoped, unscoped,
  `browser_subagent` and `agent_team_leaf` tokens neither list nor call the tools (`policy_denied`).
  `has_more` and `next_cursor` follow only the scanned window, so an empty page never claims more
  and a limit-1 follow walk advances the cursor without repeating or dropping events. No mutating
  MCP tool is added, and the existing `background_task_notify` and `agent_team_*` tools remain
  documented existing exceptions.
- Thread-card status text and icons remain a `ThreadStatus` projection; `thread.status_changed` is
  an event for external notifications and cannot override the card.
- `braid hooks events` prints the read-only event catalog, `braid hooks list` shows each hook's
  event selector and conditions, `braid hooks check` validates a hooks document offline and
  reports the failing line or reason, `braid hooks reload` asks a running local embedded host to
  re-read `<data dir>/hooks.toml` through `POST /api/hooks/reload` (discovering the endpoint and
  credential from `BRAID_HOST_URL`/`BRAID_TOKEN`, `cli-control.json` or `secret`, or taking
  `--url`/`--token`), `braid hooks test approval.waiting` runs matching hooks against the event's
  synthetic sample payload (and explains hooks skipped by `when`), and
  `braid hooks log --limit 20 --status dead_letter` reads recent deliveries from the outbox.

## Data directory

Everything a host persists lives under `~/.braid` (created with owner-only permissions):

| Path | Contents |
| --- | --- |
| `braid.db` | SQLite database: receipts, event log, projections, device tokens, peer metadata, outbox |
| `host.json` | stable host identity (`host_id`, display name) |
| `pairing_codes.json` | hashed, expiring pairing codes plus the advisory lock file |
| `blobs/` | content-addressed attachments and spilled turn output, created on first write |
| `secret` | optional operator-supplied secret document, `0600`, holding the auth secret and peer tokens |
| `config.toml` | optional host configuration override |
| `hooks.toml` | optional host-level session hook commands; absent means disabled |
| `logs/` | redacted rotating logs and the bounded diagnostics tail |
| `worktrees/` | default isolated worktree root |
| `loose/` | one folder per No Project thread; deleting a thread keeps its folder |
| `tools/` | installed registry tools, each verified and extracted atomically |
| `trusted_actions.json` | `0600` action digests, locked and replaced atomically |
| `network-proxy.json` | `0600` outbound network proxy mode and optional manual proxy URL (auto by default) |
| `desktop-preferences.json` | desktop notification preferences as camelCase JSON, written by the sidecar |
| `electron/` | fixed Chromium `userData` directory; with `app://braid` it is the `localStorage` namespace and must not change |
| `downloads/` | default Electron download directory |
| `desktop-ui-state.json` | one-time bridge-release UI-state export, deleted after import |
| `desktop-ui-state.migrated.json` | `0600` marker recording the completed one-time UI-state import |

Runtime state never enters Git. The headless host reads its credential from `BRAID_AUTH_TOKEN` for
a single run, falling back to the `secret` document; the desktop sidecar keeps its session token in
process memory (never on disk, argv or environment) and hands it to Electron main over the stdio
pipe, while peer device tokens and provider credentials live in the OS keychain under service
`dev.braid.app`.

## Development commands

| Purpose | Command |
| --- | --- |
| Rust build check | `cargo check` |
| Full Rust tests | `cargo test --locked` |
| One crate's tests | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` |
| Desktop sidecar tests | `cargo test --manifest-path desktop-host/Cargo.toml` |
| Desktop shell build | `pnpm --dir desktop build` (root `pnpm build` also builds the Vite renderer) |
| Electron main unit tests | `pnpm --dir desktop test` |
| Electron E2E | `pnpm test:e2e:electron` (flags `--suite`, `--build`) |
| Package desktop | `pnpm --dir desktop pack:mac` or `pnpm --dir desktop pack:win` |
| Frontend tests | `pnpm test` |
| Client runtime tests | `pnpm --filter @braid/client-runtime test` |
| Types | `pnpm typecheck` |
| Lint and format | `pnpm lint` (Biome) |
| Frontend bundle | `pnpm build` |
| Protocol drift | `bash scripts/verify-protocol-ts.sh` |
| Layering | `bash scripts/verify-arch-boundaries.sh` |
| Layering plus final target | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| Tool administration | `braid tools list` and `braid tools install <id> --file <path> --sha256 <hex>` |
| Optional SDK bridge | `pnpm --filter @braid/sdk-bridge typecheck` and `build` (Bun) |
| Browser E2E | `pnpm build && BRAID_REQUIRE_EMBEDDED_WEB_DIST=1 cargo build -p braid-cli --locked && pnpm test:e2e` |
| Live CLI acceptance | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |

`--strict-final` additionally requires every layer entry file and a built `dist/`, so run
`pnpm build` first. The browser E2E check attaches Playwright over loopback CDP to the host-managed
Chromium inside two real-Chrome profiles against a local binary:
a pure-browser host serving the embedded client from a directory with no `dist/`, and a desktop
bridge that drives one loopback local host plus two peers, switching hosts, disconnecting one peer
and aggregating another peer's approval. The live suite requires authenticated `codex` and `claude`
binaries; a missing or unauthenticated CLI is a failure, never a skip. CI runs the single
`pnpm verify` gate, a separate Linux workflow proves the copied single binary needs no Node or Bun,
and the browser E2E check stays a local managed-Chromium check.

### Verification

`pnpm verify` is the single verification entry. It runs every check declared in
`checks/registry.json` in order, prints one result per check and stops at the first failure; CI runs
the same command, so a local pass and a CI pass mean the same thing.

```bash
pnpm verify          # every registered check
pnpm verify:fast     # fast tier: formatting, lint, types and the check library's own tests
pnpm verify:diff     # whole gate scoped to the changed-file set from HEAD
pnpm hooks:install   # opt-in pre-commit hook (fast tier)
```

Each registry entry declares its kind, tier, covered and uncovered failure classes, owner, invariant
and a `review_by` date (at most 365 days ahead) enforced by the metadata gate; `frozen_until` skips
a known-broken check for at most 30 days with an explicit `freeze_reason` and `freeze_owner`, and an
expired freeze fails the gate. Anti-bypass guardrails keep the gate trustworthy: `checks/required.json`
locks every required check's identity, tier and exact command/module alongside required unit tests and
allowed owners; `checks/suppressions.json` budgets every lint suppression, ignored or skipped test and
`biome.json` exclusion with expiration dates; `checks/test-manifest.json` pins minimum test, fixture
and incident counts plus ignored/pending ceilings; rule blind spots surface as warnings and fail when
exceeding `max_blind_spots`. `scripts/check-registry.js` validates these manifests, `package.json`
gate scripts, the `.githooks/pre-commit` and `.githooks/commit-msg` hooks, the single
`.github/workflows/ci.yml` gate step with its full-history checkout and pre-gate runner disk cleanup, and the independent
`.github/workflows/verify-canary.yml` (which executes core checks directly without `scripts/verify.js`),
while `.github/CODEOWNERS` protects gate, rule, hook, workflow and toolchain files. `scripts/check-suite.js`
proves the checks themselves against declarative fixtures under `checks/fixtures/` and escaped defects
under `checks/incidents/`. Diff-aware checks receive the changed set from `HEAD` (or `--diff-base <ref>`)
through `BRAID_VERIFY_CHANGED_FILES`, untracked files included, while a whole-repository run passes no
set at all. `rust-toolchain.toml` pins Rust 1.94 with `clippy` and `rustfmt` so local and CI verdicts
match. Hooks are opt-in: `pre-commit` runs the fast tier, `commit-msg` rejects a non-Chinese
subject, and the fast `commit-message` check validates the CI push or pull-request range; a push
runs no local full gate, and CI remains authoritative. The fast `notes-pairing` check rejects an
incomplete note triplet or a stale bilingual-pair hash, and the fast `escape-dismissal` rule rejects a
global keydown listener that handles Escape itself. The fast `duplicate-implementations` rule rejects a
function body that appears verbatim in two product files, and `inline-host-descriptor` keeps host
capability fixtures in one typed factory so a protocol field is added once. Before the gate, `ci.yml` frees the runner image's unused
preinstalled SDKs and prints `df -h /`, so the Rust suite keeps disk headroom on `ubuntu-latest`. `checks/test-manifest.json`
pins the minimum Rust, desktop, root Vitest and client-runtime totals with ignored and pending
ceilings, so a new suite raises the floor in the same change. The separate
`.github/workflows/release-linux-binary.yml` builds the embedded binary, stages it alone and serves
it with no Node, Bun or `dist/`, keeping the single-step `pnpm verify` contract in `ci.yml`
untouched.

## Rules that keep the layers sound

The design sections above explain why these hold; this list is the operational checklist.

**The protocol has one authority.** `crates/braid-protocol` defines every wire type. Never edit
`packages/protocol-ts` by hand; regenerate it:

```bash
cargo run -p braid-protocol --bin export-ts    # write
bash scripts/verify-protocol-ts.sh             # check for drift, then typecheck
```

Wire changes stay additive: a rename or a removal is a breaking change and needs a protocol version
step, while `PROTOCOL_VERSION`, `MIN_COMPATIBLE_PROTOCOL` and `WS_SUBPROTOCOL` gate the peers.

**One writer, one transaction.** A state change that is not applied by the serial actor is a bug,
and a long-lived turn never belongs in `outbox_effects`.

**Two numbers bound a turn's memory:** the 4 MiB buffer cap and the 256 KiB tool spill threshold.
Both are configuration (`HotBufferLimits`), so changing one is a decision about the host's worst-case
turn, not a local tweak.

**The transport does not own state.** `braid-server` may translate and enforce; it may not persist.
The same boundary keeps business logic out of the native desktop IPC commands.

**One owner for Escape dismissal.** A non-modal surface registers with `useEscapeDismiss` from
`src/components/ui/escape-layer.ts`; never add a `document` or `window` keydown listener that handles
`Escape`. The shared layer dismisses only the topmost registered surface and yields to a modal or menu
that consumed the key, so adding a surface never edits another surface's precedence. The fast
`escape-dismissal` rule fails a raw listener.

**A client method stays callable when detached.** `HttpClient`, `RpcClient` and `PtyClient` bind their
prototype methods to the instance at construction, so a component may store `client.http.listProjects`
in a local or hand it to an effect as a callback. Never re-add `.bind(...)` or `.call(...)` at a call
site; the client-runtime regression test enumerates every prototype method of all three clients.

## Extension recipes

| Goal | Touch |
| --- | --- |
| Add a provider | implement `ProviderAdapter` in `crates/braid-adapters`, register it in `AdapterRegistry`; core, transports and wire types stay unchanged |
| Add an ACP agent | add it to `acp_agents` in `~/.braid/config.toml`; the generic adapter needs no code change |
| Install a registry tool | add it to a manifest and run `braid tools install <id> --manifest <url>`; the archive must match its SHA-256 |
| Add a wire type or field | edit `crates/braid-protocol`, regenerate the TypeScript bindings, keep the change additive |
| Add a command | add it to `Command` in `crates/braid-protocol/src/rpc.rs`, handle it in `crates/braid-server/src/ws_rpc.rs`, apply it in the core runtime actor |
| Add a read endpoint | add the DTO to `crates/braid-protocol/src/http.rs` and the handler in `crates/braid-server/src/api_*.rs`, then wire it into the protected router |
| Add a UI feature | add a directory under `src/features/`; import another feature only through `../<feature>` or its `index` barrel, and keep environment behavior in `src/platform` |
| Change persistence | add a migration under `crates/braid-core/migrations/`; never edit an applied migration |

## Known boundaries

- Capability flags are advertised per host: `supports_remote_fs` is set by every host,
  `supports_sdk_bridge` requires both the setting and an installed executable, and
  `supports_pty`, `supports_paginated_diff`, `supports_attachments`, `supports_diagnostics`,
  `supports_pr_sync` and `supports_handoff` gate their surfaces in the workbench. Provider-level
  `supports_subagent_events`, `supports_subagent_steer`, `supports_subagent_cancel`,
  `supports_child_approval` and `supports_session_fork` report what each provider can do: the child
  controls appear only with their capability, while the fork action stays offered and the host
  refuses an unsupported source.
- Peer administration and the multi-host switcher exist only in the desktop shell; a browser build
  stays on one same-origin host.
- Pull-request stacks need an authenticated `gh` and a GitHub remote; anything else degrades to an
  empty list instead of failing the turn.
- Workspace-file preview is read-only and confined to the recorded checkout: active markup, binary
  bytes and files above 2 MiB never render, a registered checkout that lives under the managed
  worktrees root inside the data directory stays readable, and an older host answers `404` instead
  of serving.
- A conversation fork needs an idle shared-main thread with at least one completed turn; the action
  is offered and the host refuses a provider not advertising `supports_session_fork`, an active turn
  or an isolated worktree. It copies completed turns and attachment rows, never subagent runs or
  per-turn approvals.
- Native subagent parity is fixture-proven: the live CLI suites are optional and require
  authenticated `codex` and `claude` binaries, so a missing CLI is a failure, never a claim of live
  parity.
- Provider probes have a startup budget of four seconds; a slow probe continues in the background
  and the descriptor refreshes later.
- Provider updates execute a real, compiled command against a globally installed CLI and are
  reported, never rolled back; ACP agents and the Claude Agent SDK bridge stay unsupported because
  they have no update descriptor.
- The Electron desktop update path renders in Settings → About & Diagnostics and the sidebar
  Updates popover on desktop, which check, download and restart a signed build; a browser build
  hides the Braid app row while still showing Agent CLI provider updates. `electron-updater` never
  downloads or installs on its own, and tagged releases publish `latest-mac.yml`/`latest.yml` with
  blockmaps from `.github/workflows/release.yml` while nightly builds stay prereleases. Packaging,
  signing, feed cutover, rollback and uninstall live in `docs/desktop-release-runbook.md`.
- Sidebar search is a bounded `LIKE` read over titles and persisted turn text (at most 50 rows); it
  is not full-text search. Usage covers at most the trailing 365 days. Pull-request and issue pages
  need an authenticated `gh` and a GitHub remote, and otherwise show their explicit unavailable state.
- Crash recovery keeps an in-flight turn's persisted message, attachments and provider session: the
  turn becomes `interrupted` before the listener binds, then the host automatically resumes the
  newest interrupted turn of every unarchived thread whose workspace is still active, sending a
  started turn one continuation prompt and a never-started turn its original message. Archived
  threads, inactive workspaces, rolled-back turns and older superseded turns stay `interrupted`
  until the operator acts.
- `desktop/dist/`, `desktop/release/` and `desktop/build/sidecar/` are generated at build and
  package time and are not tracked.

## Documentation map

| File | Purpose |
| --- | --- |
| `MEMORY.md` | current architecture, invariants, commands and conventions — read this before changing behavior |
| `docs/` | on-demand runtime, host-entry and workbench contracts linked from `MEMORY.md` |
| `.ai-workflow/AGENTS.md` | workflow contract for agents working in this repository |
| `.ai-workflow/index/navigation.md` | feature catalog with entry points and responsibilities |
| `.ai-workflow/notes/implemented/` | decision records with rationale and rejected alternatives |

## License

MIT. The workspace `Cargo.toml` declares `license = "MIT"`; the repository does not yet ship a
`LICENSE` file.
