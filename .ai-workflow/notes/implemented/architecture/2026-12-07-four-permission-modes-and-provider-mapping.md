# Agent Note: Four permission modes and provider-derived mappings

Status: implemented

English | [中文](2026-12-07-four-permission-modes-and-provider-mapping.zh.md)

## Problem

A thread's permission posture was a two-value flag: either every tool paused for approval or nothing did. Installed harnesses do not fit that pair. Codex separates an approval policy from a sandbox, Claude Code has its own `acceptEdits` and `auto` policies beside a full bypass, and OpenCode evaluates ordered permission rules, so a two-value flag either hid a usable posture behind full access or escalated an operator who only wanted edits accepted. A client also had no way to learn which postures a given provider can honour, so it could offer a value the provider would silently ignore.

## Decision

The wire carries four modes and every provider advertises the subset it can actually enforce, with the supervised path as the universal fallback.

- `PermissionMode` in `crates/braid-protocol` holds `supervised` (`supervised`), `auto_accept_edits` (`auto_accept_edits`), `auto` (`auto`) and `full_access` (`full_access`), and the shared `wire_enum!` macro keeps `Unknown` as the forward-compatible fallback so any other string deserializes without failing. `ProviderCapabilities.permission_modes` is a defaulted `Vec<PermissionMode>`: a peer that predates the field sends nothing, and an empty list means only `supervised` and `full_access`, the pair every adapter could honour before the field existed.
- Codex maps the mode onto an approval policy and a sandbox together. Supervised and auto-accept edits use `untrusted` as the approval policy, because `on-request` lets the model run commands without ever raising an approval request; the sandbox is `read-only` for supervised and `workspace-write` for auto-accept edits and auto. Auto uses `on-request` with `workspace-write`, and full access uses `never` with `danger-full-access`. Plan interaction keeps the sandbox `read-only` whatever the mode, so plan turns never write.
- Claude Code appends its own flags: `--permission-mode manual` with `--permission-prompts host` for supervised, `acceptEdits` with the same host prompts for auto-accept edits, `auto` for auto, and `--dangerously-skip-permissions` for full access. A plan turn always sends `--permission-mode plan` and adds host prompts unless the mode is full access, where it pairs the plan mode with `--allow-dangerously-skip-permissions` instead of host prompts; that flag still prompts before taking effect. `Unknown` takes the supervised branch.
- OpenCode sends an ordered permission ruleset whose last matching rule wins: one catch-all `ask` for supervised, a catch-all `ask` followed by an `edit` allow for auto-accept edits, and one allow-all rule for full access. It advertises supervised, auto-accept edits and full access, so `auto` never reaches it.
- ACP and the `claude_sdk` bridge advertise supervised and full access only. ACP answers its own permission request with `allow_once` at full access and routes every other mode through the host approval path; the bridge carries the same two modes to the SDK's `canUseTool` callback.
- Every unknown, empty or unsupported selection degrades to supervised in the host and in the client, so a cloud or future provider that declares nothing never receives a value it might treat as an escalation. Quick Action configuration in `braid_core::trust` stays clamped to supervised whatever `.braid/config.toml` declares, and a clamp is reported as a `TrustWarning` rather than being applied silently.
- `src/features/thread/permissionModes.ts` is the single composer table. `PERMISSION_MODE_OPTIONS` fixes the display order, copy and `Lock`, `PenLine`, `Shield` and `ShieldOff` icons; `supportedPermissionModes` filters a provider's declaration into that order and falls back to supervised plus full access when the declaration is absent, empty or fully unrecognized; `normalizePermissionMode` returns supervised for any stored or requested mode the active provider does not support; and `permissionModeDisabledReason` explains each unsupported segment. The `Permissions` popover shows the four segments as one aligned icon row with a single detail block below for the hovered, focused or selected mode; an unsupported segment stays focusable with `aria-disabled="true"` but refuses click, `Enter` and `Space`, a fallback notice explains an unsupported stored mode, and the composer submits the already-normalized value, so switching providers cannot forward a mode the new provider never advertised. There is no Plan mode switch and no `· Plan` suffix: `InteractionMode` stays on the wire and every submission still sends `interaction_mode: "normal"`.

## Alternatives considered

- Carrying permission as two client-side booleans, such as "auto approve" and "skip prompts": declined because a boolean pair has no stable persisted value, no `Unknown` fallback for a newer peer and no way to name a posture per provider.
- Keeping the two modes and adding client-side toggles that map onto provider flags: declined because the operator needs four named postures that survive persistence and a provider switch, and because the mapping would live in the client where the host cannot enforce it.
- Letting each provider declare a free-form permission string that the client echoes back: declined because an unknown string would reach a provider as-is, so a typo or a newer peer's value could silently widen access instead of falling back to supervised.

## Consequences

- A stored new mode renders as `Unknown` on an older build, which displays and submits supervised, so a downgraded client never escalates a thread it cannot name.
- A provider that adds or removes a posture only changes its own `permission_modes` declaration; the composer derives its control from that list and needs no per-provider branch.
- The four modes are not equally available: `auto` exists only on Codex and Claude Code, and the composer shows three options on OpenCode and two on ACP or the bridge.
- The trust ceiling is unchanged and independent of the thread mode: repository-declared Quick Action privileges are still clamped to supervised, so a permissive thread posture never widens a repository's Quick Actions. That clamp stays owned by [Worktree isolation, undoable checkpoints, action trust and isolated review channels](2026-11-26-worktree-checkpoint-trust-and-review-channels.md), which remains active and is only reused here.
- Plan interaction stays a wire-level turn shape that overrides the sandbox on both Codex and Claude Code, so a full-access permission mode still cannot write during a plan turn, while the workbench offers no Plan control.
