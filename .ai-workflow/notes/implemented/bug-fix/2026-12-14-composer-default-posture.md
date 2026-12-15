# Agent Note: Composer default posture survives a degraded provider catalog

Status: implemented

English | [中文](2026-12-14-composer-default-posture.zh.md)

## Problem

A host whose managed provider server cannot be read publishes a degraded model catalog: the adapter's neutral placeholder (`opencode/default`, `codex/default` or `antigravity/default`), or no models after a failed listing. On 2026-12-14 the workbench resolved the remembered `gateway/deepseek-v4.1-flash` and `high` against such a catalog, replaced them with the placeholder and its default `medium`, and created a new thread with that posture. The real catalog arrived later without any notification, so the operator had to reopen the model picker; the threadless New Thread draft also kept the posture of an earlier draft, and a remembered effort was hidden while the active model could not be resolved.

## Decision

A provider catalog is authoritative only when the provider is present with a non-empty model list and the new `ProviderSummary.catalog_is_authoritative` field is not false. A peer that omits the field decodes as true, and a locally built `ProviderSummary::default()` also starts true.

- Adapters name their neutral placeholder through `ProviderAdapter::placeholder_model_id()`. `AdapterRegistry::discover` marks a summary non-authoritative when the listing returns only that model or fails (publishing an empty model list), and `CATALOG_CACHE_VERSION` 2 rejects pre-flag cache files.
- `resolveComposerDefaults` keeps a remembered model against an empty, placeholder or non-authoritative catalog (and against an empty provider list), and keeps a remembered effort or explicit null when the resolved model is the stored one and either the catalog is non-authoritative or the model lists that raw effort. Only an authoritative catalog retires a stored model to the provider's first model.
- The host re-probes a degraded catalog after startup on a bounded 1/2/4/8/16 s schedule, and a managed server started by a turn or fork bumps a readiness generation that drives the same bounded re-discovery. A non-authoritative probe never overwrites an existing authoritative catalog of an installed provider; only an explicit `NotInstalled` health clears it, and the 30 s refresh throttle applies only when every installed provider is authoritative. Passive discovery never starts a managed server, while the explicit `provider_refresh` path may lazily start one only for an installed provider whose catalog is non-authoritative. The shared `assembly::spawn_catalog_forwarder` used by both the CLI and the desktop shell bumps a discovery generation only when committed summaries change and broadcasts `ServerEvent::ProvidersUpdated { providers }` on the `host:<id>` stream. The client store replaces `descriptor.available_providers` from that event without advancing a thread watermark, and the workbench requests one convergence `provider_refresh` per connection while the catalog is empty, non-authoritative or not ready.
- A fresh draft adopts a later resolved posture while the operator has not changed provider, model, effort or permission in it. The threadless New Thread draft restores only text, attachments and extension picks, while an unstarted conversation row keeps its full unsent draft. A remembered non-empty effort stays visible on the trigger even when the active model is not listed.

## Alternatives considered

- Treating the placeholder id as a client-side naming convention (`<provider>/default`): declined because an explicit wire field makes the invalid state visible to every consumer and lets a future adapter opt out.
- Clearing stored defaults when a model is missing from a non-authoritative catalog: declined because a transient outage would erase a valid choice.
- Host push only, without a convergence refresh: declined because an older host or a missed frame would leave a fresh connection degraded until the picker opened.
- Persisting a separate per-host preference group: declined for this change because it needs a preference-format migration; the unverified-catalog rule covers the reported failure.
- Changing the model-row pick to keep the current effort: declined because the documented contract applies the chosen model's declared default effort, including null when the provider declares none.

## Consequences

- A degraded catalog no longer rewrites a new session's model or effort, and a repaired catalog reaches a connected client without opening the picker.
- During a catalog outage the picker lists only the neutral placeholder (or nothing), so choosing a different model waits for the host's bounded re-probe or a manual refresh, which may start the managed server on demand while the cached catalog is non-authoritative; the remembered posture itself remains selected and submitted.
- Older hosts that omit the field keep their previous behavior, and a placeholder cache written before the fix is rejected by the cache version bump.
- The push is additive `braid.v1`: it replaces only `available_providers` and never advances a thread watermark.
