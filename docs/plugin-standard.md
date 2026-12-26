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
| `sandboxed-ui` | Interactive UI rendered only through host-drawn declarative component trees (`components`). No plugin HTML/JS injection and no filesystem or direct network access. | Rendered by React host component renderer (strict CSP `script-src 'self'`) |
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

Installation and CLI validation parse `braid-plugin.json` in **strict mode** (unknown keys at any level are rejected so older hosts never silently ignore requirements). Manifest keys are recommended in `camelCase` (`composerMentions`, `mcpServers`, `settingsSections`, …); historical `snake_case` spellings remain accepted as parse aliases for compatibility, while protocol wire structures use `snake_case` (`composer_mentions`, `settings_sections`, …).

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
        "title": "Open Collaboration Roles",
        "description": "Open the Collaboration settings section at thread scope.",
        "icon": "users",
        "surfaces": ["palette", "thread_actions", "session_context"],
        "action": {
          "kind": "open_settings_section",
          "sectionId": "collaboration",
          "scope": "thread"
        }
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

> The manifest above illustrates the full command contribution shape. The bundled `braid.collaboration` package in this phase still declares `collaboration.open_roles` without a declarative `action` or `settingsSections` and serves it through its sidecar `command.invoke` handler; Phase 4 migrates it to the declarative form.

### 2.2 Mandatory Validation Rules

1. **Identity**: `id` and `publisher` must match `^[a-z0-9][a-z0-9-]{1,47}$`. Qualified plugin key is `<publisher>.<id>`.
2. **Schema**: `schema` must equal `"braid-plugin"`. Unknown fields are rejected.
3. **SemVer & Engine Compatibility**: `version` must be valid SemVer (`major.minor.patch`); `engines.braid` must match `>=<major>.<minor>.<patch>` and be satisfied by the running Braid host.
4. **Execution Escalation Guard**:
   - `main` is required for `sidecar` and forbidden for `data`, `declarative` and `sandboxed-ui`.
   - `panels` require `sandboxed-ui` or `sidecar`.
   - `panels[].ui` only accepts `"components"` (native declarative component tree); the legacy `"html"` value is explicitly rejected by strict validation, so plugins never inject HTML or JS and the workbench CSP stays `script-src 'self'`.
   - Privileged capabilities (`agent:spawn`, `role:orchestrate`, `worktree:manage`, `thread:wakeup`, `approval:request`) require `sidecar` (or host-mediated `declarative` where explicitly allowed).
5. **Filesystem Safety**: No symlinks, no `..` traversal, no absolute paths, maximum 2,000 files and 50 MiB total uncompressed size per package.
6. **Closed Capability Enum**: Only host-declared capabilities are accepted:
   - `thread:read`, `thread:wakeup`, `agent:spawn`, `role:orchestrate`, `worktree:manage`, `approval:request`, `workspace:read`, `storage:own`, `settings:own`, `mcp:register`, `notifications:show`, `providers:read`.
7. **Command Contributions**: each `contributes.commands` entry requires a unique non-empty `id` and `title`, an optional `icon` from the same 24-token controlled whitelist as settings sections, an optional `surfaces` subset of `["palette", "thread_actions", "session_context"]`, and an optional declarative `action` whose `sectionId`/`panelId` reference a settings section or panel declared by the same plugin. Unknown icons, unknown surfaces, and foreign references are rejected (see 2.3).
8. **Consent Fingerprint & Access Growth**: `consent_fingerprint` hashes the sorted declared capabilities, `execution` profile, `main` presence, and `contentHash` (5.2). An upgrade or reinstall that adds any capability — including `providers:read` or any other capability that gates new `host.*` bridge access in 6.2 — or escalates `execution` is flagged as `access_growth` and rejected with HTTP `409` (`access_growth`) until the operator explicitly approves (`approve_access_growth: true`). Adding `settingsSections`, form fields/enhancements, or other non-capability manifest changes does not trigger `access_growth`.

### 2.3 Commands Manifest (`contributes.commands`)

`contributes.commands` exposes host-surfaced actions without plugin UI code. Entries are strict-parsed (unknown fields rejected) and contribute to one or more host surfaces.

| Field | Type | Required | Constraints and semantics |
| --- | --- | --- | --- |
| `id` | `string` | Yes | Unique per plugin, non-empty, stable semantic identifier (for example `collaboration.open_roles`). |
| `title` | `string` | Yes | Non-empty label shown on the host command surfaces. |
| `description` | `string` | No | Optional helper text shown beside the title. |
| `icon` | `string` | No | One of the controlled 24-token icon whitelist in 3.1; URLs, SVG markup, and file paths are rejected. |
| `surfaces` | `enum[]` | No | Subset of `["palette", "thread_actions", "session_context"]`; defaults to empty. Duplicate surfaces are rejected. |
| `action` | `object` | No | Declarative navigation intent: `{ kind: "open_settings_section" or "open_panel", sectionId / panelId, scope? }`. `sectionId` must reference a declared `contributes.settingsSections` entry of the same plugin, `panelId` must reference a declared `contributes.panels` entry of the same plugin, and `scope` is one of `global`, `project`, or `thread`. |

Manifest keys are `camelCase`; the `snake_case` spellings (`section_id`, `panel_id`, …) remain accepted as parse aliases. Validation rejects unknown icon tokens, unknown surface spellings, and `action` references to undeclared or foreign-plugin sections or panels.

Commands with a declarative `action` resolve entirely in the host: invoking the command returns a `PluginUiNavigation` directly without a sidecar round-trip. A command without an `action` on a `sidecar` plugin forwards to its `command.invoke` handler; a command without an `action` on any other execution profile fails invocation with `invalid_state`.

```json
{
  "contributes": {
    "settingsSections": [
      { "id": "general", "title": "General", "mode": "form" }
    ],
    "commands": [
      {
        "id": "example.open_settings",
        "title": "Open Example Settings",
        "description": "Open the Example settings section at thread scope.",
        "icon": "users",
        "surfaces": ["palette", "thread_actions", "session_context"],
        "action": {
          "kind": "open_settings_section",
          "sectionId": "general",
          "scope": "thread"
        }
      }
    ]
  }
}
```

---

## 3. Plugin Settings & Native UI DSL

### 3.1 Settings Sections (`contributes.settingsSections`)

A plugin that declares only `contributes.settings` needs no manifest change: the host automatically publishes a default settings entry in the Settings `Plugins` group, titled with `plugin.name`, using the `blocks` icon and rendering the declarative form (`mode: "form"`). Its category id is `plugin:<qualified_key>`.

`contributes.settingsSections` explicitly controls custom titles, descriptions, icons, ordering, nested submenus, scopes and panel rendering. The manifest key is `settingsSections` (camelCase); the protocol wire equivalent is `settings_sections` (snake_case).

```json
{
  "contributes": {
    "panels": [
      {
        "id": "collab-settings",
        "title": "Collaboration",
        "ui": "components",
        "entry": "ui/panel.json"
      }
    ],
    "settings": [
      {
        "key": "auto_feedback_to_lead",
        "title": "Auto-feedback results to lead session",
        "type": "boolean",
        "default": true
      }
    ],
    "settingsSections": [
      {
        "id": "collaboration",
        "title": "Collaboration",
        "description": "Manage agent roles, model overrides, and thread orchestration policies.",
        "icon": "users",
        "order": 10,
        "mode": "panel",
        "panelId": "collab-settings",
        "scopes": ["global", "project", "thread"],
        "keywords": ["roles", "orchestrator", "agents", "policy", "review"]
      }
    ]
  }
}
```

| Field | Type | Required | Constraints and semantics |
| --- | --- | --- | --- |
| `id` | `string` | Yes | Matches `^[a-z0-9][a-z0-9-]{1,47}$` and is unique per plugin. Full Settings category id is `plugin:<qualified_key>:<section_id>`; the implicit default entry is `plugin:<qualified_key>`. |
| `title` | `string` | Yes | Non-empty, length `1..=48`. |
| `description` | `string` | No | Length up to `200`, shown under the section title. |
| `icon` | `string` | No | One of the controlled icon tokens below; defaults to `blocks`. URLs, SVG markup, and file paths are forbidden. |
| `order` | `integer` | No | `0..=1000`, default `500`. Siblings sort deterministically by `(order ASC, official DESC, qualified_key ASC, id ASC)`. |
| `parentId` | `string` | No | References another section of the same plugin. At most 2 levels total (a parent plus children); cycles and deeper nesting are rejected. |
| `mode` | `enum` | Yes | `"form"` (declarative settings form), `"panel"` (native component-tree panel), or `"hybrid"` (declarative form above a native component-tree panel). |
| `panelId` | `string` | Conditionally | Required for `"panel"` and `"hybrid"`; must reference a panel declared in the same plugin's `contributes.panels` with `ui: "components"`. Forbidden for `"form"`. |
| `settingKeys` | `string[]` | No | Only for `"form"` or `"hybrid"` (forbidden for `"panel"`); each key must reference a setting declared in `contributes.settings`. Omit to show all plugin settings. |
| `scopes` | `enum[]` | No | Subset of `["global", "project", "thread"]`, default `["global"]`. With multiple scopes the host renders a native scope switcher and passes the selected scope in the panel context. |
| `keywords` | `string[]` | No | At most 16 entries, each up to 32 characters, used by Settings search. |

Supported icon tokens (rendered through a fixed `lucide-react` whitelist): `blocks`, `users`, `sparkles`, `notebook`, `wrench`, `terminal`, `bot`, `git-branch`, `database`, `globe`, `shield`, `bell`, `code`, `file-text`, `folder`, `layers`, `layout-grid`, `message-square`, `search`, `sliders`, `zap`, `cpu`, `key`, `workflow`.

### 3.2 Declarative Settings Form Enhancements (`contributes.settings`)

Existing `contributes.settings` fields (`key`, `title`, `description`, `type`, `default`, `enum`) are unchanged. All new fields are optional and additive:

| Field | Type | Semantics |
| --- | --- | --- |
| `control` | `enum` | Optional render hint: `"text"`, `"textarea"`, `"password"`, `"number"`, `"select"`, `"switch"`, or `"checkbox"`. Defaults by inferring from `type`. |
| `placeholder` | `string` | Input placeholder, up to 120 characters. |
| `min` / `max` / `step` | `number` | Finite numeric bounds with `min <= max` and `step > 0`. Manifest validation checks all three; settings updates enforce `min`/`max` server-side, and the frontend passes them to the number input. |
| `group` | `string` | Logical grouping title within one settings page. |
| `dependsOn` | `{ key, equals }` | Conditional visibility: `key` must reference another setting declared by the same plugin, and dependency cycles are rejected. The setting is shown only while the referenced value equals `equals`. |
| `secret` | `boolean` | When `true`, the input is masked and secret values are excluded from audit logs. |

Enum validation rules: `enum` is only valid for `string` settings, and when a `default` is present it must belong to the declared `enum` values.

Declaring settings sections or form enhancements adds no capability and does not raise `execution`; only new capabilities or a higher execution profile trigger `access_growth` and explicit operator confirmation (see Consent Fingerprint & Permission Growth).

### 3.3 Settings Navigation & Marketplace Behavior

- The Settings left navigation shows a `System` group and a `Plugins` group. `Plugins` appears only when at least one enabled plugin exposes a settings page.
- Plugin entries use the whitelisted icon tokens and support up to 2-level submenus via `parentId`.
- Entries follow live plugin state: enabling, installing, disabling, or uninstalling a plugin immediately adds or removes its Settings entry.
- Sections render according to `mode`: `form` renders the declarative form, `panel` renders the panel's native component tree through `panel.render`, and `hybrid` renders the form above the panel.
- In the Marketplace, an enabled plugin with a settings page shows `Configure`, which opens Settings at that plugin's primary section.
- In this phase the bundled `braid.collaboration` plugin keeps its native `System` category; its Marketplace `Configure` action opens that existing Collaboration page, while other enabled plugins appear under `Plugins`.

Validation of the manifest and settings fields runs through `braid plugin validate <path>` and the fast verification gate (`pnpm verify:fast`).

### 3.4 Native UI Component Tree (`PluginUiTreeNode`)

`sandboxed-ui` panels and sidecar panels return declarative `PluginUiTreeNode` trees from `panel.render`; `panel.action` may return a refreshed tree. Every primitive maps to a native Braid React component over OKLCH theme tokens, so plugins never inject HTML, scripts, or remote assets (strict CSP `script-src 'self'`).

Wire structures remain `snake_case` and additive: optional fields use `#[serde(default)]`, and unknown `kind` values degrade safely (an unknown primitive renders as a neutral container when children are present, or its text when present, without failing the panel).

| Category | Primitive | Fields and semantics |
| --- | --- | --- |
| Layout | `stack` | Vertical flow container; `children`. |
| Layout | `row` | Horizontal flow container (wraps); `children`. |
| Layout | `card` | Bordered card; optional `label`; `children`. |
| Layout | `section` | Titled section; `label`, `description?`, `collapsible?`, `collapsed?`, `children`. |
| Layout | `tabs` | Tab container; `value` (selected option), `options` (`{ value, label, description? }[]`), `on_change_action_id?`; `children`. |
| Layout | `grid` | Grid container; `columns` clamped to `1..=4`; `children`. |
| Layout | `divider` | Horizontal separator; no content. |
| Display | `text` | Plain text; `text` (falls back to `label`/`value`). |
| Display | `badge` | Compact status badge; `label`/`text`, `tone` (`neutral`, `success`, `warning`, `danger`/`error`, `info`/`accent`). |
| Display | `kv` | Key/value row; `label`, `value` (or `text`). |
| Display | `callout` | Tinted note; `tone`, `label?`, `text`/`value`, `children`. |
| Display | `code` | Monospace block; `text` (or `value`/`label`). |
| Display | `list` | Bulleted list; `children` items (or one `text` item). |
| Display | `table` | Data table; `table_columns: { key, label }[]`, `table_rows: { cells: string[], action_id? }[]`; a row `action_id` fires as a row action. |
| Display | `empty_state` | Empty placeholder; `icon?` (whitelisted token), `label?`, `text?`, `children` action buttons. |
| Forms | `input` | Single-line field; `input_type` (`text`, `number`, `password`, `search`), `value`, `placeholder?`, `min?`/`max?`/`step?`, `suggestions?`, `disabled?`, `required?`, `error?`, `on_change_action_id?`. |
| Forms | `textarea` | Multi-line field; `rows?`, `monospace?`, `placeholder?`, `value`, `disabled?`, `error?`, `on_change_action_id?`. |
| Forms | `select` | Option picker; `options: { value, label, description? }[]`, `value`, `allow_custom?`, `custom_placeholder?`, `on_change_action_id?`, `disabled?`, `error?`. |
| Forms | `switch` / `checkbox` | Boolean toggle; `checked`, `label`, `description?`, `on_change_action_id?`, `disabled?`. |
| Interaction | `button` | Action button; `label`, `action_id`, `icon?` (whitelisted 24-token token), `tone?`, `disabled?`, `confirm?` (`PluginUiConfirmSpec` native second confirmation). |

`PluginUiConfirmSpec` fields are `title?`, `message?`, `confirm_label?`, and `cancel_label?`. A button with `confirm` renders a native confirmation modal before firing `panel.action`.

### 3.5 Field Linkage & Action Protocol

Form controls (`input`, `textarea`, `select`, `switch`/`checkbox`, `tabs`) may declare `on_change_action_id`. Changing a linked control fires `panel.action` with payload:

```json
{ "field_id": "<control id>", "value": "<current value>", "form_values": { "<field_id>": "<value>" } }
```

`field_id` is the control node's `id` (or the host-generated field key when `id` is absent), `value` is the current control value, and `form_values` maps every current field in the rendered form to its value. Text-entry controls (`input`, `textarea`) debounce change dispatch by 250 ms; discrete controls dispatch immediately. No plugin JavaScript is executed in the workbench—every form change, button click, and confirmation is a host-mediated HTTP call to the plugin.

`button` nodes fire `panel.action` with their `action_id` and the current `form_values` as payload after optional `confirm` approval.

### 3.6 Native Response Extensions

`PluginPanelActionResponse` and `PluginCommandInvokeResponse` share optional host-rendered feedback fields alongside `ok`, `message?`, `nodes?`, and `result?`:

| Field | Type | Semantics |
| --- | --- | --- |
| `dialog` | `PluginUiDialog` (optional) | Native modal dialog `{ id, title, description?, size?, nodes }`. Its `nodes` reuse the same component renderer and sanitization limits as panels. |
| `close_dialog` | `boolean` | When `true`, closes the currently open native plugin dialog (defaults to `false`). |
| `toast` | `PluginUiToast` (optional) | Lightweight toast `{ tone, message }`. |
| `navigation` | `PluginUiNavigation` (optional) | Controlled navigation `{ kind, section_id?, panel_id?, scope? }` where `kind` is `open_settings_section` or `open_panel`. |

Dialog nodes join the host Escape stack, so Escape closes the topmost native dialog before the underlying panel or workbench. Navigation is whitelist-only: `open_settings_section` must name a declared settings section of the same plugin, `open_panel` must name a declared panel of the same plugin, and `scope` is one of `global`, `project`, or `thread`. External URLs, arbitrary routes, and other plugins' pages are rejected.

### 3.7 Server-Side Sanitization Limits (`sanitize_ui_tree`)

Before any tree reaches the workbench, server-side `sanitize_ui_tree` enforces volume and security bounds on every response returned to the host frontend. Validation applies to `panel.render`, `panel.action` (including `dialog.nodes`), and command invoke responses (including dialog nodes and navigation targets).

| Limit | Bound | Applies to |
| --- | --- | --- |
| Maximum depth | `32` in server validation (`64` renderer hard fallback) | Node nesting in render, action, and dialog trees. |
| Maximum nodes | `500` | Per render response, per action response, and per dialog. |
| Maximum text/value size | `64 KiB` per field | Each node `text` and `value` string. |
| Maximum selector options | `200` | `options` per `select` or `tabs` node. |
| Action identifier format | `^[a-z0-9][a-z0-9._:-]{1,63}$` | Every `action_id`, `on_change_action_id`, and table row `action_id`. |
| Navigation target | Same-plugin declared section or panel | `PluginUiNavigation` in action and command responses must target only declared `settingsSections` or `panels` of the same plugin. |

Responses outside these limits are rejected with a validation error before the tree reaches the renderer; the frontend depth fallback (`64`) independently stops rendering beyond the server cap.

---

## 4. Marketplace Catalog Standard (`braid-catalog.json`)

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

## 5. Installation, Content Hashing, Updates & Rollback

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
    └── kv/<key>.json                # Isolated key-value storage files (storage:own), see 6.2
```

### 5.1 Deterministic Content Hash

`hash_plugin_tree(root)` sorts all relative file paths lexicographically (excluding `.git`), feeds domain prefix `"braid-plugin-tree\0"`, then for each file frames `<path_len>\0<utf8_path>\0<byte_len>\0<file_bytes>` into SHA-256 hex. Any byte mutation invalidates the hash.

### 5.2 Consent Fingerprint & Permission Growth

`consent_fingerprint` hashes the sorted `capabilities`, `execution` profile, `main` entrypoint presence, and `contentHash`. Updates or reinstalls that escalate `execution` or add new `capabilities` are flagged as `access_growth = true` and rejected with HTTP `409` (`PluginError::AccessGrowth`) until the operator explicitly confirms with `approve_access_growth: true`. Adding `providers:read` (or any capability that grants new `host.*` bridge access such as `settings:own`, `storage:own`, `workspace:read`, `role:orchestrate`, or `notifications:show`) is an access growth. Adding `settingsSections`, form fields/enhancements (`control`, `min`/`max`, `dependsOn`, `secret`, …), or other non-capability manifest changes is not an access growth and activates without extra confirmation.

### 5.3 Atomic Hot-Swap & Rollback

1. **Install / Update**: stage into `.staging-<nonce>`, validate strict manifest + engine + tree hash, rename atomically to `<contentHash>`, write provenance, update `current`, persist `plugins.lock.json`, retain at most one previous version directory, and trigger serialized `reconcile()`.
2. **Rollback**: verify retained previous directory's provenance and tree hash, flip `current` atomically back to previous hash, update lockfile, and trigger `reconcile()`.
3. **Uninstall**: deactivate immediately via `reconcile()`, remove `<data_dir>/plugins/<key>`, and preserve `<data_dir>/plugins-data/<key>` by default unless `purge_data = true` is explicitly passed.

---

## 6. Backend Host Architecture & Sidecar Protocol

### 6.1 Rust `PluginService` (Single Authoritative Host)

Implemented in L3 crate `crates/braid-plugins` and wired into `crates/braid-server`, `crates/braid-cli`, and `desktop-host`:

- Serialized `reconcile()` runs behind one lifecycle lock, updates active contributions, stops removed/disabled/changed sidecars, starts enabled sidecars, refreshes host runtime gates, writes `audit.log`, and broadcasts `ServerEvent::PluginsChanged { revision, reason }` through the change listener. Reasons include lifecycle transitions (`install`, `enable`, `disable`, `update`, `rollback`, `uninstall`, `settings`, `bootstrap`) and sidecar/bridge events (`sidecar_restart`, `sidecar_error`, `settings.updated`, `plugin_invalidate`).
- Locking is fine-grained: the global service state lock is taken only briefly to snapshot/replace runtime handles; sidecar IO, callbacks and deactivation run outside the lock. Each sidecar owns a stdout reader task, a bounded stdin writer task, a pending-request map, and a termination monitor that drives automatic restart decisions (6.2).
- `SidecarHostHandler` is the per-runtime callback handler: it enforces the sidecar's granted capability set and dispatches `host.*` calls through the configured `HostBridge` (`PluginServiceConfig::with_host_bridge`). The default `UnavailableHostBridge` fails closed for every host call; the real server/CLI/desktop entry points install `AssemblyHostBridge`, whose provider and runtime slots are late-bound immediately after spawn.
- Every host HTTP API and RPC surface checks live plugin state (`installed && enabled`) without restarting the host process.

### 6.2 Language-Agnostic Sidecar Protocol (Full-Duplex Multiplexed NDJSON over `stdio`)

Sidecar executables receive an allowlisted environment (`BRAID_PLUGIN_KEY`, `BRAID_PLUGIN_DATA_DIR`, `BRAID_PLUGIN_ROOT`, `PATH`) and exchange single-line JSON-RPC 2.0 envelopes over `stdin`/`stdout`. The transport is full-duplex and multiplexed: host requests, sidecar callbacks, and notifications flow in both directions at once, while legacy one-way sidecars that only answer host requests remain compatible.

**Transport and multiplexing**

- One background task reads bounded NDJSON frames from stdout, one task drains a bounded stdin writer queue (64 frames), and one task observes process exit. A pending map matches requests to responses by canonical JSON id.
- Host -> sidecar request ids use the `"h-<u64>"` namespace; sidecar -> host callback request ids use `"s-<u64>"`. Legacy numeric or arbitrary string ids are accepted and echoed exactly in the corresponding response, so older peers interoperate and out-of-order responses are matched correctly.
- A sidecar may issue its own JSON-RPC requests (host callbacks) and notifications while host requests are in flight. Unknown methods return JSON-RPC error `-32601` `method_not_found`.
- Host -> Sidecar requests:
  - `activate` `{ plugin_key, version, settings, data_dir }` -> `{ ok: true, capabilities_ack: [...] }`
  - `panel.render` `{ panel_id, context }` -> `{ title, nodes: PluginUiTreeNode[] }`
  - `panel.action` `{ panel_id, action_id, payload, context }` -> `{ ok, message?, nodes?, dialog?, close_dialog?, toast?, navigation? }`
  - `command.invoke` `{ command_id, payload, project_id?, thread_id?, scope? }` -> `{ ok, result?, message?, dialog?, close_dialog?, toast?, navigation? }`
  - `deactivate` `{}` -> `{ ok: true }` (2s graceful shutdown timeout before process-group termination)
- Host -> Sidecar notifications: `settings.updated` `{ values }`, sent incrementally when `host.settings.set` succeeds from the current sidecar.
- Sidecar -> Host requests are the `host.*` methods in the table below; sidecar -> host notifications are accepted and ignored unless a future standard defines them.

The `context` on `panel.render` and `panel.action` can include `surface` (for example `"settings_section"` when rendered inside a settings section) and `scope` (`"global"`, `"project"`, or `"thread"`) alongside `thread_id` and `project_id`. Settings sections in `panel` or `hybrid` mode pass the currently selected scope in this context.

`panel.action` payload carries `{ field_id, value, form_values }` when triggered by an `on_change_action_id` linkage (3.5). Both `panel.action` and `command.invoke` responses may include the native response extensions in 3.6 (`dialog`, `close_dialog`, `toast`, `navigation`), and all returned trees, dialog nodes, and navigation intents are subject to the server-side sanitization limits in 3.7.

**Limits, timeouts and locking**

- The maximum size of one NDJSON frame is **1 MiB (`1048576` bytes)** in either direction (`MAX_FRAME_BYTES`). The reader accumulates with bounded buffering (`read_frame`) and never buffers past the cap. An oversized inbound frame immediately terminates the process/connection, marks the runtime `error` with a message containing `frame exceeds the limit`, writes audit `sidecar_error`, emits `PluginsChanged` reason `sidecar_error`, and is **not** auto-restarted. An oversized outbound frame is rejected before writing (`response_too_large`).
- At most **16 concurrent Host -> Sidecar requests** (`MAX_INFLIGHT_HOST_REQUESTS`) and **16 concurrent Sidecar -> Host callbacks** (`MAX_INFLIGHT_CALLBACKS`; excess callbacks receive JSON-RPC error `-32000` `too_many_callbacks`).
- Default request timeout is **10 s** (`DEFAULT_SIDECAR_TIMEOUT`); `deactivate` gets a 2 s grace window (`DEACTIVATE_GRACE`); each sidecar-to-host callback times out after **5 s** (`CALLBACK_TIMEOUT`, error `callback_timeout`). Pending requests fail with a `sidecar` error when the transport closes.
- Fine-grained locking: the global service state lock is held only briefly to clone/snapshot runtime handles or mutate the runtime map; all sidecar IO, callback dispatch and deactivation happen outside that lock. A sidecar callback into `host.settings.set` can therefore never deadlock against the host action that is awaiting it.

**Automatic restart and backoff**

- An unexpected exit (or transport read/write failure) of an active sidecar is restartable. The termination monitor owns recovery and restarts it after backoff **500 ms -> 2 s -> 5 s**, allowing at most **3 automatic restarts within a 60 s rolling window**.
- Each successful restart writes audit `restart` (`ok`) and emits `PluginsChanged` reason `sidecar_restart`.
- Exceeding the 3-in-60 s limit marks the plugin `status = error` with an error message containing `exited unexpectedly` and `automatic restart limit reached`, keeps `active = false`, writes audit `sidecar_error`, emits `PluginsChanged` reason `sidecar_error`, and stops restarting (no infinite restart storm).
- Fatal protocol violations (oversized frame, activation/ack failure) are not restartable and go directly to `error` with `sidecar_error`.
- Manual `enable`/`disable` (and successful `update`/`rollback`/`uninstall`) clears the stored error and restart history for that plugin.
- If a request fails while the process is already gone, the termination monitor owns recovery; if the process is still running, the service deactivates that runtime and records the error.

**Activation and capability runtime enforcement**

- `activate` returns `capabilities_ack`. Every ack entry must be a known token of the closed capability enum and must be declared in the manifest `capabilities`. An unknown or undeclared ack entry rejects activation: the plugin becomes `error` with `sidecar_error` audit and never runs.
- `capabilities_ack` is the actual runtime grant (a subset of manifest capabilities, never larger). Every `host.*` method is checked against the granted set at call time. A missing capability returns JSON-RPC error **`-32003`** with message **`capability_denied`** and `data: { method, capability }`, and writes a `host_bridge` audit entry with outcome `denied` (detail names method and capability).
- Host methods not in the table below return JSON-RPC error `-32601` `method_not_found` and audit outcome `error`.

**Anti-reentrancy (`host.settings.set`)**

Calling `host.settings.set` from the current sidecar validates the declared keys/types/bounds/enums, persists `<data_dir>/plugins-data/<key>/settings.json`, masks secret keys/values in audit, updates the live runtime settings snapshot in place, sends an incremental `settings.updated` JSON-RPC notification to the sidecar, bumps the revision, and emits `PluginsChanged` reason `settings.updated`. It never kills, restarts, or reconciles its own sidecar synchronously, so the call completes without deadlock and the sidecar PID is preserved.

**Host bridge method table**

| Method | Required capability | Params (JSON) | Result (JSON) | Boundary |
| --- | --- | --- | --- | --- |
| `host.settings.get` | `settings:own` | `{}` | `{ plugin_key, values }` | Declared settings effective values (defaults + overrides) for the current plugin. |
| `host.settings.set` | `settings:own` | `{ values: { <key>: <value> } }` | `{ plugin_key, values }` | Declared settings only, server-validated; persists overrides, masks secrets in audit, sends incremental `settings.updated`, no self-restart. |
| `host.storage.get` | `storage:own` | `{ key }` | `{ key, found, value }` | Isolated KV under `<data_dir>/plugins-data/<key>/kv`; safe key grammar `[A-Za-z0-9._-]{1,128}`, never `.`/`..`, no traversal or symlinks. |
| `host.storage.set` | `storage:own` | `{ key, value }` | `{ key, stored, bytes }` | Max **1 MiB** serialized value (`MAX_KV_VALUE_BYTES`), max **16 MiB** total per plugin (`MAX_KV_TOTAL_BYTES`); replacing an existing key does not double-count. |
| `host.storage.delete` | `storage:own` | `{ key }` | `{ key, deleted }` | Missing key returns `deleted: false`. |
| `host.storage.list` | `storage:own` | `{}` | `{ keys, used_bytes, quota_bytes }` | Sorted keys, current usage and the 16 MiB quota. |
| `host.notifications.show` | `notifications:show` | `{ title, body }` | `{ delivered, degraded, reason? }` | Rolling limit **10 calls/min**; the 11th within 60 s returns JSON-RPC error `-32000` `rate_limited` and audit outcome `rate_limited`. No host sink -> `{ delivered: false, degraded: true, reason: "no_notification_bridge" }`. |
| `host.providers.list` | `providers:read` | `{}` | `{ providers: [{ provider_id, display_name, version, health, models: [{ model_id, display_name, reasoning_efforts, default_reasoning_effort }] }] }` | Provider summaries from the host registry. **Never** exposes API keys, tokens or credentials. |
| `host.workspace.read_info` | `workspace:read` | `{ project_id?, thread_id? }` (at least one string) | `{ project_id, project_name, default_branch, thread_id, thread_title, workspace_id, branch, working_directory }` | Read-only project/thread/workspace context; no credentials. Mismatched project/thread -> `-32602`; missing target -> `-32004` not found. |
| `host.collab.roles.list` | `role:orchestrate` | `{ project_id?, thread_id? }` | `{ roles: CollabRoleProfile[] }` | Effective builtin/custom roles resolved by the single authoritative host runtime. |
| `host.collab.roles.upsert` | `role:orchestrate` | `{ input: CollabRoleUpsertInput }` | `{ role: CollabRoleProfile }` | Persists one scoped override through the host runtime. |
| `host.collab.roles.reset` | `role:orchestrate` | `{ scope_kind, scope_id?, role_id? }` | `{ roles: CollabRoleProfile[] }` | Resets scoped override(s) back to builtin defaults. |
| `host.collab.roles.delete` | `role:orchestrate` | `{ scope_kind, scope_id?, role_id }` | `{ role_id, deleted, deleted_count }` | Custom roles only; builtins are rejected. |
| `host.collab.roles.preview_prompt` | `role:orchestrate` | `{ project_id?, thread_id?, role_id, system_prompt_override?, permission_policy_override? }` | `{ role_id, prompt_source, effective_role_prompt, host_guardrails, composed_prompt }` | Returns the immutable host guardrail block and composed prompt for the role. |
| `host.collab.policy.get` | `role:orchestrate` | `{ thread_id }` | `{ thread_id, policy }` | Reads `proj_threads.collab_policy_json`, defaulting when unset. |
| `host.collab.policy.update` | `role:orchestrate` | `{ thread_id, max_concurrency?, auto_merge_if_clean?, review_rounds_limit?, auto_feedback_to_lead? }` | `{ thread_id, policy }` | Host clamps `max_concurrency` to `1..=16` and `review_rounds_limit` to `1..=10` before persisting through the runtime command path. |
| `host.ui.invalidate` | (none) | `{}` | `{ invalidated: true }` | Current plugin only; emits `PluginsChanged` reason `plugin_invalidate`; no restart. |

**Audit trail**

Every `host.*` call is appended to `audit.log` with actor `sidecar`, action `host_bridge`, and outcome `ok`, `denied`, `error`, `degraded`, or `rate_limited`. Details record only safe metadata — method, storage key, byte counts, found/stored flags, delivery state and failure diagnostics. Secret setting keys/values and stored KV values are never written to audit details; settings writes use the masked form (`updated settings keys: <public>; updated N secret setting(s)`). Lifecycle and supervision events use their own actions (`activate`, `restart`, `sidecar_error`, `settings_update`, `panel_action`, …).

**Naming rule**

JSON-RPC methods, envelope fields, capability tokens, manifest keys, audit actions/outcomes and HTTP routes use clean semantic names without numeric version suffixes (`v1`/`v2`). Compatibility is governed exclusively by SemVer plugin `version`, `engines.braid`, additive wire fields, and exact JSON-RPC id echo — never version-suffixed names.

### 6.3 Host HTTP Surface (`/api/plugins/*`)

- `GET /api/plugins` — Installed plugins, marketplace catalog entries, active capabilities, and current revision
- `POST /api/plugins/validate` — Validate a local plugin directory or archive and return itemized checks
- `POST /api/plugins/install` — Install from catalog entry or local directory/archive (hot-activates immediately)
- `POST /api/plugins/{key}/enable` / `disable` — Hot toggle without restart
- `POST /api/plugins/{key}/update` — Hot upgrade (enforces `approve_access_growth` when permissions expand)
- `POST /api/plugins/{key}/rollback` — Atomic hot rollback to retained previous version
- `DELETE /api/plugins/{key}?purge_data=false` — Hot uninstall
- `GET` / `PUT /api/plugins/{key}/settings` — Read/update declarative settings
- `POST /api/plugins/{key}/panels/{panel_id}/render` & `/action` — Render & interact with `components` component trees for panels and settings sections; responses honor the native response extensions (3.6) and sanitization limits (3.7)
- `POST /api/plugins/{key}/commands/{command_id}` — Authenticated protected route invoking one contributed command. The request body is `PluginCommandInvokeRequest` (`payload?`, `project_id?`, `thread_id?`, `scope?`); the response is `PluginCommandInvokeResponse` (`ok`, `message?`, `result?`, `dialog?`, `close_dialog`, `toast?`, `navigation?`). Commands with a declarative manifest `action` return `navigation` directly without a sidecar round-trip; all other commands forward to `PluginService::invoke_command` / sidecar `command.invoke`.
- `GET /api/plugins/audit` — Query recent audit log entries

### 6.4 CLI Authoring & Management (`braid plugin ...`)

- `braid plugin validate <path>` — Strict offline validation (exit 0 valid, non-zero with structured errors)
- `braid plugin list` — Show installed plugins and statuses
- `braid plugin install <path-or-id>` / `enable` / `disable` / `update` / `rollback` / `remove`

---

## 7. Frontend Integration, Strict CSP & Hot-Plug UI

1. **Navigation Entry**: `Plugins` sits directly below `New Thread` in the left sidebar, showing installed count and available-update indicator. Clicking switches the main workspace to `PluginMarketplacePage` (hiding the right drawer and restoring on exit).
2. **Real-Time Hot Plugging**: `@braid/client-runtime` listens to `ServerEvent::PluginsChanged` and re-fetches `/api/plugins`. React views derive active UI slots from the live store—enabling, disabling, updating, rolling back, or uninstalling a plugin immediately mounts or removes its UI slots without page reload or host restart.
3. **Strict CSP Compliance (`script-src 'self'`)**:
   - Plugins never inject arbitrary remote scripts or inline JS into the Braid workbench DOM.
   - `sandboxed-ui` panels emit declarative `PluginUiTreeNode` structures covering the full primitive set in 3.4 (`stack`, `row`, `card`, `section`, `tabs`, `grid`, `divider`, `text`, `badge`, `kv`, `callout`, `code`, `list`, `table`, `empty_state`, `input`, `textarea`, `select`, `switch`, `checkbox`, `button`), which Braid's `PluginComponentsRenderer` renders with native Braid React components and OKLCH theme tokens. Unknown primitives degrade safely; `panels[].ui` only accepts `components`, and `ui: "html"` is rejected by strict validation.
4. **Standard Workbench Slots**:

| Slot | Source | Mount mechanism |
| --- | --- | --- |
| `settings.section` | `contributes.settingsSections`, or an implicit entry from `contributes.settings` | Settings dialog `Plugins` group; category id `plugin:<qualified_key>:<section_id>` (implicit `plugin:<qualified_key>`); renders `form`, `panel`, or `hybrid`, mounting `panel.render` with `surface: "settings_section"` and the selected scope. |
| `workbench.tabs` | `contributes.panels` | Dynamic right-hand workbench tabs; generic `plugin_panel` tabs mount `PluginPanelView` for one panel alongside specialized tabs. |
| `command.palette` | `contributes.commands` entries with `palette` in `surfaces` | Palette entries invoke `POST /api/plugins/{key}/commands/{command_id}` through the command route; declarative actions navigate directly. |
| `thread.actions` | `contributes.commands` entries with `thread_actions` in `surfaces` | Thread header actions; invocation sends `project_id` and `thread_id`. |
| `session.context` | `contributes.commands` entries with `session_context` in `surfaces` | Session context panel sections; invocation sends `project_id` and `thread_id`. |
| `composer.mentions` | `contributes.composerMentions` aggregated from enabled plugins | Merged into the composer `@` mention menu (`@agent`, `@role:*`, …). |
| `sidebar.plugins` | live plugin store | Left sidebar `Plugins` entry and `PluginMarketplacePage`. |
| `timeline.items` | active plugin contributions | Thread timeline extension items (for example Collaboration run cards). |

`App` dispatches controlled navigation responses: `open_settings_section` opens Settings at category `plugin:<qualified_key>:<section_id>`, forwarding `scope`, `projectId`, and `threadId` into the settings dialog context; `open_panel` opens a right-hand workbench `plugin_panel` tab. Navigation is whitelist-only and cannot target external URLs or another plugin's pages. The bundled `braid.collaboration` plugin keeps its hardcoded Settings, composer, thread-action, session-context, and workbench entries until the Phase 4 migration moves them onto generic slots.

---

## 8. Reference Plugin: `braid.collaboration`

`plugins/collaboration/` is the flagship standalone plugin adhering to this standard:

1. **Hot-Pluggable Isolation**:
   - When `braid.collaboration` is installed and enabled: Composer `@agent`/`@role` mentions, Timeline collaboration cards, Session Context collaboration section, Workbench `collab`/`collab_diff` tabs, Settings `Collaboration` section, `collab_*` RPC commands, and `collab_*` MCP tools are all active.
   - When disabled or uninstalled: all UI slots, RPC endpoints, and MCP tools deactivate immediately without restarting Braid, while normal main-thread conversations continue uninterrupted.
2. **Automatic Lead Feedback (`@agent` / `@role` -> Main Session)**:
   - When a root-level collaboration run (`parent_run_id IS NULL`) finishes and `auto_feedback_to_lead` is enabled, the host automatically enqueues an idempotent `directed_wake` turn (`wake_key = collab-feedback:<run_id>`) into the parent thread (tail-queued if the lead session is busy, started immediately if idle) carrying the structured result summary so the lead agent automatically processes the outcome without manual handoff.
3. **Built-in `orchestrator` Role (Cross-Agent Workflow Coordinator)**:
   - Built-in role `orchestrator` (`can_delegate = true`, `max_child_depth = 1`) carries a multi-stage workflow prompt (similar to `ai-workflow /worker` and Antigravity Orchestrator) that decomposes goals and delegates across distinct agents/roles (`scout`, `implementer`, `reviewer`) within the same thread, waits for child results, and synthesizes the final response back to the main session.
   - Host-enforced delegation guardrails restrict `orchestrator` to its own child subtree (`parent_run_id`), prevent leaf recursion (`depth >= max_child_depth`), inherit permission caps fail-closed, and never expose host admin tokens.
