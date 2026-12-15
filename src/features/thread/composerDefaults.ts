import type { ComposerDefaultPreferences } from "@braid/client-runtime";
import type { ProviderSummary } from "@braid/protocol-ts";
import {
  normalizePermissionMode,
  type SupportedPermissionMode,
  supportedPermissionModes,
} from "./permissionModes";

/** One concrete composer posture the next draft starts from. */
export type ResolvedComposerDefaults = {
  providerId: string;
  modelId: string;
  reasoningEffort: string | null;
  permissionMode: SupportedPermissionMode;
};

/**
 * Whether a provider's `models` is its real catalog. A provider that reported
 * its neutral placeholder, or no models at all, cannot prove that a remembered
 * model was retired, so its list is treated as unverified.
 */
function catalogIsAuthoritative(
  provider: ProviderSummary | undefined,
): boolean {
  return (
    provider !== undefined &&
    provider.catalog_is_authoritative !== false &&
    provider.models.length > 0
  );
}

/**
 * Resolves the posture a fresh conversation starts from. A stored pick survives
 * only while the host can still vouch for it, in this order: the provider when
 * it is still listed (else the first ready provider, else the first offered),
 * the model when the resolved provider lists it (else that provider's first
 * model), a stored effort or `null` only when the resolved model is the stored
 * one and the catalog is unverified or the model accepts that raw effort (else
 * the resolved model's own default), and the permission mode clamped to the
 * provider's declared modes.
 *
 * A placeholder or empty catalog is not proof of retirement: it only says the
 * host has not verified its own list, so an unverified provider keeps the
 * stored model id and effort instead of replacing the remembered posture. Only
 * an authoritative catalog that genuinely omits the stored model falls back to
 * the first offered model.
 */
export function resolveComposerDefaults(
  stored: ComposerDefaultPreferences | undefined,
  providers: readonly ProviderSummary[],
): ResolvedComposerDefaults {
  const storedProvider = stored?.providerId
    ? providers.find((provider) => provider.provider_id === stored.providerId)
    : undefined;
  const provider =
    storedProvider ??
    providers.find((candidate) => candidate.health.status === "ready") ??
    providers[0];
  const authoritative = catalogIsAuthoritative(provider);
  const storedModel = stored?.modelId
    ? provider?.models.find((model) => model.model_id === stored.modelId)
    : undefined;
  // An unverified catalog keeps the stored id; only an authoritative list may
  // substitute its first model for one the host no longer offers.
  const model =
    storedModel ??
    (stored?.modelId && !authoritative ? undefined : provider?.models[0]);
  const modelId = model?.model_id ?? stored?.modelId ?? "";
  const reasoningSupported =
    provider?.capabilities.supports_reasoning_effort !== false;
  const keepsStoredEffort =
    stored?.reasoningEffort !== undefined &&
    modelId === stored?.modelId &&
    (!authoritative ||
      stored.reasoningEffort === null ||
      (reasoningSupported &&
        (model?.reasoning_efforts.includes(stored.reasoningEffort) ?? false)));
  let reasoningEffort: string | null;
  if (!reasoningSupported) {
    reasoningEffort = null;
  } else if (keepsStoredEffort) {
    reasoningEffort = stored?.reasoningEffort ?? null;
  } else {
    reasoningEffort = model?.default_reasoning_effort ?? null;
  }
  return {
    providerId: provider?.provider_id ?? stored?.providerId ?? "codex",
    modelId,
    reasoningEffort,
    permissionMode: normalizePermissionMode(
      stored?.permissionMode,
      supportedPermissionModes(provider?.capabilities.permission_modes),
    ),
  };
}
