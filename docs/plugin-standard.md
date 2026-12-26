# Braid Plugin Standard

Braid provides a standalone, hot-pluggable plugin system with one authoritative Rust host runtime shared by both the desktop app and the headless `braid serve` web workbench. Every plugin—whether bundled, installed from a catalog, or loaded from a local development directory—must follow this standard to pass validation, install, activate, update, and run.

> Naming rule: standard identifiers, schemas, filenames, API routes, and protocol types use clean semantic names without numeric version suffixes. Compatibility is governed exclusively by SemVer plugin `version`, `engines.braid`, and additive wire compatibility.

---

## 1. Execution Profiles (Least Privilege)

Every plugin declares one `execution` profile representing the highest privilege tier it requires. Declaring contributions or capabilities beyond the declared profile fails validation.

| Profile | Description | Runtime Location |
| --- | --- | --- |
| `data` | Static data packs (themes, icon sets, locales, prompt presets). No executable code. | Read by Rust host, projected to workbench |
| `declarative` | Commands, keybindings, role/workflow presets, declarative settings, and host-managed MCP server declarations. No custom code process. | Evaluated directly by Rust host |
| `sandboxed-ui` | Interactive UI rendered via host-drawn declarative component trees (`components`) or isolated plugin frames. No filesystem or direct network access. | Rendered by React host component renderer (strict CSP `script-src 'self'`) |
| `sidecar` | Full-stack plugins carrying an independent child process communicating over NDJSON JSON-RPC on `stdio`, optionally combined with `sandboxed-ui`, `declarative` settings, and MCP tools. | Independent process managed by Rust host with allowlisted env and process-group cleanup |

---

## 2. Package Layout & Strict Manifest (`braid-plugin.json`)

A plugin package is a directory or archive whose root contains `braid-plugin.json`:

```text
my-plugin/
├── braid-plugin.json      # Required strict manifest at package root
├── README.md              # Optional marketplace detail documentation
├── assets/icon.png        # Optional icon (relative path, bounded size)
├── ui/panel.json          # Optional declarative/sandboxed-ui definition
├── bin/plugin-sidecar     # Required for execution = "sidecar" (relative executable or script)
└── roles/                 # Optional declarative role/workflow prompt assets
```

### 2.1 Manifest Schema (`braid-plugin.json`)

Installation and CLI validation parse `braid-plugin.json` in **strict mode** (unknown keys at any level are rejected so older hosts never silently ignore requirements).

```json
{
  "schema": "braid-plugin",
  "id": "collaboration",
  "publisher": "braid",
  "name": "Collaboration",
  "version": "1.0.0",
  "description": "Multi-agent thread collaboration with automatic lead feedback and orchestrator workflows.",
  "execution": "sidecar",
  "engines": {
    "braid": ">=0.9.0"
  },
  "main": "bin/collab-sidecar.mjs",
  "capabilities": [
    "thread:read",
    "thread:wakeup",
    "agent:spawn",
    "role:orchestrate",
    "worktree:manage",
    "approval:request",
    "storage:own",
    "settings:own",
    "mcp:register"
  ],
  "contributes": {
    "panels": [
      {
        "id": "collab-overview",
        "title": "Collaboration",
        "ui": "components",
        "entry": "ui/panel.json"
      }
    ],
    "settings": [
      {
        "key": "auto_feedback_to_lead",
        "title": "Auto-feedback results to lead session",
        "description": "Automatically return completed @agent / @role outputs to the main thread and wake the lead agent.",
        "type": "boolean",
        "default": true
      }
    ],
    "composerMentions": ["@agent", "@role:orchestrator", "@role:scout", "@role:implementer", "@role:reviewer"],
    "commands": [
      {
        "id": "collaboration.open_roles",
        "title": "Open Collaboration Roles"
      }
    ],
    "mcpServers": [
      {
        "name": "braid-collaboration",
        "transport": "host-bridge"
      }
    ],
    "roles": [
      {
        "roleId": "orchestrator",
        "displayName": "Orchestrator",
        "canDelegate": true,
        "maxChildDepth": 1
      }
    ]
  }
}
```

### 2.2 Mandatory Validation Rules

1. **Identity**: `id` and `publisher` must match `^[a-z0-9][a-z0-9-]{1,47}$`. Qualified plugin key is `<publisher>.<id>`.
2. **Schema**: `schema` must equal `"braid-plugin"`. Unknown fields are rejected.
3. **SemVer & Engine Compatibility**: `version` must be valid SemVer (`major.minor.patch`); `engines.braid` must match `>=<major>.<minor>.<patch>` and be satisfied by the running Braid host.
4. **Execution Escalation Guard**:
   - `main` is required for `sidecar` and forbidden for `data` / `declarative`.
   - `panels` require `sandboxed-ui` or `sidecar`.
   - Privileged capabilities (`agent:spawn`, `role:orchestrate`, `worktree:manage`, `thread:wakeup`, `approval:request`) require `sidecar` (or host-mediated `declarative` where explicitly allowed).
5. **Filesystem Safety**: No symlinks, no `..` traversal, no absolute paths, maximum 2,000 files and 50 MiB total uncompressed size per package.
6. **Closed Capability Enum**: Only host-declared capabilities are accepted:
   - `thread:read`, `thread:wakeup`, `agent:spawn`, `role:orchestrate`, `worktree:manage`, `approval:request`, `workspace:read`, `storage:own`, `settings:own`, `mcp:register`, `notifications:show`.

---

## 3. Marketplace Catalog Standard (`braid-catalog.json`)

Marketplaces are distributed as lightweight catalog files (local directory, bundled official catalog, or remote Git/JSON feed) with zero mandatory central server:

```json
{
  "schema": "braid-catalog",
  "name": "Braid Official Plugins",
  "owner": "braid",
  "plugins": [
    {
      "id": "braid.collaboration",
      "name": "Collaboration",
      "description": "Multi-agent thread collaboration with auto lead feedback and orchestrator delegation.",
      "categories": ["collaboration", "agents"],
      "official": true,
      "source": {
        "kind": "local-path",
        "path": "plugins/collaboration"
      },
      "releases": [
        {
          "version": "1.0.0",
          "contentHash": "<sha256>",
          "execution": "sidecar",
          "minimumBraid": "0.9.0",
          "changelog": "Initial standalone Collaboration plugin with auto-feedback and Orchestrator role."
        }
      ]
    }
  ]
}
```

---

## 4. Installation, Content Hashing, Updates & Rollback

All installed plugins live under `<data_dir>/plugins/` and their isolated runtime state under `<data_dir>/plugins-data/`:

```text
<data_dir>/plugins/
├── plugins.lock.json                # Authoritative lockfile (qualifiedKey, version, contentHash, consentFingerprint, enabled, source)
└── <publisher>.<id>/
    ├── current                      # Atomically written active contentHash pointer
    ├── <contentHash>/               # Immutable verified plugin tree
    ├── <previousContentHash>/       # Retained previous version for one-click rollback
    └── .install-provenance/
        └── <contentHash>.json       # Immutable provenance & consent snapshot

<data_dir>/plugins-data/
├── audit.log                        # Append-only structured plugin lifecycle & RPC audit trail
└── <publisher>.<id>/
    ├── settings.json                # Declarative plugin settings values
    └── storage.json                 # Scoped key-value storage (storage:own)
```

### 4.1 Deterministic Content Hash

`hash_plugin_tree(root)` sorts all relative file paths lexicographically (excluding `.git`), feeds domain prefix `"braid-plugin-tree\0"`, then for each file frames `<path_len>\0<utf8_path>\0<byte_len>\0<file_bytes>` into SHA-256 hex. Any byte mutation invalidates the hash.

### 4.2 Consent Fingerprint & Permission Growth

`consent_fingerprint` hashes the sorted `capabilities`, `execution` profile, `main` entrypoint presence, and `contentHash`. Updates that escalate `execution` or add new `capabilities` are flagged as `access_growth = true` and require explicit operator confirmation before activating.

### 4.3 Atomic Hot-Swap & Rollback

1. **Install / Update**: stage into `.staging-<nonce>`, validate strict manifest + engine + tree hash, rename atomically to `<contentHash>`, write provenance, update `current`, persist `plugins.lock.json`, retain at most one previous version directory, and trigger serialized `reconcile()`.
2. **Rollback**: verify retained previous directory's provenance and tree hash, flip `current` atomically back to previous hash, update lockfile, and trigger `reconcile()`.
3. **Uninstall**: deactivate immediately via `reconcile()`, remove `<data_dir>/plugins/<key>`, and preserve `<data_dir>/plugins-data/<key>` by default unless `purge_data = true` is explicitly passed.

---

## 5. Backend Host Architecture & Sidecar Protocol

### 5.1 Rust `PluginService` (Single Authoritative Host)

Implemented in L3 crate `crates/braid-plugins` and wired into `crates/braid-server`, `crates/braid-cli`, and `desktop-host`:

- Serialized `reconcile()` updates active contributions, stops removed/disabled/changed sidecars, starts enabled sidecars, refreshes host runtime gates, writes `audit.log`, and broadcasts `ServerEvent::PluginsChanged { revision, reason }` over `EventBus`.
- Every host HTTP API and RPC surface checks live plugin state (`installed && enabled`) without restarting the host process.

### 5.2 Language-Agnostic Sidecar Protocol (NDJSON over `stdio`)

Sidecar executables receive an allowlisted environment (`BRAID_PLUGIN_KEY`, `BRAID_PLUGIN_DATA_DIR`, `BRAID_PLUGIN_ROOT`, `PATH`) and exchange single-line JSON-RPC envelopes over `stdin`/`stdout`:

- Host -> Sidecar requests:
  - `activate` `{ plugin_key, version, settings, data_dir }` -> `{ ok: true, capabilities_ack: [...] }`
  - `panel.render` `{ panel_id, context }` -> `{ title, nodes: PluginUiTreeNode[] }`
  - `panel.action` `{ panel_id, action_id, payload, context }` -> `{ ok, message?, nodes? }`
  - `command.invoke` `{ command_id, payload }` -> `{ ok, result }`
  - `deactivate` `{}` -> `{ ok: true }` (2s graceful shutdown timeout before process-group termination)

### 5.3 Host HTTP Surface (`/api/plugins/*`)

- `GET /api/plugins` — Installed plugins, marketplace catalog entries, active capabilities, and current revision
- `POST /api/plugins/validate` — Validate a local plugin directory or archive and return itemized checks
- `POST /api/plugins/install` — Install from catalog entry or local directory/archive (hot-activates immediately)
- `POST /api/plugins/{key}/enable` / `disable` — Hot toggle without restart
- `POST /api/plugins/{key}/update` — Hot upgrade (enforces `approve_access_growth` when permissions expand)
- `POST /api/plugins/{key}/rollback` — Atomic hot rollback to retained previous version
- `DELETE /api/plugins/{key}?purge_data=false` — Hot uninstall
- `GET` / `PUT /api/plugins/{key}/settings` — Read/update declarative settings
- `POST /api/plugins/{key}/panels/{panel_id}/render` & `/action` — Render & interact with `sandboxed-ui` component trees
- `GET /api/plugins/audit` — Query recent audit log entries

### 5.4 CLI Authoring & Management (`braid plugin ...`)

- `braid plugin validate <path>` — Strict offline validation (exit 0 valid, non-zero with structured errors)
- `braid plugin list` — Show installed plugins and statuses
- `braid plugin install <path-or-id>` / `enable` / `disable` / `update` / `rollback` / `remove`

---

## 6. Frontend Integration, Strict CSP & Hot-Plug UI

1. **Navigation Entry**: `Plugins` sits directly below `New Thread` in the left sidebar, showing installed count and available-update indicator. Clicking switches the main workspace to `PluginMarketplacePage` (hiding the right drawer and restoring on exit).
2. **Real-Time Hot Plugging**: `@braid/client-runtime` listens to `ServerEvent::PluginsChanged` and re-fetches `/api/plugins`. React views derive active UI slots from the live store—enabling, disabling, updating, rolling back, or uninstalling a plugin immediately mounts or removes its UI slots without page reload or host restart.
3. **Strict CSP Compliance (`script-src 'self'`)**:
   - Plugins never inject arbitrary remote scripts or inline JS into the Braid workbench DOM.
   - `sandboxed-ui` panels emit declarative `PluginUiTreeNode` structures (`stack`, `row`, `card`, `text`, `badge`, `button`, `input`, `kv`, `callout`, `code`, `list`), which Braid's `PluginComponentsRenderer` renders with native Braid React components and OKLCH theme tokens.
4. **Standard Workbench Slots**:
   - `sidebar.plugins` (marketplace host page)
   - `composer.mentions` (`@agent` / `@role` menu items)
   - `timeline.items` (thread timeline extensions)
   - `workbench.tabs` (dynamic right-hand workbench tabs, both specialized and generic `plugin_panel` tabs)
   - `session.context` (session context panel sections)
   - `thread.actions` (thread header actions)
   - `settings.section` (declarative & plugin-contributed settings panels)

---

## 7. Reference Plugin: `braid.collaboration`

`plugins/collaboration/` is the flagship standalone plugin adhering to this standard:

1. **Hot-Pluggable Isolation**:
   - When `braid.collaboration` is installed and enabled: Composer `@agent`/`@role` mentions, Timeline collaboration cards, Session Context collaboration section, Workbench `collab`/`collab_diff` tabs, Settings `Collaboration` section, `collab_*` RPC commands, and `collab_*` MCP tools are all active.
   - When disabled or uninstalled: all UI slots, RPC endpoints, and MCP tools deactivate immediately without restarting Braid, while normal main-thread conversations continue uninterrupted.
2. **Automatic Lead Feedback (`@agent` / `@role` -> Main Session)**:
   - When a root-level collaboration run (`parent_run_id IS NULL`) finishes and `auto_feedback_to_lead` is enabled, the host automatically enqueues an idempotent `directed_wake` turn (`wake_key = collab-feedback:<run_id>`) into the parent thread (tail-queued if the lead session is busy, started immediately if idle) carrying the structured result summary so the lead agent automatically processes the outcome without manual handoff.
3. **Built-in `orchestrator` Role (Cross-Agent Workflow Coordinator)**:
   - Built-in role `orchestrator` (`can_delegate = true`, `max_child_depth = 1`) carries a multi-stage workflow prompt (similar to `ai-workflow /worker` and Antigravity Orchestrator) that decomposes goals and delegates across distinct agents/roles (`scout`, `implementer`, `reviewer`) within the same thread, waits for child results, and synthesizes the final response back to the main session.
   - Host-enforced delegation guardrails restrict `orchestrator` to its own child subtree (`parent_run_id`), prevent leaf recursion (`depth >= max_child_depth`), inherit permission caps fail-closed, and never expose host admin tokens.
