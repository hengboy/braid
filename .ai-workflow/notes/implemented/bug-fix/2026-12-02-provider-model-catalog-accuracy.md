# Agent Note: Provider model catalog accuracy and picker-triggered refresh

Status: implemented

English | [中文](2026-12-02-provider-model-catalog-accuracy.zh.md)

## Problem

The model picker for Codex, Claude Code and OpenCode drifted from the models each installed CLI can actually use. OpenCode's first non-empty `/api/model` answer can be a transient auto-detected catalog published before the configured providers finish loading; Claude alias rows dropped the resolved version, so distinct versions looked alike; Codex discovery read only the first `model/list` page and otherwise returned static ids that ignored the CLI's configured model; and every provider was discovered once when the host started, so a configuration change only appeared after a host restart. The picker had to show the same usable catalog as the CLIs and reflect provider configuration changes without changing thread dispatch, favorites or the selected provider, model and effort.

## Decision

Provider discovery treats each installed CLI as the catalog authority, and the workbench refreshes the cached catalog when the model picker opens.

- OpenCode reads `GET /api/model` until two consecutive non-empty responses are identical inside the unchanged 4 s catalog window, because a fresh server first returns an empty array and then a transient auto-detected set. A row is kept only when it is itself enabled and, when `GET /api/provider` answers, its provider is enabled: enablement comes from that provider's `activation == "enabled"`, and a plain `enabled` flag counts only when no `activation` field is present. The provider's `models` object is an optional additional restriction — present, even empty, it admits only the ids it lists, while its absence admits every model the server lists for that provider — so an answer that only reports activation never removes a provider's rows. An answer with no provider `data` array, an empty one, or a failing or unparseable read yields no snapshot and leaves the stable catalog unfiltered; a snapshot with no model map at all that would remove every row also keeps the settled catalog unfiltered, because such a result cannot be told apart from an activation snapshot describing a different catalog, while an explicit model map stays authoritative and may legitimately exclude every row. An unsettled catalog returns the neutral `opencode/default` descriptor, and endpoint resolution keeps its separate connect timeout.
- Claude labels derive a capitalized family and dotted version from `resolvedModel`, so `claude-sonnet-5-5` renders as `Sonnet 5.5`, while the resolved id remains the descriptor and dispatched model. An id with no parseable family-and-version keeps the CLI display name, and a custom display name that already contains the parsed version is preserved without a duplicate suffix.
- Codex follows every `model/list` page through `nextCursor` under a bounded page count, deduplicating both repeated cursors and repeated model ids. When no page yields a row it reads `config/read` and builds one descriptor from the configured model and reasoning effort; only a failed or empty configuration read produces the neutral `codex/default`, whose descriptor carries no efforts and whose turn omits model and effort so the CLI applies its own default.
- `ProviderRegistry::refresh` is a dyn-compatible boxed-future default that returns cached summaries, so a registry without a probe path still answers. `AdapterRegistry` overrides it to re-discover at most once per fixed 30 s interval under one serialized probe that re-checks freshness after acquiring the lock; `provider_refresh` is answered on the control channel, off the serialized runtime command path, with `ProviderRefreshResult { providers }`. The command is additive `braid.v1` and does not change the protocol version.
- Opening the model popover requests `provider_refresh` and replaces only the issuing host's `available_providers` in its stored descriptor, after validating the provider-summary shape. A rejected, malformed or older-host answer, and a response that arrives after a host switch, leave the current catalog untouched; refreshing or cancelling never changes a thread's provider, model or effort, existing favorites or the id a selection dispatches.

## Alternatives considered

- A fixed startup delay before reading the OpenCode catalog: declined because the wait is load-dependent and would slow every startup instead of only the transition.
- Filtering the OpenCode catalog by enabled providers alone: declined because a transient `/api/provider` can already list `opencode` before the configured `gateway` provider loads, so the filter cannot be the primary guard.
- A hardcoded Claude family-to-version map: declined because the CLI already reports `resolvedModel` and installed versions change without a Braid release.
- Parsing `~/.codex/config.toml` directly: declined because `config/read` applies the CLI's own `CODEX_HOME` and resolution behavior, and a second parser would drift from it.
- A manual refresh button or a background polling loop: declined because the requested outcome is a current picker without a restart, and an open-triggered refresh over a throttled server cache keeps the common path cheap.

## Consequences

- The catalog now matches what the installed CLI can select, and a configuration change appears the next time the picker opens after the 30 s cache interval, at the cost of one extra provider read and one additional stable-catalog poll per OpenCode discovery.
- A refresh is best-effort: a host that predates the method, a malformed answer or a failed probe leaves the last good catalog in place, so the picker stays usable with stale data rather than empty.
- Probes are read-only, reuse the existing adapter instances and are serialized, so an overlapping refresh cannot mutate turn state or duplicate a subprocess probe.
- The change is additive and reversible with no schema migration: the RPC payload and the sentinel descriptor are the only new surface, an older host rejects the method harmlessly, and a rollback must re-point any thread persisted with `codex/default`.
- The excluded-provider guarantee depends on the optional `/api/provider` read; without it the two-identical-read rule still rejects the transient catalog but cannot verify provider enablement, so an OpenCode server that omits that route gets the stable catalog only.