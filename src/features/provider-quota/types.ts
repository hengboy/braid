import type { ProviderQuotasResponse } from "@braid/protocol-ts";

/** Host HTTP surface the quota feature reads; absent on older hosts. */
export type ProviderQuotaHttp = {
  getProviderQuotas?: () => Promise<ProviderQuotasResponse>;
  refreshProviderQuotas?: (
    providerId?: string,
  ) => Promise<ProviderQuotasResponse>;
};

export type CanonicalQuotaProviderId =
  | "claude"
  | "codex"
  | "opencode"
  | "antigravity";

/**
 * Maps a provider id onto the canonical quota source it belongs to. Only the
 * four known CLI families have official plan quota; every other id stays null.
 */
export function canonicalQuotaProviderId(
  providerId: string,
): CanonicalQuotaProviderId | null {
  const id = providerId.trim().toLowerCase();
  if (id.startsWith("claude")) {
    return "claude";
  }
  if (id.startsWith("codex")) {
    return "codex";
  }
  if (id.startsWith("opencode")) {
    return "opencode";
  }
  if (id.startsWith("antigravity") || id === "agy") {
    return "antigravity";
  }
  return null;
}
