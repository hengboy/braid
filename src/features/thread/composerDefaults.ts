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
 * Resolves the posture a fresh conversation starts from. A stored pick survives
 * only while the host still offers it, in this order: the provider when it is
 * still listed (else the first ready provider, else the first offered), the
 * model when the resolved provider lists it (else that provider's first model),
 * a stored effort or `null` only when both the provider and the model are the
 * stored ones and the model accepts that raw effort (else the resolved model's
 * own default), and the permission mode clamped to the provider's declared
 * modes.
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
  const storedModel = stored?.modelId
    ? provider?.models.find((model) => model.model_id === stored.modelId)
    : undefined;
  const model = storedModel ?? provider?.models[0];
  const reasoningSupported =
    provider?.capabilities.supports_reasoning_effort !== false;
  const keepsStoredEffort =
    Boolean(storedProvider && storedModel) &&
    stored?.reasoningEffort !== undefined &&
    (stored.reasoningEffort === null ||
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
    modelId: model?.model_id ?? stored?.modelId ?? "",
    reasoningEffort,
    permissionMode: normalizePermissionMode(
      stored?.permissionMode,
      supportedPermissionModes(provider?.capabilities.permission_modes),
    ),
  };
}
