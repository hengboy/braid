# Braid Plugin Standard

Braid provides a standalone, hot-pluggable plugin system with one authoritative Rust host runtime shared by both the desktop app and the headless `braid serve` web workbench. Every plugin—whether bundled, installed from a catalog, or loaded from a local development directory—must follow this standard to pass validation, install, activate, update, and run.

> Naming rule: standard identifiers, schemas, filenames, API routes, and protocol types use clean semantic names without numeric version suffixes. Compatibility is governed exclusively by SemVer plugin `version`, `engines.braid`, strict manifest validation, and additive wire compatibility.

---

## 1. Execution Profiles (Least Privilege)

Every plugin declares one `execution` profile representing the highest privilege tier it requires. The validator rejects contributions and capabilities that do not match the declared profile.

| Profile | Allows | Forbids / guarantees | Runtime Location |
| --- | --- | --- | --- |
| `data` | Static data packs (themes, icon sets, locales, prompt presets), `contributes.skills`, and other non-executable manifest contributions allowed by the validator. | `main`, `panels`, and privileged capabilities. No plugin code runs. | Read by the Rust host and projected to the workbench |
| `declarative` | Declarative settings and `settingsSections`, declarative commands, `composerMentions`, `contributes.skills`, Team Agent presets, and host-managed `mcpServers`. | `main`, `panels` (panels require `sandboxed-ui` or `sidecar`), and privileged capabilities. No custom process and no sidecar host bridge. | Evaluated directly by the Rust host |
| `sandboxed-ui` | Interactive UI rendered only through host-drawn declarative component trees (`panels[].ui = "components"` and static `ui/*.json` entry files), declarative settings and `settingsSections` (`form`, `panel`, `hybrid`), declarative commands, `composerMentions`, `contributes.skills`, Team Agents, and `mcpServers`. | `main`, privileged capabilities, plugin HTML/JS injection, and direct filesystem or network access. No sidecar process or host bridge exists. | Rendered by the React host component renderer under strict CSP `script-src 'self'` |
| `sidecar` | Everything above plus an independent child process that serves dynamic panels, commands, and settings panels, and can call the capability-gated `host.*` bridge. Requires `main`. | Nothing is implicitly granted: every host bridge method is authorized per call against the acknowledged capability subset. | Independent process managed by the Rust host with an allowlisted environment and process-group cleanup |

Enforcement details:

- **`main` entrypoint**: required **only** for `execution = "sidecar"`; forbidden for `data`, `declarative`, and `sandboxed-ui`. A sidecar `main` must be a safe package-relative regular file inside the package (no symlinks, no traversal) and either an executable file or a `.mjs`, `.js`, or `.sh` script. `.mjs`/`.js` entries run under `node`, `.sh` entries run under `sh`, and every other entry executes directly.
- **Panels**: `contributes.panels` require `sandboxed-ui` or `sidecar`. `panels[].ui` accepts only `"components"`; `"html"` is explicitly rejected by strict validation, so plugins never inject HTML or JS and the workbench CSP stays `script-src 'self'`.
- **Privileged capabilities**: `agent:spawn`, `agent:orchestrate`, `worktree:manage`, `thread:wakeup`, and `approval:request` require `execution = "sidecar"`. The validator enforces exactly this privileged set.
- **Non-privileged capabilities**: `thread:read`, `workspace:read`, `storage:own`, `settings:own`, `mcp:register`, `notifications:show`, and `providers:read` may be declared by other profiles where the validator permits. They are recorded for consent and `access_growth`, but the runtime capability gate only protects the sidecar `host.*` bridge: a non-sidecar plugin has no process and therefore no `host.*` surface to call.
- **Skills**: `contributes.skills` are declarative assets allowed in every execution profile (`data`, `declarative`, `sandboxed-ui`, and `sidecar`). They have no execution guard restriction, add no capability and start no process; they are validated only by the contribution rules in 2.2/2.5.

---

## 2. Package Layout & Strict Manifest (`braid-plugin.json`)

A plugin package is a directory or archive whose root contains `braid-plugin.json`:

```text
my-plugin/
├── braid-plugin.json      # Required strict manifest at package root
├── README.md              # Optional marketplace detail documentation (regular UTF-8 file, <= 64 KiB)
├── assets/icon.png        # Optional icon asset (relative path, bounded size)
├── ui/panel.json          # Panel entry file (required for every declared panel)
├── ui/settings.json       # Optional second panel entry (for example a settings panel)
├── bin/plugin-sidecar     # Required for execution = "sidecar" (executable or .mjs/.js/.sh)
└── agents/                # Optional declarative Team Agent preset assets
```

### 2.1 Manifest Schema (`braid-plugin.json`)

Installation, update, rollback, bootstrap, and CLI validation parse `braid-plugin.json` in **strict mode**: unknown keys at every level and unknown enum spellings are rejected so older hosts never silently ignore requirements. Manifest keys are recommended in `camelCase` (`composerMentions`, `mcpServers`, `settingsSections`, `parentId`, `panelId`, `settingKeys`, `sectionId`, `dependsOn`, `agentId`, `displayName`, `canDelegate`, `maxChildDepth`, `systemPrompt`, …); historical `snake_case` spellings remain accepted as parse aliases for compatibility. Protocol wire structures remain `snake_case` (`composer_mentions`, `settings_sections`, …) and additive, with unknown enum values degrading safely on the wire.

| Manifest key | Type | Required | Notes |
| --- | --- | --- | --- |
| `schema`, `id`, `publisher`, `name`, `version`, `execution` | `string` | Yes | Identity, SemVer, and profile rules in 2.2. |
| `description` | `string` | No | Marketplace summary. |
| `engines.braid` | `string` | Yes | `>=<major>.<minor>.<patch>` range satisfied by the running host. |
| `main` | `string` | Conditionally | Required for `sidecar`; forbidden for every other profile. |
| `capabilities` | `string[]` | No | Closed capability enum; privileged entries require `sidecar`. |
| `contributes` | `object` | No | Strict contributions object (defaults to empty). |
| `contributes.skills` | `object[]` | No | Strict `{ name, description }` skill declarations; allowed in every execution profile (2.5). |
| `contributes.agents` | `object[]` | No | Strict `{ agentId, displayName, canDelegate?, maxChildDepth?, systemPrompt? }` Team Agent contribution metadata. Built-in Team Agent prompts remain owned by host core and are never duplicated here. |

### 2.2 Mandatory Validation Rules

1. **Identity**: `id` and `publisher` must each match `^[a-z0-9][a-z0-9-]{1,47}$`. The qualified plugin key is `<publisher>.<id>` (for example `braid.agent-team`).
2. **Schema**: `schema` must equal `"braid-plugin"`. Unknown fields are rejected at every level.
3. **SemVer & Engine Compatibility**: `version` must be valid SemVer (`major.minor.patch`, three numeric components with no leading zeros); `engines.braid` must match `>=<major>.<minor>.<patch>` and be satisfied by the running Braid host. The host compares against its own package version (`CARGO_PKG_VERSION`, currently **`0.1.0`**), so a package declaring `"engines": { "braid": ">=0.1.0" }` validates against the current host.
4. **Execution Escalation Guards**:
   - `main` is required for `sidecar` and forbidden for `data`, `declarative`, and `sandboxed-ui`.
   - `panels` require `sandboxed-ui` or `sidecar`; each panel needs a non-empty unique plugin-local `id` (not a URL or path), a non-empty `title`, a `ui` value of `"components"`, and an `entry` file that exists as a safe regular file inside the package. Optional `panel.icon` is a bounded relative package file path, not an icon token.
   - `panels[].ui` only accepts `"components"`; the legacy `"html"` value is explicitly rejected by strict validation.
   - Privileged capabilities (`agent:spawn`, `agent:orchestrate`, `worktree:manage`, `thread:wakeup`, `approval:request`) require `sidecar`. Non-privileged capabilities are not restricted by the validator beyond the closed enum.
5. **Filesystem Safety**: package trees must contain no symlinks, no absolute paths, no `..` traversal, no backslashes, and only regular files/directories; maximum **2,000 files** and **50 MiB** total uncompressed size per package. Archive extraction accepts only regular files and directories and rejects traversal, absolute entries, and size abuse.
6. **Closed Capability Enum**: only these 12 host-declared tokens are accepted:
   - `thread:read`, `thread:wakeup`, `agent:spawn`, `agent:orchestrate`, `worktree:manage`, `approval:request`, `workspace:read`, `storage:own`, `settings:own`, `mcp:register`, `notifications:show`, `providers:read`.
7. **Settings Validation**: setting keys are non-empty and unique per plugin; titles are non-empty; `type` is one of `string`, `number`, `integer`, `boolean`; a `default` must match the declared type; `enum` is allowed only for `string` settings, entries are non-empty, and a present default must be an enum member; form enhancement fields follow 3.2 (`control` in the closed control enum, placeholder ≤ 120 characters, finite `min`/`max`/`step` with `min <= max` and `step > 0`, `dependsOn.key` references another declared setting without cycles, `group` and `secret` are free-form/masked hints).
8. **Settings Sections Validation**: validated by the field table and rules in 3.1.
9. **Command Contributions Validation**: each `contributes.commands` entry requires a unique non-empty `id` and `title`, an optional `icon` from the 24-token controlled whitelist, an optional `surfaces` subset of `["palette", "thread_actions", "session_context"]` without duplicates, and an optional declarative `action` whose `sectionId`/`panelId` reference a declared settings section or `components` panel of the same plugin. Unknown icons, unknown surfaces, unknown action kinds, and foreign references are rejected (see 2.3).
10. **Other Contributions**: panel `id` is unique and plugin-local; MCP server `name` and `transport` are non-empty; Team Agent `agentId`/`displayName` are non-empty and `maxChildDepth <= 8`; `composerMentions` entries are non-empty. Protocol v5 strict validation accepts only `agents` with `agentId`/`agent_id` and capability `agent:orchestrate`. `contributes.skills` allows at most 32 entries; every `name` must match `^/[a-z0-9][a-z0-9-]{1,47}$` and be unique per plugin; every `description` must be non-empty and at most 240 characters; skill objects are strict-parsed with `deny_unknown_fields`. Manifest validation reports these failures in the `contributions` check, and skills are accepted by every execution profile.
11. **Consent Fingerprint & Access Growth**: `consent_fingerprint` hashes the sorted declared capabilities, `execution` profile, `main` presence, and `contentHash` (5.1). An upgrade or reinstall that adds any capability—including `providers:read` or any other capability that gates new `host.*` bridge access in 6.2—or escalates `execution` is flagged as `access_growth` and rejected with HTTP `409` (`access_growth`) until the operator explicitly approves (`approve_access_growth: true`). Adding `settingsSections`, form fields/enhancements, or other non-capability manifest changes does not trigger `access_growth` (5.2).

### 2.3 Full Manifest Example: `braid.agent-team`

The bundled `braid.agent-team` package is a complete `sidecar` example using settings sections, two component-tree panels, a declarative command, composer mentions, MCP declaration, Team Agent metadata and skills. Built-in Team Agent prompts live once in host core, so the manifest declares only `agentId`, `displayName`, delegation metadata and capability-free prompt metadata when needed—never duplicated built-in prompts:

```json
{
  "schema": "braid-plugin",
  "id": "agent-team",
  "publisher": "braid",
  "name": "Agent Team",
  "version": "1.1.0",
  "description": "Multi-agent Agent Team workflows with automatic lead feedback and orchestrator agents.",
  "execution": "sidecar",
  "engines": {
    "braid": ">=0.1.0"
  },
  "main": "bin/agent-team-sidecar.mjs",
  "capabilities": [
    "thread:read",
    "thread:wakeup",
    "agent:spawn",
    "agent:orchestrate",
    "worktree:manage",
    "approval:request",
    "workspace:read",
    "providers:read",
    "storage:own",
    "settings:own",
    "mcp:register",
    "notifications:show"
  ],
  "contributes": {
    "panels": [
      {
        "id": "agent-team-overview",
        "title": "Agent Team",
        "ui": "components",
        "entry": "ui/panel.json"
      },
      {
        "id": "agent-team-settings",
        "title": "Agent Team",
        "ui": "components",
        "entry": "ui/settings.json"
      }
    ],
    "settingsSections": [
      {
        "id": "agent-team",
        "title": "Agent Team",
        "description": "Manage Team Agents, model overrides and collaboration policies.",
        "icon": "users",
        "order": 10,
        "mode": "panel",
        "panelId": "agent-team-settings",
        "scopes": ["global"],
        "keywords": ["agents", "playbooks", "orchestrator", "policy", "heterogeneous", "review"]
      }
    ],
    "composerMentions": [
      "@scout",
      "@implementer",
      "@reviewer",
      "@orchestrator",
      "@feature-flow",
      "@review-gate",
      "@parallel-implement"
    ],
    "commands": [
      {
        "id": "agent-team.open_settings",
        "title": "Agent Team settings...",
        "description": "Manage Team Agents, model overrides and collaboration policies.",
        "icon": "users",
        "surfaces": ["palette", "thread_actions", "session_context"],
        "action": {
          "kind": "open_settings_section",
          "sectionId": "agent-team"
        }
      }
    ],
    "mcpServers": [
      {
        "name": "braid-agent-team",
        "transport": "host-bridge"
      }
    ],
    "agents": [
      {
        "agentId": "scout",
        "displayName": "Scout",
        "canDelegate": false,
        "maxChildDepth": 0
      },
      {
        "agentId": "implementer",
        "displayName": "Implementer",
        "canDelegate": false,
        "maxChildDepth": 0
      },
      {
        "agentId": "reviewer",
        "displayName": "Reviewer",
        "canDelegate": false,
        "maxChildDepth": 0
      },
      {
        "agentId": "orchestrator",
        "displayName": "Orchestrator",
        "canDelegate": true,
        "maxChildDepth": 1
      }
    ],
    "skills": [
      {
        "name": "/orchestrate-task",
        "description": "Break a complex request into parallel subtasks and delegate to Team Agents."
      },
      {
        "name": "/review-gate",
        "description": "Require an independent Reviewer pass over the current changes before completion."
      },
      {
        "name": "/summarize-runs",
        "description": "Merge Agent Team worker results into one Main Session summary."
      }
    ]
  }
}
```

### 2.4 Commands Manifest (`contributes.commands`)

`contributes.commands` exposes host-surfaced actions without plugin UI code. Entries are strict-parsed (unknown fields rejected) and contribute to one or more host surfaces.

| Field | Type | Required | Constraints and semantics |
| --- | --- | --- | --- |
| `id` | `string` | Yes | Unique per plugin, non-empty, stable semantic identifier (for example `agent-team.open_settings`). |
| `title` | `string` | Yes | Non-empty label shown on the host command surfaces. |
| `description` | `string` | No | Optional helper text shown beside the title. |
| `icon` | `string` | No | One of the controlled 24-token icon whitelist in 3.1; URLs, SVG markup, and file paths are rejected. |
| `surfaces` | `enum[]` | No | Subset of `["palette", "thread_actions", "session_context"]`; defaults to empty and duplicate spellings are rejected. |
| `action` | `object` | No | Declarative navigation intent: `{ kind: "open_settings_section" or "open_panel", sectionId? / panelId?, scope? }`. `sectionId` must reference a declared `contributes.settingsSections` entry of the same plugin and is required for `open_settings_section` (which forbids `panelId`); `panelId` must reference a declared `components` panel of the same plugin and is required for `open_panel` (which forbids `sectionId`); `scope` is one of `global`, `project`, or `thread`. |

Manifest keys are `camelCase`; the `snake_case` spellings (`section_id`, `panel_id`, …) remain accepted as parse aliases. Validation rejects unknown icon tokens, unknown surface spellings, and `action` references to undeclared or foreign-plugin sections or panels.

Commands with a declarative `action` resolve entirely in the host: invoking the command returns a `PluginUiNavigation` directly without a sidecar round-trip, and the navigation is re-sanitized against the plugin manifest. A command without an `action` on a `sidecar` plugin forwards to its `command.invoke` handler; a command without an `action` on any other execution profile fails invocation with `invalid_state`.

### 2.5 Skills Manifest (`contributes.skills`)

`contributes.skills` declares reusable invocation skills as declarative assets. Skills are accepted in every execution profile (`data`, `declarative`, `sandboxed-ui`, `sidecar`), add no capability, and never require or start a process. The manifest key is `skills`; the protocol wire equivalent is `skills` (`PluginContributions.skills` of `PluginSkillContribution { name, description }`).

```json
{
  "contributes": {
    "skills": [
      {
        "name": "/orchestrate-task",
        "description": "Break a complex request into parallel subtasks and delegate to Team Agents."
      },
      {
        "name": "/review-gate",
        "description": "Require an independent Reviewer pass over the current changes before completion."
      }
    ]
  }
}
```

| Field | Type | Required | Constraints and semantics |
| --- | --- | --- | --- |
| `name` | `string` | Yes | Invocation name matching `^/[a-z0-9][a-z0-9-]{1,47}$` (leading `/` plus a 2–48 character slug) and unique per plugin. |
| `description` | `string` | Yes | Non-empty, at most `240` characters, shown beside the skill in the marketplace detail page. |

Strict parsing rejects unknown fields in skill objects; validation allows at most **32** skills per plugin and reports problems in the `contributions` check. Historical manifests without `skills` default to an empty list. The bundled `braid.agent-team` package declares `/orchestrate-task`, `/review-gate`, and `/summarize-runs`, `braid.quick-prompts` declares `/prompt-review` and `/prompt-verify`, and `braid.workspace-notes` declares `/notes-capture`.

---

## 3. Plugin Settings & Native UI DSL

### 3.1 Settings Sections (`contributes.settingsSections`)

A plugin that declares only `contributes.settings` needs no manifest change: the host automatically publishes a default settings entry in the Settings `Plugins` group, titled with `plugin.name` (falling back to the qualified key), described by `plugin.description` or the host default description, using the `blocks` icon and rendering the declarative form (`mode: "form"`). Its category id is `plugin:<qualified_key>`. If a plugin declares no `settingsSections` and no `settings`, it has no settings page.

`contributes.settingsSections` explicitly controls custom titles, descriptions, icons, ordering, nested submenus, scopes, and panel rendering. The manifest key is `settingsSections` (camelCase); the protocol wire equivalent is `settings_sections` (snake_case).

```json
{
  "contributes": {
    "panels": [
      {
        "id": "agent-team-settings",
        "title": "Agent Team",
        "ui": "components",
        "entry": "ui/settings.json"
      }
    ],
    "settingsSections": [
      {
        "id": "agent-team",
        "title": "Agent Team",
        "description": "Manage Team Agents, model overrides and collaboration policies.",
        "icon": "users",
        "order": 10,
        "mode": "panel",
        "panelId": "agent-team-settings",
        "scopes": ["global"],
        "keywords": ["agents", "playbooks", "orchestrator", "policy", "heterogeneous", "review"]
      }
    ]
  }
}
```

| Field | Type | Required | Constraints and semantics |
| --- | --- | --- | --- |
| `id` | `string` | Yes | Matches `^[a-z0-9][a-z0-9-]{1,47}$` and is unique per plugin. Full Settings category id is `plugin:<qualified_key>:<section_id>`; the implicit default entry is `plugin:<qualified_key>`. |
| `title` | `string` | Yes | Non-empty, length `1..=48` characters after trimming. |
| `description` | `string` | No | Length up to `200` characters, shown under the section title; the host falls back to `plugin.description` when omitted. |
| `icon` | `string` | No | One of the controlled 24-token icon tokens below; defaults to `blocks`. URLs, SVG markup, and file paths are forbidden. |
| `order` | `integer` | No | `0..=1000`, default `500`. Siblings sort deterministically by `(order ASC, official DESC, qualified_key ASC, id ASC)`. |
| `parentId` | `string` | No | References another section of the same plugin. The parent must be a top-level section: at most 2 levels total (a parent plus children); self-parenting, cycles, and deeper nesting are rejected. Unknown/orphan references degrade to top-level in the frontend. |
| `mode` | `enum` | Yes | `"form"` (declarative settings form), `"panel"` (native component-tree panel), or `"hybrid"` (declarative form above a native component-tree panel). |
| `panelId` | `string` | Conditionally | Required for `"panel"` and `"hybrid"`; must reference a panel declared in the same plugin's `contributes.panels` with `ui: "components"`. Forbidden for `"form"`. |
| `settingKeys` | `string[]` | No | Only for `"form"` or `"hybrid"` (forbidden for `"panel"`); each key must reference a setting declared in `contributes.settings`, and empty entries are rejected. Omit to show all plugin settings. |
| `scopes` | `enum[]` | No | Subset of `["global", "project", "thread"]` without duplicates, default `["global"]` (empty defaults to global). With multiple scopes the host renders a native scope switcher and passes the selected scope in the panel context (`context.scope`, `context.surface: "settings_section"`, plus `project_id`/`thread_id`). |
| `keywords` | `string[]` | No | At most 16 entries, each `1..=32` characters; stored as section metadata on normalized settings entries (no Settings search UI consumes them yet). |

Supported icon tokens (24 controlled tokens rendered through a fixed `lucide-react` whitelist; unknown tokens are rejected by validation and fall back to `Blocks` at render time): `blocks`, `users`, `sparkles`, `notebook`, `wrench`, `terminal`, `bot`, `git-branch`, `database`, `globe`, `shield`, `bell`, `code`, `file-text`, `folder`, `layers`, `layout-grid`, `message-square`, `search`, `sliders`, `zap`, `cpu`, `key`, `workflow`.

### 3.2 Declarative Settings Form Enhancements (`contributes.settings`)

Existing `contributes.settings` fields (`key`, `title`, `description`, `type`, `default`, `enum`) are unchanged. All new fields are optional and additive:

| Field | Type | Semantics |
| --- | --- | --- |
| `control` | `enum` | Optional render hint: `"text"`, `"textarea"`, `"password"`, `"number"`, `"select"`, `"switch"`, or `"checkbox"`. Defaults by inferring from `type` (and `enum`); `secret` always masks non-boolean values behind a password input. |
| `placeholder` | `string` | Input placeholder, up to 120 characters. |
| `min` / `max` / `step` | `number` | Finite numeric bounds with `min <= max` and `step > 0`. Manifest validation requires finite values with `step > 0`; server-side settings update validation enforces `min`/`max` and does not enforce step alignment; `step` is a frontend number-input stepping hint only (`step` defaults to `1` for integer settings). |
| `group` | `string` | Logical grouping title within one settings page. |
| `dependsOn` | `{ key, equals }` | Conditional visibility: `key` must reference another setting declared by the same plugin, and dependency cycles are rejected. The setting is shown only while the referenced value equals `equals`; a missing/unresolved dependency keeps the field visible. |
| `secret` | `boolean` | When `true`, the input is masked, secret values are excluded from audit logs and validation error messages, and overrides are stored separately from ordinary settings in `<data_dir>/plugins-data/<key>/secrets.json` (Unix file mode `0600`, plugin-data directory mode `0700`). Ordinary settings stay in `settings.json`; secret values are never written to `settings.json`. Legacy secret values found in `settings.json` migrate automatically on read, and `purge_data=true` uninstall removes the whole plugin-data directory including `secrets.json`. |

Enum validation rules: `enum` is only valid for `string` settings; `enum` entries must not be empty; and when a `default` is present it must be a string belonging to the declared `enum` values. Server-side settings updates enforce declared keys, types, `min`/`max`, and `enum` membership, but do not enforce `step` alignment (`step` is a frontend number-input stepping hint only).

Declaring settings sections or form enhancements adds no capability and does not raise `execution`; only new capabilities or a higher execution profile trigger `access_growth` and explicit operator confirmation (see 5.2).

### 3.3 Settings Navigation & Marketplace Behavior

- The Settings left navigation shows a `System` group and a `Plugins` group. `Plugins` appears only when at least one active (installed and enabled) plugin exposes a settings page.
- Plugin entries use the whitelisted icon tokens, sort deterministically across all active plugins, and support up to 2-level submenus via `parentId` (rendered as one indentation level under a top-level parent).
- Entries follow live plugin state: enabling, installing, disabling, or uninstalling a plugin immediately adds or removes its Settings entry; if the currently selected category disappears (or a plugin is disabled while its page is open), Settings falls back to the `appearance` category.
- Sections render according to `mode`: `form` renders the declarative form, `panel` renders the panel's native component tree through `panel.render`, and `hybrid` renders the filtered form above the panel.
- The Marketplace page shows `Configure` for an enabled plugin with a settings page, opening Settings at that plugin's primary section (`getPluginPrimarySettingsCategory`), which for `braid.agent-team` is `plugin:braid.agent-team:agent-team`.
- `PluginSummary` carries additive marketplace detail fields: `readme?`, `release_notes`, `latest_execution?`, and `latest_capabilities`. `readme` projects a package-root `README.md` only when it is a regular non-symlink UTF-8 file of at most **64 KiB (65536 bytes)**, with CRLF normalized to LF and the result trimmed; missing, oversized, non-regular, symlinked, empty or invalid files project no README. Installed summaries read from the active immutable version directory; available catalog summaries enrich `contributes` and `readme` from the cached Git catalog snapshot only when the entry's repository matches the catalog source repository, its manifest qualified key equals the catalog entry id, and its manifest version equals the latest release version (available summaries never populate `manifest`).
- `release_notes` lists release history newest-first by descending SemVer, including only releases with non-empty changelogs. Installed entries with a catalog match merge catalog notes with the installed changelog (replacing the note for the installed version when present, falling back to a single installed note when the catalog has no notes); available catalog entries list their release notes. `latest_execution` and `latest_capabilities` project the candidate update's latest catalog release for installed entries with an available update and the latest release for available entries; otherwise they are `null` / empty. The legacy `changelog` projection is unchanged.
- The detail page renders the README Markdown, groups contributed commands, skills (`contributes.skills`), MCP servers and extensions, shows declared permissions, and renders version/changelog history from `release_notes` plus candidate execution/capabilities from `latest_execution` / `latest_capabilities`.
- Validation of the manifest and settings fields runs through `braid plugin validate <path>` and the plugin crate tests (`cargo test -p braid-plugins`); the fast gate (`pnpm verify:fast`) enforces formatting, lint, typecheck, docs/registry checks and test-inventory baselines, not plugin package validation.

### 3.4 Native UI Component Tree (`PluginUiTreeNode`)

`sandboxed-ui` panels return declarative `PluginUiTreeNode` trees from their static `ui/*.json` entry files; `sidecar` panels return dynamic trees from `panel.render`, and `panel.action` may return a refreshed tree. Every primitive maps to a native Braid React component over OKLCH theme tokens, so plugins never inject HTML, scripts, or remote assets (strict CSP `script-src 'self'`).

Wire structures remain `snake_case` and additive: optional fields use `#[serde(default)]`, and unknown `kind` values degrade safely (an unknown primitive renders as a neutral container when children are present, or its text when present, without failing the panel).

Every node may carry optional `id`, `label`, `text`, `value`, `description`, `placeholder`, `icon`, `tone`, `disabled`, `error`, `action_id`, `on_change_action_id`, and `children`; the table below lists the fields that matter per primitive.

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
| Interaction | `button` | Action button; `label`, `action_id` (falls back to node `id`), `icon?` (whitelisted 24-token token), `tone?`, `disabled?`, `confirm?` (`PluginUiConfirmSpec` native second confirmation). |

`PluginUiConfirmSpec` fields are `title?`, `message?`, `confirm_label?`, and `cancel_label?`. A button with `confirm` renders a native confirmation modal before firing `panel.action`.

### 3.5 Field Linkage & Action Protocol

Form controls (`input`, `textarea`, `select`, `switch`/`checkbox`, `tabs`) may declare `on_change_action_id`. Changing a linked control fires `panel.action` with payload:

```json
{ "field_id": "<control id>", "value": "<current value>", "form_values": { "<field_id>": "<value>" } }
```

`field_id` is `node.id ?? node.label ?? path`, where `path` is the dot-separated 0-based index path of the control node in the rendered tree (for example `0.2`); `form_values` keys follow the same rule. `value` is the current control value, and `form_values` maps every current field in the rendered form to its value. Text-entry controls (`input`, `textarea`) debounce change dispatch by 250 ms; discrete controls dispatch immediately. No plugin JavaScript is executed in the workbench—every form change, button click, and confirmation is a host-mediated HTTP call to the plugin.

`button` nodes fire `panel.action` with their `action_id` and the current `form_values` as payload after optional `confirm` approval. Table row actions fire `panel.action` with the row's `action_id`.

### 3.6 Native Response Extensions

`PluginPanelActionResponse` and `PluginCommandInvokeResponse` share optional host-rendered feedback fields alongside `ok`, `message?`, `nodes?`, and `result?`:

| Field | Type | Semantics |
| --- | --- | --- |
| `dialog` | `PluginUiDialog` (optional) | Native modal dialog `{ id, title, description?, size?, nodes }` where `size` is `sm`, `md`, `lg` (~45rem), or `xl` (~40rem) (default `md`). Its `nodes` reuse the same component renderer and sanitization limits as panels. |
| `close_dialog` | `boolean` | When `true`, closes the currently open native plugin dialog (defaults to `false`). |
| `toast` | `PluginUiToast` (optional) | Lightweight toast `{ tone, message }` with `tone` such as `info`, `success`, `warning`, or `error`. |
| `navigation` | `PluginUiNavigation` (optional) | Controlled navigation `{ kind, section_id?, panel_id?, scope?, tab? }` where `kind` is `open_settings_section` or `open_panel`. `section_id` is required for `open_settings_section` and must reference a declared settings section of the same plugin; `panel_id` is required for `open_panel`; optional `tab` selects a panel-internal settings tab (forwarded in panel context). |

Dialog nodes join the shared host Escape stack, so Escape closes the topmost native dialog before the underlying panel or workbench. Navigation is whitelist-only: `open_settings_section` requires an explicit `section_id` naming a declared settings section of the same plugin (without it the response is rejected by server validation), `open_panel` must name a declared `components` panel of the same plugin, and `scope` is one of `global`, `project`, or `thread`. External URLs, arbitrary routes, and other plugins' pages are rejected.

### 3.7 Server-Side Sanitization Limits (`sanitize_ui_tree`)

Before any tree reaches the workbench, server-side `sanitize_ui_tree` enforces volume and security bounds on every response returned to the host frontend. Validation applies to `panel.render`, `panel.action` (including `dialog.nodes`), and command invoke responses (including dialog nodes and navigation targets).

| Limit | Bound | Applies to |
| --- | --- | --- |
| Maximum depth | `32` in server validation (`64` renderer hard fallback) | Node nesting in render, action, and dialog trees (root nodes count as depth 1). |
| Maximum nodes | `500` | Per render response, per action response, and per dialog. |
| Rendered string field size | `64 KiB` per field | Every rendered string field: node `text`, `value`, `label`, `description`, `error`, `placeholder`, `custom_placeholder`, `icon`, `tone`, option `label`/`description`, table column `key`/`label`, table row cells, suggestions entries, dialog `title`/`description`, toast `message`/`tone`, and confirm `title`/`message`/`confirm_label`/`cancel_label`. |
| Maximum table columns | `32` | `table_columns` per `table` node. |
| Maximum table rows | `200` | `table_rows` per `table` node. |
| Maximum suggestions | `100` | `suggestions` per `input` node. |
| Maximum selector options | `200` | `options` per `select` or `tabs` node. |
| Action identifier format | `^[a-z0-9][a-z0-9._:-]{1,63}$` | Every `action_id`, `on_change_action_id`, table row `action_id`, and button fallback `id` (2–64 characters, lowercase alphanumeric start). |
| Navigation target | Same-plugin declared section or panel | `PluginUiNavigation` in action and command responses must target only declared `settingsSections` or `components` panels of the same plugin; values containing URLs, paths, or traversal are rejected. |

Responses outside these limits are rejected with a validation error before the tree reaches the renderer; the frontend depth fallback (`64`) independently stops rendering beyond the server cap.

---

## 4. Marketplace Catalog Standard (`braid-catalog.json`)

Marketplaces are Git catalog repositories with a root `braid-catalog.json`, with no mandatory central server. The official catalog is `https://github.com/hengboy/braid-plugins.git` at `main` (plugins live under `plugins/<name>/`); local development installs still use local paths/archives, but catalog entries are Git-only. Catalogs have `catalogVersion` (current `1`): `schema` must be `braid-catalog`, `name` and `owner` must be non-empty, every entry has a unique non-empty `id`, `source.kind` is `"git"` with `url`, `ref` and safe relative `path`, every entry declares at least one release newest-first, and every release pins a full 40-character `commit` and 64-character `contentHash` alongside closed `execution` and `capabilities` spellings.

```json
{
  "schema": "braid-catalog",
  "catalogVersion": 1,
  "name": "Braid Official Plugins",
  "owner": "braid",
  "plugins": [
    {
      "id": "braid.agent-team",
      "name": "Agent Team",
      "description": "Multi-agent Agent Team workflows with automatic lead feedback and orchestrator agents.",
      "categories": ["agent-team", "agents"],
      "official": true,
      "repository": "https://github.com/hengboy/braid-plugins/tree/main/plugins/agent-team",
      "source": {
        "kind": "git",
        "url": "https://github.com/hengboy/braid-plugins.git",
        "ref": "main",
        "path": "plugins/agent-team"
      },
      "releases": [
        {
          "version": "1.1.0",
          "commit": "<full 40-character commit SHA>",
          "contentHash": "<sha256 of the package tree>",
          "execution": "sidecar",
          "minimumBraid": "0.1.0",
          "changelog": "Add Team Agents, Playbooks, heterogeneous routing, three-tab settings and declarative settings command.",
          "capabilities": [
            "thread:read",
            "thread:wakeup",
            "agent:spawn",
            "agent:orchestrate",
            "worktree:manage",
            "approval:request",
            "workspace:read",
            "providers:read",
            "storage:own",
            "settings:own",
            "mcp:register",
            "notifications:show"
          ]
        }
      ]
    }
  ]
}
```

Entry and release fields:

| Field | Meaning |
| --- | --- |
| `id` | Qualified `<publisher>.<id>`; official catalog entries use the reserved `braid` publisher. |
| `source` | Git source: `{ "kind": "git", "url", "ref", "path" }`; `path` is safe relative directory in the repository (empty for repository root). |
| `license` / `repository` / `homepage` | Optional metadata; `repository` and `homepage` must be HTTPS URLs. |
| `version` | SemVer release version; multiple releases form the catalog history and newest-first `release_notes`. |
| `commit` | Full 40-character SHA-1 of the committed plugin tree to check out for the release. |
| `contentHash` | Deterministic package tree hash (5.1); required on every release and matched against the checked-out tree before install. |
| `execution` | Closed execution profile spelling; used with `capabilities` for marketplace `access_growth` preview and the candidate `latest_execution`. |
| `minimumBraid` | Minimum host version required (`x.y.z`); release selection offers the newest release compatible with the running host. |
| `changelog` | Optional human-readable release notes; non-empty entries are projected newest-first into `PluginSummary.release_notes`. |
| `capabilities` | Closed capability token list matching the release manifest (including privileged and newly gated capabilities such as `providers:read`); the latest release is projected as `latest_capabilities`. |

Catalog handling:

- **Tolerant listing, strict install.** Runtime catalog parsing ignores unknown keys, skips invalid entries/releases with a warning, and keeps the first duplicate id, so one bad entry never hides the rest. Catalog CI and `braid plugin validate <catalog>` enforce strict schema validation. Installation still strictly validates the manifest, pinned commit, `contentHash`, execution profile and capability set.
- **Local snapshot cache.** Braid fetches the catalog over the system `git` binary and stores a snapshot at `<data_dir>/plugin-catalog/snapshot.json` (source URL, ref, commit, fetch time, catalog and same-repository README/contribution enrichment). Listing never executes plugin code.
- **Refresh.** Listing triggers a stale refresh when the snapshot is missing or older than 6 hours, bounded to an 8-second wait; `POST /api/plugins/refresh` and the marketplace Refresh button trigger a manual refresh. A failed refresh keeps the previous snapshot and reports the error in `PluginListResponse.catalog_status.error`.
- **Pinned checkout and review guard.** Catalog installs check out the selected release's pinned `commit` from `source.url`, restrict the package root to `source.path`, reject symlinks, and verify manifest version, `contentHash`, execution and capabilities. `PluginInstallRequest`/`PluginUpdateRequest` carry `expected_catalog_commit`; if the catalog snapshot changed after the user reviewed the listing, the request is rejected with `409 invalid_state` and the UI asks for a fresh refresh/review.
- **Origin binding.** Provenance and lockfile records keep `catalog_commit` and `catalog_source_url`; an installed catalog plugin resolves updates only from its recorded catalog entry.
- **No bundled fallback.** Braid ships no plugin packages or local catalog copies; the official catalog comes from the Git repository. Authoring and catalog validation are offline (`braid plugin release-entry`, `braid plugin create`, `braid plugin inspect`, `braid plugin validate`).

---

## 5. Installation, Content Hashing, Updates & Rollback

All installed plugins live under `<data_dir>/plugins/`, their catalog snapshot under `<data_dir>/plugin-catalog/snapshot.json`, and their isolated runtime state under `<data_dir>/plugins-data/`:

```text
<data_dir>/plugins/
├── plugins.lock.json                # Authoritative lockfile (qualifiedKey, version, contentHash, consentFingerprint, enabled, source, catalogCommit, catalogSourceUrl)
└── <publisher>.<id>/
    ├── current                      # Atomically written active contentHash pointer
    ├── <contentHash>/               # Immutable verified plugin tree
    ├── <previousContentHash>/       # Retained previous version for one-click rollback
    └── .install-provenance/
        └── <contentHash>.json       # Immutable provenance & consent snapshot (including catalog commit/source)

<data_dir>/plugin-catalog/
└── snapshot.json                    # Cached official catalog snapshot (source URL/ref/commit/fetchedAt/catalog/entry details)

<data_dir>/plugins-data/
├── audit.log                        # Append-only structured plugin lifecycle & RPC audit trail
└── <publisher>.<id>/
    ├── settings.json                # Declarative plugin settings overrides (ordinary settings; plugin-data directory mode 0700 on Unix)
    ├── secrets.json                 # Secret setting overrides, isolated from settings.json (Unix file mode 0600)
    └── kv/<key>.json                # Isolated key-value storage files (storage:own), see 6.2
```

### 5.1 Deterministic Content Hash

`hash_plugin_tree(root)` sorts all relative file paths lexicographically (excluding `.git`), feeds domain prefix `"braid-plugin-tree\0"`, then for each file frames `<path_len>\0<utf8_path>\0<byte_len>\0<file_bytes>` into SHA-256 hex. Symlinks, unsupported file types, path traversal, more than 2,000 files, or more than 50 MiB uncompressed bytes fail hashing. Any byte mutation invalidates the hash.

### 5.2 Consent Fingerprint & Permission Growth

`consent_fingerprint` hashes (with domain prefix `"braid-plugin-consent\0"`, sorted/deduplicated capabilities) the `execution` profile, `main` entrypoint presence, sorted `capabilities`, and `contentHash`. Updates or reinstalls that escalate `execution` or add new `capabilities` are flagged as `access_growth = true` and rejected with HTTP `409` (`PluginError::AccessGrowth`) until the operator explicitly confirms with `approve_access_growth: true`. Adding `providers:read` (or any capability that grants new `host.*` bridge access such as `settings:own`, `storage:own`, `workspace:read`, `agent:orchestrate`, or `notifications:show`) is an access growth. Adding `settingsSections`, form fields/enhancements (`control`, `min`/`max`, `dependsOn`, `secret`, …), or other non-capability manifest changes is not an access growth and activates without extra confirmation. Rollback verifies the retained provenance snapshot's consent fingerprint against its manifest and content hash before flipping `current`.

### 5.3 Atomic Hot-Swap & Rollback

1. **Install / Update**: resolve the catalog entry from the cached snapshot, select the newest release compatible with `minimumBraid`, check out its pinned commit with system `git`, verify manifest version/contentHash/execution/capabilities/commit and any `expected_catalog_commit` guard, then stage into `.staging-<nonce>`, rename atomically to `<contentHash>`, write provenance, update `current`, persist `plugins.lock.json`, retain at most one previous version directory, and trigger serialized `reconcile()`. Local-path and archive installs retain the same staging/hash/consent pipeline without a catalog entry.
2. **Rollback**: verify retained previous directory's provenance and tree hash, flip `current` atomically back to previous hash, update lockfile, and trigger `reconcile()`.
3. **Uninstall**: deactivate immediately via `reconcile()`, remove `<data_dir>/plugins/<key>`, and preserve `<data_dir>/plugins-data/<key>` by default unless `purge_data = true` is explicitly passed.

---

## 6. Backend Host Architecture & Sidecar Protocol

### 6.1 Rust `PluginService` (Single Authoritative Host)

Implemented in crate `crates/braid-plugins` and wired into `crates/braid-server`, `crates/braid-cli`, and `desktop-host`:

- Serialized `reconcile()` runs behind one lifecycle lock, updates active contributions, stops removed/disabled/changed sidecars, starts enabled sidecars, refreshes host runtime gates, writes `audit.log`, and broadcasts `ServerEvent::PluginsChanged { revision, reason }` through the change listener. Reasons include lifecycle transitions (`install`, `enable`, `disable`, `update`, `rollback`, `uninstall`, `settings`, `bootstrap`) and sidecar/bridge events (`sidecar_restart`, `sidecar_error`, `settings.updated`, `plugin_invalidate`).
- Locking is fine-grained: the global service state lock is taken only briefly to snapshot/replace runtime handles; sidecar IO, callbacks and deactivation run outside the lock. Each sidecar owns a stdout reader task, a bounded stdin writer task, a pending-request map, and a termination monitor that drives automatic restart decisions (6.2).
- `SidecarHostHandler` is the per-runtime callback handler: it enforces the sidecar's granted capability set and dispatches `host.*` calls through the configured `HostBridge` (`PluginServiceConfig::with_host_bridge`). The default `HostBridge` implementation fails closed (`unavailable`) for provider, workspace, agent_team and notification-delivery methods, with `notifications_show` degrading to `{ delivered: false, degraded: true, reason: "no_notification_bridge" }`; `host.settings.*`, `host.storage.*` and `host.ui.invalidate` are served directly by `PluginService`. The real server/CLI/desktop entry points create a late-bindable `PluginRuntimeGate`, fill the bridge provider slot before spawning the Runtime, then fill the runtime slot and bind the gate before starting PluginService sidecar activation/bootstrap (including official seed install). Therefore sidecars may call `host.providers.list`, `host.workspace.read_info`, `host.agent_team.*`, and the other bridge methods inside their `activate` callback, with the activating plugin already marked active for capability/runtime gate checks (still bounded by granted capabilities).
- Every host HTTP API and RPC surface checks live plugin state (`installed && enabled`) without restarting the host process.

### 6.2 Sidecar RPC & Capability Gating

#### Transport, Framing & Method Set

Sidecar executables receive only the allowlisted environment (`BRAID_PLUGIN_KEY`, `BRAID_PLUGIN_DATA_DIR`, `BRAID_PLUGIN_ROOT`, `PATH`) with a cleared environment, run with the package root as their working directory, and exchange single-line JSON-RPC 2.0 envelopes over `stdin`/`stdout` as NDJSON. On Unix the process runs in its own process group so deactivation can terminate the whole group. The transport is full-duplex and multiplexed: host requests, sidecar callbacks, and notifications flow in both directions at once, while legacy one-way sidecars that only answer host requests remain compatible.

- One background task reads bounded NDJSON frames from stdout, one task drains a bounded stdin writer queue (64 frames), and one task observes process exit. A pending map matches requests to responses by canonical JSON id.
- Host -> sidecar request ids use the `"h-<n>"` namespace; sidecar -> host callback request ids use the `"s-<n>"`. Legacy numeric or arbitrary string ids are accepted and echoed exactly in the corresponding response, so older peers interoperate and out-of-order responses are matched correctly.
- A sidecar may issue its own JSON-RPC requests (host callbacks) and notifications while host requests are in flight. Unknown methods return JSON-RPC error `-32601` `method_not_found`.
- Host -> Sidecar requests:
  - `activate` `{ plugin_key, version, settings, data_dir }` -> `{ ok: true, capabilities_ack: [...] }`
  - `panel.render` `{ panel_id, context }` -> `{ title, nodes: PluginUiTreeNode[] }`
  - `panel.action` `{ panel_id, action_id, payload, context }` -> `{ ok, message?, nodes?, dialog?, close_dialog?, toast?, navigation? }`
  - `command.invoke` `{ command_id, payload, project_id?, thread_id?, scope? }` -> `{ ok, result?, message?, dialog?, close_dialog?, toast?, navigation? }`
  - `deactivate` `{}` -> `{ ok: true }` (2 s graceful shutdown timeout before process-group termination)
- Host -> Sidecar notifications: `settings.updated` `{ values }`, sent incrementally when `host.settings.set` succeeds from the current sidecar.
- Sidecar -> Host requests are the `host.*` methods in the table below; sidecar -> host notifications are accepted and ignored unless a future standard defines them.

The `context` on `panel.render` and `panel.action` includes `surface` (for example `"settings_section"` when rendered inside a settings section), `scope` (`"global"`, `"project"`, or `"thread"` when the section declares it), `thread_id`, `project_id`, the current UI `locale`, the requested `tab`, and the sidecar's granted `capabilities` string array so panels can localize themselves and render read-only when a write capability is absent. Settings sections in `panel` or `hybrid` mode pass the currently selected scope and navigation tab in this context.

`panel.action` payload carries `{ field_id, value, form_values }` when triggered by an `on_change_action_id` linkage (3.5). Both `panel.action` and `command.invoke` responses may include the native response extensions in 3.6 (`dialog`, `close_dialog`, `toast`, `navigation`), and all returned trees, dialog nodes, and navigation intents are subject to the server-side sanitization limits in 3.7.

#### Limits, Timeouts and Locking

- The maximum size of one NDJSON frame is **1 MiB (`1048576` bytes)** in either direction (`MAX_FRAME_BYTES`). The reader accumulates with bounded buffering (`read_frame`) and never buffers past the cap. An oversized inbound frame immediately terminates the process/connection, marks the runtime `error` with a message containing `frame exceeds the limit`, writes audit `sidecar_error`, emits `PluginsChanged` reason `sidecar_error`, and is **not** auto-restarted. An oversized outbound frame is rejected before writing (`response_too_large`).
- At most **16 concurrent Host -> Sidecar requests** (`MAX_INFLIGHT_HOST_REQUESTS`) and **16 concurrent Sidecar -> Host callbacks** (`MAX_INFLIGHT_CALLBACKS`; excess callbacks receive JSON-RPC error `-32000` `too_many_callbacks`).
- Default request timeout is **10 s** (`DEFAULT_SIDECAR_TIMEOUT`); `deactivate` gets a **2 s** grace window (`DEACTIVATE_GRACE`); each sidecar-to-host callback times out after **5 s** (`CALLBACK_TIMEOUT`, error `callback_timeout`). Pending requests fail with a `sidecar` error when the transport closes.
- Fine-grained locking: the global service state lock is held only briefly to clone/snapshot runtime handles or mutate the runtime map; all sidecar IO, callback dispatch and deactivation happen outside that lock. A sidecar callback into `host.settings.set` can therefore never deadlock against the host action that is awaiting it.

#### Automatic Restart and Backoff

- An unexpected exit (or transport read/write failure) of an active sidecar is restartable. The termination monitor owns recovery and restarts it after backoff **500 ms -> 2 s -> 5 s**, allowing at most **3 automatic restarts within a 60 s rolling window**.
- Each successful restart writes audit `restart` (`ok`) and emits `PluginsChanged` reason `sidecar_restart`.
- Exceeding the 3-in-60 s limit marks the plugin `status = error` with an error message containing `exited unexpectedly` and `automatic restart limit reached`, keeps `active = false`, writes audit `sidecar_error`, emits `PluginsChanged` reason `sidecar_error`, and stops restarting (no infinite restart storm).
- Fatal protocol violations (oversized frame, activation/ack failure) are not restartable and go directly to `error` with `sidecar_error`.
- Manual `enable`/`disable` (and successful `update`/`rollback`/`uninstall`) clears the stored error and restart history for that plugin.
- If a request fails while the process is already gone, the termination monitor owns recovery; if the process is still running, the service deactivates that runtime and records the error.

#### Activation and Capability Runtime Enforcement

- `activate` returns `capabilities_ack`. Every ack entry must be a known token of the closed capability enum and must be declared in the manifest `capabilities`. An unknown or undeclared ack entry rejects activation: the plugin becomes `error` with `sidecar_error` audit and never runs.
- `capabilities_ack` is the actual runtime grant (a subset of manifest capabilities, never larger). Every `host.*` method is checked against the granted set at call time. A missing capability returns JSON-RPC error **`-32003`** with message **`capability_denied`** and `data: { method, capability }`, and writes a `host_bridge` audit entry with outcome `denied` (detail names method and capability).
- During the `activate` request itself, before `capabilities_ack` is received, the host provisionally grants only the plugin's manifest-declared capabilities so the `activate` callback can reach host bridge methods; the granted set is replaced by the acknowledged subset as soon as `activate` succeeds, and activation failure clears it.
- Host methods not in the table below return JSON-RPC error `-32601` `method_not_found` and audit outcome `error`.
- Startup activation ordering guarantees host bridge methods are available during `activate`: the bridge provider slot is filled before the Runtime is spawned and the runtime slot/gate are bound before sidecar activation/bootstrap begins, so a sidecar may call bridge methods from its `activate` callback.

#### Anti-Reentrancy (`host.settings.set`)

Calling `host.settings.set` from the current sidecar validates the declared keys/types/bounds/enums, persists overrides split/merged transparently by the manifest `secret` declarations into `<data_dir>/plugins-data/<key>/settings.json` (ordinary settings) and `<data_dir>/plugins-data/<key>/secrets.json` (secret settings, Unix file mode `0600`; secret values are never written to `settings.json`), masks secret keys/values in audit, updates the live runtime settings snapshot in place, sends an incremental `settings.updated` JSON-RPC notification to the sidecar, bumps the revision, and emits `PluginsChanged` reason `settings.updated`. It never kills, restarts, or reconciles its own sidecar synchronously, so the call completes without deadlock and the sidecar PID is preserved.

#### Host Bridge Method Table

| Method | Required capability | Params (JSON) | Result (JSON) | Boundary |
| --- | --- | --- | --- | --- |
| `host.settings.get` | `settings:own` | `{}` | `{ plugin_key, values }` | Declared settings effective values (defaults + overrides) for the current plugin; overrides are merged transparently from `settings.json` and `secrets.json` (Unix `0600`). |
| `host.settings.set` | `settings:own` | `{ values: { <key>: <value> } }` | `{ plugin_key, values }` | Declared settings only, server-validated; persists overrides split into `settings.json` and `secrets.json` (Unix `0600`) by manifest secret declarations, masks secrets in audit, sends incremental `settings.updated`, no self-restart. |
| `host.storage.get` | `storage:own` | `{ key }` | `{ key, found, value }` | Isolated KV under `<data_dir>/plugins-data/<key>/kv`; key grammar `[A-Za-z0-9._-]{1,128}`, never `.`/`..`, no traversal or symlinks; missing key returns `found: false` and `value: null`. |
| `host.storage.set` | `storage:own` | `{ key, value }` | `{ key, stored, bytes }` | Max **1 MiB** serialized value (`MAX_KV_VALUE_BYTES`), max **16 MiB** total per plugin (`MAX_KV_TOTAL_BYTES`); replacing an existing key does not double-count. |
| `host.storage.delete` | `storage:own` | `{ key }` | `{ key, deleted }` | Missing key returns `deleted: false`. |
| `host.storage.list` | `storage:own` | `{}` | `{ keys, used_bytes, quota_bytes }` | Sorted keys, current usage and the 16 MiB quota. |
| `host.notifications.show` | `notifications:show` | `{ title, body }` | `{ delivered, degraded, reason? }` | Rolling limit **10 calls/min**; the 11th within 60 s returns JSON-RPC error `-32000` `rate_limited` and audit outcome `rate_limited`. No host sink -> `{ delivered: false, degraded: true, reason: "no_notification_bridge" }`. |
| `host.providers.list` | `providers:read` | `{}` | `{ providers: [{ provider_id, display_name, version, health, models: [{ model_id, display_name, reasoning_efforts, default_reasoning_effort }] }] }` | Provider summaries from the host registry. **Never** exposes API keys, tokens or credentials. |
| `host.workspace.read_info` | `workspace:read` | `{ project_id?, thread_id? }` (at least one string) | `{ project_id, project_name, default_branch, thread_id, thread_title, workspace_id, branch, working_directory }` | Read-only project/thread/workspace context; no credentials. Mismatched project/thread -> `-32602`; missing target -> `-32004` not found. |
| `host.agent_team.agents.list` | `agent:orchestrate` | `{}` | `{ agents: AgentTeamAgentProfile[] }` | Effective built-in and custom Team Agents resolved from the single global table; built-in `system_prompt` is returned empty and never exposed. |
| `host.agent_team.agents.upsert` | `settings:own` | `{ input: AgentTeamAgentUpsertInput }` | `{ agent: AgentTeamAgentProfile }` | Persists one global Agent override. Built-in Agents may change only `provider`/`model`/`reasoning_effort`/`prefer_heterogeneous`; a `system_prompt` attempt is rejected. |
| `host.agent_team.agents.reset` | `settings:own` | `{ agent_id? }` | `{ agents: AgentTeamAgentProfile[] }` | Resets one global Agent override, or all built-in overrides when `agent_id` is omitted. |
| `host.agent_team.agents.delete` | `settings:own` | `{ agent_id }` | `{ agent_id, deleted, deleted_count }` | Custom Agents only; built-in Agents are rejected. |
| `host.agent_team.agents.preview_prompt` | `agent:orchestrate` | `{ agent_id, system_prompt_override?, permission_policy_override? }` | `{ agent_id, effective_agent_prompt, host_guardrails, composed_prompt }` | Returns the immutable host guardrail block and composed prompt for a custom Agent; built-in Agents are rejected. |
| `host.agent_team.playbooks.list` | `agent:orchestrate` | `{}` | `{ playbooks: AgentTeamPlaybookDefinition[] }` | Reads built-in Playbook definitions (`@feature-flow`, `@review-gate`, `@parallel-implement`) with stages, gate kinds and expected verdicts. |
| `host.agent_team.policy.get` | `agent:orchestrate` | `{}` | `{ policy }` | Reads the single global collaboration policy (defaults `4 / 2 / false / true`). |
| `host.agent_team.policy.update` | `settings:own` | `{ max_concurrency?, auto_merge_if_clean?, review_rounds_limit?, auto_feedback_to_lead? }` | `{ policy }` | Host clamps `max_concurrency` to `1..=16` and `review_rounds_limit` to `1..=10` before persisting the global row; `auto_feedback_to_lead` has this policy as its only source. |
| `host.ui.invalidate` | (none) | `{}` | `{ invalidated: true }` | Current plugin only; bumps the plugin revision (persisting the lockfile) and emits `PluginsChanged` reason `plugin_invalidate` (no restart), so open plugin panels re-render on the new revision. |

#### Audit Trail

Every `host.*` call is appended to `audit.log` with actor `sidecar`, action `host_bridge`, and outcome `ok`, `denied`, `error`, `degraded`, or `rate_limited`. Details record only safe metadata — method, storage key, byte counts, found/stored flags, delivery state and failure diagnostics. Secret setting keys/values and stored KV values are never written to audit details; settings writes use the masked form (`updated settings keys: <public>; updated N secret setting(s)`). Lifecycle and supervision events use their own actions (`activate`, `restart`, `sidecar_error`, `settings_update`, `panel_action`, `command_invoke`, …).

---

### 6.3 Host HTTP Surface (`/api/plugins/*`)

- `GET /api/plugins` — Installed plugins, marketplace catalog entries, active capabilities, current revision, and `catalog_status` (source URL/ref/commit/fetchedAt/cached/error; cached listings survive refresh failures)
- `POST /api/plugins/refresh` — Refresh the configured Git catalog snapshot and return the refreshed `PluginListResponse`; failures keep the previous snapshot and report `catalog_status.error`
- `POST /api/plugins/validate` — Validate a local plugin directory or archive and return itemized checks
- `POST /api/plugins/install` — Install from catalog entry or local directory/archive (hot-activates immediately)
- `POST /api/plugins/{key}/enable` / `disable` — Hot toggle without restart
- `POST /api/plugins/{key}/update` — Hot upgrade (enforces `approve_access_growth` when permissions expand)
- `POST /api/plugins/{key}/rollback` — Atomic hot rollback to retained previous version
- `DELETE /api/plugins/{key}?purge_data=false` — Hot uninstall
- `GET` / `PUT /api/plugins/{key}/settings` — Read/update declarative settings
- `POST /api/plugins/{key}/panels/{panel_id}/render` & `/action` — Render & interact with `components` component trees for panels and settings sections; responses honor the native response extensions (3.6) and sanitization limits (3.7)
- `POST /api/plugins/{key}/commands/{command_id}` — Authenticated protected route invoking one contributed command. The request body is `PluginCommandInvokeRequest` (`payload?`, `project_id?`, `thread_id?`, `scope?`); the response is `PluginCommandInvokeResponse` (`ok`, `message?`, `result?`, `dialog?`, `close_dialog`, `toast?`, `navigation?`). Commands with a declarative manifest `action` return `navigation` directly without a sidecar round-trip; all other commands forward to `PluginService::invoke_command` / sidecar `command.invoke`.
- `GET /api/plugins/audit?limit=<n>` — Query recent audit log entries (limit clamped `1..=500`, default 50)

### 6.4 CLI Authoring & Management (`braid plugin ...`)

- `braid plugin validate <path>` — Strict offline validation (exit 0 valid, non-zero with structured errors; never contacts a host). Accepts a plugin directory, archive, or `braid-catalog.json` (catalog checks: `catalog_schema`, `catalog_version`, `catalog_identity`, `catalog_entries`, `catalog_sources`, `catalog_releases`, `catalog_metadata`). Plugin checks include `manifest_strict`, `execution_guards`, `main_entry`, `settings`, `settings_sections`, `contributions`, `tree_safety_hash`, … plus `qualified_key`, `version`, `content_hash`, and `valid`.
- `braid plugin release-entry <dir> [--json]` — Offline authoring helper: reads the committed `HEAD` tree of the enclosing Git repository (uncommitted changes are not included), validates the plugin directory, and prints the catalog release JSON with pinned `commit`, `contentHash`, `execution`, `minimumBraid` and `capabilities`, plus the `source.path` when not at the repository root.
- `braid plugin inspect <path>` — Validate a local plugin offline and print `qualified_key`, `version`, `execution`, `content_hash` and the manifest as JSON.
- `braid plugin create <dir> [--template declarative|sandboxed-ui|sidecar|data] [--id <id>] [--name <name>] [--publisher <publisher>]` — Create a valid starter package into an empty directory.
- `braid plugin list` — Show installed plugins and statuses
- `braid plugin install <path-or-id>` (`--approve-access-growth`) / `enable` / `disable` / `update` (`--approve-access-growth`) / `rollback` / `remove` (`--purge-data`)

---

## 7. Frontend Integration, Strict CSP & Hot-Plug UI

1. **Navigation Entry**: `Plugins` sits directly below `New Thread` in the left sidebar, showing installed count and an available-update indicator. Clicking switches the main workspace to `PluginMarketplacePage` (hiding the right drawer and restoring it on exit).
2. **Real-Time Hot Plugging**: `@braid/client-runtime` listens to `ServerEvent::PluginsChanged` and re-fetches `/api/plugins`. React views derive active UI slots from the live store—enabling, disabling, updating, rolling back, or uninstalling a plugin immediately mounts or removes its UI slots without page reload or host restart.
3. **Strict CSP Compliance (`script-src 'self'`)**:
   - Plugins never inject arbitrary remote scripts or inline JS into the Braid workbench DOM.
   - `sandboxed-ui` and `sidecar` panels emit declarative `PluginUiTreeNode` structures covering the full primitive set in 3.4 (`stack`, `row`, `card`, `section`, `tabs`, `grid`, `divider`, `text`, `badge`, `kv`, `callout`, `code`, `list`, `table`, `empty_state`, `input`, `textarea`, `select`, `switch`, `checkbox`, `button`), which Braid's `PluginComponentsRenderer` renders with native Braid React components and OKLCH theme tokens. Unknown primitives degrade safely; `panels[].ui` only accepts `components`, and `ui: "html"` is rejected by strict validation.
4. **Standard Workbench Slots**:

| Slot | Source | Mount mechanism |
| --- | --- | --- |
| `settings.section` | `contributes.settingsSections`, or an implicit entry from `contributes.settings` | Settings dialog `Plugins` group; category id `plugin:<qualified_key>:<section_id>` (implicit `plugin:<qualified_key>`); renders `form`, `panel`, or `hybrid`, mounting `panel.render` with `surface: "settings_section"` and the selected scope. |
| `workbench.tabs` | `contributes.panels` | Dynamic right-hand workbench tabs; generic `plugin_panel` tabs mount `PluginPanelView` for one panel alongside specialized tabs. |
| `command.palette` | `contributes.commands` entries with `palette` in `surfaces` | Palette entries invoke `POST /api/plugins/{key}/commands/{command_id}` through the command route; declarative actions navigate directly. |
| `thread.actions` | `contributes.commands` entries with `thread_actions` in `surfaces` | Thread header actions; invocation sends `project_id` and `thread_id`. |
| `session.context` | installed plugins from the live plugin store, plus `contributes.commands` entries with `session_context` in `surfaces` nested under their plugin | Session context panel compact `Plugins` row (configurable in the panel customize popover, hidden with no installed plugins); hovering or focusing opens a portal list with each plugin and its commands, and clicking a plugin icon opens that plugin's primary settings page; command invocation sends `project_id` and `thread_id`. |
| `composer.mentions` | `contributes.composerMentions` aggregated from enabled plugins | Merged into the composer `@` mention menu (`@scout`, `@implementer`, `@reviewer`, `@orchestrator`, `@feature-flow`, `@review-gate`, `@parallel-implement`, …), deduplicated in contribution order. |
| `sidebar.plugins` | live plugin store | Left sidebar `Plugins` entry and `PluginMarketplacePage`. |

There is no generic `timeline.items` plugin-contribution slot in the protocol. Thread timeline Agent Team run cards are host-built-in Agent Team runtime rendering gated by the Agent Team plugin, not a community-declarable plugin contribution slot.

`App` dispatches command responses and controlled navigation: `toast` (or `message`) shows transient feedback, `dialog` opens the native component renderer in a modal dialog, and `close_dialog` dismisses it. `open_settings_section` requires an explicit `section_id` referencing a declared settings section of the same plugin (category `plugin:<qualified_key>:<section_id>`; without it the response is rejected by server validation), forwarding `scope`, `projectId`, and `threadId` into the settings dialog context; `open_panel` opens a right-hand workbench `plugin_panel` tab. Navigation is whitelist-only and cannot target external URLs or another plugin's pages; server-side validation rejects foreign or undeclared targets before the response reaches the frontend. Dialog nodes join the shared Escape stack, and actions rendered inside a plugin dialog are routed back through the owning plugin's panel/command surface rather than executing plugin code in the workbench.

---

## 8. Reference Plugin: `braid.agent-team`

`plugins/agent-team/` (in the external `hengboy/braid-plugins` repository) is the flagship standalone plugin adhering to this standard as a pure Level 3 (`sidecar`) plugin:

1. **Hot-Pluggable Isolation**:
   - When `braid.agent-team` is installed and enabled: Composer Team Agent and Playbook mentions (`@scout`, `@implementer`, `@reviewer`, `@orchestrator`, `@feature-flow`, `@review-gate`, `@parallel-implement`), Timeline Agent Worker cards, Session Context Agent Workers section, Playbooks progress, the Settings `Plugins / Agent Team` section, `agent_team_*` RPC commands and `agent_team_*` MCP tools are all active.
   - When disabled or uninstalled: all UI slots, Composer groups, RPC endpoints and MCP tools deactivate immediately without restarting Braid, while normal main-thread conversations continue uninterrupted.
2. **Automatic Main-Session Feedback**:
   - When a root-level Agent Worker finishes and `auto_feedback_to_lead` is enabled, the host automatically enqueues an idempotent `directed_wake` turn (`wake_key = agent-team-feedback:<worker_id>`) into the parent thread (tail-queued if the Main Session is busy, started immediately if idle) carrying the structured result summary. Results already consumed by `agent_team_wait` suppress the redundant wake.
3. **Built-in `orchestrator` Team Agent**:
   - Built-in Agent `orchestrator` (`can_delegate = true`, `max_child_depth = 1`) carries a multi-stage workflow prompt maintained once in host core that decomposes goals and delegates across `scout`, `implementer` and `reviewer` within the same thread, waits for child results, and synthesizes the final response back to the Main Session.
   - Host-enforced guardrails restrict `orchestrator` to its child subtree, prevent leaf recursion beyond `max_child_depth`, clamp permissions fail-closed, and never expose host admin tokens. Built-in Team Agent prompts are never duplicated in the manifest, plugin or Marketplace.
4. **Pure-Plugin Settings, Playbooks and Overview**:
   - `contributes.settingsSections` declares `{ id: "agent-team", title: "Agent Team", description: "Manage Team Agents, model overrides, collaboration policies and Playbooks.", icon: "users", order: 10, mode: "panel", panelId: "agent-team-settings", scopes: ["global"] }`. The section appears under **Settings → Plugins**, with no scope switcher and no declarative `contributes.settings`; `auto_feedback_to_lead` lives only in the global collaboration policy.
   - `agent-team-settings` is a `sidecar`-served native UI DSL panel (`entry: "ui/settings.json"` is a validated static manifest entry required by manifest validation). It localizes every label through `context.locale`, treats missing `settings:own` in `context.capabilities` as read-only, and renders three tabs: `Team Agents (N)` (default), `协作策略 / Collaboration Policy`, and `Playbooks (N)`. Team Agent cards show model/provider/effort, permission policy, delegation depth, a per-Agent heterogeneous routing avoidance switch (`Upstream + Main`), and the permission matrix note (Team Agents inherit the Main Session permission mode; `@scout`/`@reviewer` default to read-only under Supervised; `@implementer` defaults to `Supervised → isolated_worktree`). Clicking a card opens a draft dialog. Built-in detail dialogs expose only Provider/Model/Reasoning effort/heterogeneous avoidance plus Reset to default/Cancel/Save and never show or accept prompt content; custom detail dialogs add Display name, System prompt, Preview prompt (three code blocks from the current draft with Back to edit), Undo changes and Delete behind a confirmation dialog. The create dialog validates `agent_id` format, built-in Agent/Playbook collisions and reserved mention prefixes, rejects duplicate `agent_id`s, links Provider → Model → Reasoning effort, and upserts through `host.agent_team.agents.upsert`. Heterogeneous switches call `host.agent_team.agents.upsert` with only `agent_id` and `prefer_heterogeneous`. The policy tab edits the four global fields through `host.agent_team.policy.update` (no thread id). The Playbooks tab reads `host.agent_team.playbooks.list` and renders `@feature-flow`, `@review-gate` and `@parallel-implement` stages with their automatic, human-confirm and human-merge gates. Successful mutations issue best-effort `host.ui.invalidate`; cards are bounded with a warning callout rather than exceeding the host's 500-node UI tree limit.
   - `agent-team-overview` (`entry: "ui/panel.json"`) is the read-only overview panel: it shows the global policy summary (four stats), the Team Agents list, Refresh (`agent-team.refresh_agents`), Open settings (Team Agents tab) and Edit policy (policy tab), and reads `host.agent_team.agents.list` and `host.agent_team.policy.get` through the capability-gated bridge; no prompts, runtime state JSON, interaction counts or quick toggles are shown.
   - `contributes.commands` declares `agent-team.open_settings` titled `Agent Team settings...` with a localized description, `icon: "users"`, `surfaces: ["palette", "thread_actions", "session_context"]`, and `action: { "kind": "open_settings_section", "sectionId": "agent-team" }`. The palette, thread actions and session context entries show this declarative command (localized by the host), and invoking it opens `plugin:braid.agent-team:agent-team` on the Team Agents tab without a sidecar round-trip, even without thread/project context. Marketplace `Configure` opens the same section. Disabling or uninstalling the plugin removes the section and all of its slots like any other plugin.
   - Declared capabilities include `thread:read`, `thread:wakeup`, `agent:spawn`, `agent:orchestrate`, `worktree:manage`, `approval:request`, `workspace:read`, `providers:read`, `storage:own`, `settings:own`, `mcp:register`, and `notifications:show`. In `activate`, the sidecar acknowledges only the bridge capabilities it consumes (`agent:orchestrate`, `settings:own`, `providers:read`); the host treats that acknowledgement as the runtime grant for `host.*` calls.
   - `contributes.agents` declares the four built-in Team Agents with contribution metadata only (no duplicated prompts); `contributes.composerMentions` declares `@scout`, `@implementer`, `@reviewer`, `@orchestrator`, `@feature-flow`, `@review-gate` and `@parallel-implement`. `contributes.skills` declares `/orchestrate-task`, `/review-gate` and `/summarize-runs`, and the package `README.md` documents the same surface so the marketplace detail page projects both `contributes.skills` and `readme`.

## 9. Community Plugin Developer Guide

The standard supports three progressive authoring levels. Start at the lowest level that solves the problem; the same manifest, validation, consent, catalog, and UI tree rules apply at every level.

### 9.1 Level 1 — Declarative (0 Lines of Code)

Write only `braid-plugin.json` with `execution: "declarative"`, `engines.braid: ">=0.1.0"`, and `contributes.settings`; optionally add `contributes.settingsSections` for custom titles, icons, ordering, submenus, or scopes.

- If only `contributes.settings` is declared, the host automatically creates a Settings → Plugins entry at `plugin:<qualified_key>` titled with `plugin.name`, using the `blocks` icon and `mode: "form"`.
- You get validation, type-checked persistence (`settings.json` / `secrets.json` overrides, with secret settings isolated), the native settings form (with `control`, `min`/`max`/`step`, `group`, `dependsOn`, `secret`), and a Marketplace `Configure` entry automatically.
- No `main`, no panels, no privileged capabilities, and no runtime process. Commands may use declarative `action` navigation; commands without an action cannot be invoked on a non-sidecar profile.
- Reference official package: `braid-plugins/plugins/quick-prompts` (declarative; `settings`, `settingsSections`, `composerMentions`, and `settings:own`; its command entries are manifest-only declarations without `surfaces`/`action` and therefore are not offered on a host surface).

Minimal shape:

```json
{
  "schema": "braid-plugin",
  "id": "example",
  "publisher": "acme",
  "name": "Example",
  "version": "1.0.0",
  "execution": "declarative",
  "engines": { "braid": ">=0.1.0" },
  "capabilities": ["settings:own"],
  "contributes": {
    "settings": [
      { "key": "tone", "title": "Tone", "type": "string", "default": "concise", "enum": ["concise", "detailed"] }
    ],
    "settingsSections": [
      { "id": "general", "title": "Example", "icon": "sparkles", "mode": "form" }
    ],
    "skills": [
      { "name": "/prompt-review", "description": "Review a draft prompt for clarity and missing constraints." }
    ]
  }
}
```

### 9.2 Level 2 — Sandboxed UI (Mixed Panels)

Add static `ui/*.json` component trees and `execution: "sandboxed-ui"` when you need a read-only or lightly interactive workspace panel beside declarative settings.

- Declare `contributes.panels` with `ui: "components"` and an `entry` file such as `ui/panel.json`. The entry file may be a single node array, an object with `{ title, nodes }`, or a single node object; the host validates it with `sanitize_ui_tree` before rendering.
- Use `contributes.settingsSections` with `mode: "panel"` or `mode: "hybrid"` to render the panel as the settings page or beneath the declarative form. All `entry` files must exist as safe regular files inside the package.
- No plugin JavaScript, HTML, or `ui: "html"` is allowed. Panel actions on a static panel are host-acknowledged and return the static tree again; there is no plugin process or `host.*` bridge, so capabilities such as `storage:own` are declarative consent entries rather than live host calls.
- Reference official package: `braid-plugins/plugins/workspace-notes` (sandboxed-ui; `panels` id `notes-board`, `settingsSections` mode `hybrid`, `settings`).

Example manifest excerpt:

```json
{
  "execution": "sandboxed-ui",
  "engines": { "braid": ">=0.1.0" },
  "capabilities": ["settings:own", "storage:own"],
  "contributes": {
    "panels": [
      { "id": "notes-board", "title": "Workspace Notes", "ui": "components", "entry": "ui/panel.json" }
    ],
    "settingsSections": [
      {
        "id": "workspace-notes",
        "title": "Workspace Notes",
        "icon": "notebook",
        "mode": "hybrid",
        "panelId": "notes-board"
      }
    ]
  }
}
```

### 9.3 Level 3 — Sidecar (Bidirectional Bridge)

Use `execution: "sidecar"` with a `main` entrypoint (executable, `.mjs`, `.js`, or `.sh`) when you need dynamic data, runtime state, sidecar-rendered UI, command handlers, or privileged host bridge access. The sidecar can be written in any language and communicates over full-duplex NDJSON stdio.

- The contract is: accept host requests `activate`, `panel.render`, `panel.action`, `command.invoke`, `deactivate`; return `capabilities_ack` from `activate` as a subset of manifest `capabilities`; handle or ignore `settings.updated` notifications; and optionally issue `host.*` callbacks gated by the acknowledged capabilities.
- Use the native UI DSL for dynamic nodes: `panel.render` returns `{ title, nodes }`, `panel.action` may return a refreshed `nodes` plus `dialog` / `close_dialog` / `toast` / `navigation`. Use `on_change_action_id` for provider → model → reasoning linkage and other form-driven refreshes; use `confirm` on buttons for destructive operations.
- Combine `settingsSections`, `panels`, `commands`, `mcpServers`, `agents` and `skills` in one manifest. Declarative commands with `action` still resolve in the host without a sidecar round-trip; commands without `action` forward to `command.invoke`.
- Privileged capabilities (`agent:spawn`, `agent:orchestrate`, `worktree:manage`, `thread:wakeup`, `approval:request`) require `sidecar`. Non-privileged bridge capabilities (`settings:own`, `storage:own`, `providers:read`, `workspace:read`, `notifications:show`) still require an explicit manifest declaration plus runtime `capabilities_ack`.
- Reference official package: `braid-plugins/plugins/agent-team` (sidecar; localized three-tab `agent-team-settings` panel and read-only `agent-team-overview`, `host.agent_team.agents.*` / `playbooks.list` / `policy.*` host bridge usage, declarative `agent-team.open_settings` command, Team Agents, composer mentions and MCP declaration).

### 9.4 Choosing a Level

| If you need… | Choose |
| --- | --- |
| Only settings values, palette presets, or host-managed declarations | Level 1 `declarative` |
| A static native panel or notes/template board alongside settings | Level 2 `sandboxed-ui` |
| Runtime data, dynamic UI trees, command handlers, external processes, or `host.*` host services | Level 3 `sidecar` |
| Only static data packs with no executable behavior | `data` |

### 9.5 Publishing Self-Check Checklist

- [ ] `braid plugin validate <path>` exits 0 with `valid: true` and no failing checks (`manifest_strict`, `identity`, `version_semver`, `engine_host`, `execution_guards`, `main_entry`, `panel_entries`, `settings`, `settings_sections`, `contributions`, `tree_safety_hash`).
- [ ] For official plugins, files are committed before running `braid plugin release-entry <dir>`; the catalog release pins the full `commit` and matching `contentHash`, `execution` and `capabilities`; `braid plugin validate braid-catalog.json` exits 0. Official entries use publisher `braid` and the Git source `https://github.com/hengboy/braid-plugins.git` at `main`.
- [ ] `contributes.skills` has at most 32 unique entries; each `name` matches `^/[a-z0-9][a-z0-9-]{1,47}$`; each `description` is non-empty and ≤ 240 characters; skill objects contain no unknown fields.
- [ ] Optional package `README.md` at the package root is a regular non-symlink UTF-8 file of at most 64 KiB (65536 bytes) so the detail page can project `readme` (CRLF normalized to LF, trimmed).
- [ ] `engines.braid` is `>=0.1.0` (satisfied by the running host `CARGO_PKG_VERSION`); `version` is valid SemVer.
- [ ] Manifest keys use `camelCase` (`settingsSections`, `panelId`, `sectionId`, `dependsOn`, …) and unknown keys are not present; `schema` is `"braid-plugin"`; identity matches `^[a-z0-9][a-z0-9-]{1,47}$`.
- [ ] Package contains at most 2,000 files and 50 MiB uncompressed, has no symlinks or traversal, `main` exists only for `sidecar` as an executable or `.mjs`/`.js`/`.sh` inside the package, and every panel `ui` is `"components"` with an existing relative `entry`.
- [ ] Capabilities are minimal and use only the 12-token closed enum (including `agent:orchestrate` for Agent Team orchestration); privileged capabilities are declared only on `sidecar`; the sidecar's `capabilities_ack` is a subset of manifest capabilities.
- [ ] Settings sections use valid fields (unique `id`, title ≤ 48, description ≤ 200, `order` 0–1000, `parentId` at most 2 levels, valid mode/`panelId`/`settingKeys`, `scopes` subset, ≤ 16 keywords of 1–32 chars) and icons/commands use only the 24 controlled icon tokens.
- [ ] Catalog release records `version`, full 40-character `commit`, the deterministic `contentHash` computed by `hash_plugin_tree` (sorted relative paths excluding `.git`, domain `braid-plugin-tree\0`, `<path_len>\0<path>\0<byte_len>\0<bytes>` framing into SHA-256), `execution`, `minimumBraid: "0.1.0"`, optional `changelog`, and `capabilities` matching the manifest; every release requires both `commit` and `contentHash`, and newer releases are kept first so release notes show newest-first.
- [ ] Consent expectations are clear: sorted capabilities + execution + `main` presence + contentHash form `consent_fingerprint`; adding any capability (including `providers:read`) or raising execution triggers `access_growth` (HTTP 409 unless `approve_access_growth: true`), while adding settings sections/form fields does not.
- [ ] Every returned UI tree respects `sanitize_ui_tree`: depth ≤ 32 (renderer fallback 64), ≤ 500 nodes, ≤ 64 KiB per rendered string field (node `text`/`value`/`label`/`description`/`error`/`placeholder`/`custom_placeholder`/`icon`/`tone`, option `label`/`description`, table column `key`/`label`, table row cells, suggestions entries, dialog `title`/`description`, toast `message`/`tone`, confirm `title`/`message`/`confirm_label`/`cancel_label`), ≤ 32 table columns, ≤ 200 table rows, ≤ 100 suggestions, ≤ 200 selector options, action ids matching `^[a-z0-9][a-z0-9._:-]{1,63}$`, and navigation targets only same-plugin declared sections/panels.
- [ ] No plugin HTML/JS is injected anywhere (strict CSP `script-src 'self'`); dialogs use native `PluginUiDialog` nodes; static panels use only the component DSL.
- [ ] Sidecar protocol smoke passes for your package: `activate` returns a valid `capabilities_ack`, `panel.render`/`panel.action`/`command.invoke` return bounded trees and responses, `deactivate` exits cleanly within the grace window, and capability-denied `host.*` calls return `-32003` `capability_denied`.
- [ ] Repository gates pass: `pnpm verify:fast`, `cargo test -p braid-plugins`, plus your own manifest validation and sidecar protocol smoke run.
