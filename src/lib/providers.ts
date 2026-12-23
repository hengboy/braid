import type { ProviderSummary } from "@braid/protocol-ts";

/** Trimmed provider display name with the stable provider id fallback. */
export function providerLabel(provider: ProviderSummary): string {
  return provider.display_name.trim() || provider.provider_id;
}

/**
 * Display name for a provider that did not advertise one.
 *
 * Provider summaries normally carry `display_name`; a row from an older peer
 * or a failed probe may not. Both the provider settings panel and the update
 * center name those rows here so the same id always reads the same way.
 */
export function providerFallbackName(providerId: string): string {
  switch (providerId) {
    case "codex":
      return "Codex";
    case "claude":
      return "Claude Code";
    case "claude_sdk":
      return "Claude SDK";
    case "opencode":
      return "OpenCode";
    case "antigravity":
      return "Antigravity";
    case "gemini":
    case "gemini-cli":
      return "Gemini CLI";
    case "cursor":
    case "cursor-agent":
      return "Cursor";
    case "qwen":
    case "qwen-code":
      return "Qwen Code";
    case "kimi":
    case "kimi-cli":
    case "moonshot":
      return "Kimi CLI";
    case "github-copilot":
      return "GitHub Copilot";
    case "amp":
      return "Amp";
    case "sourcegraph":
      return "Sourcegraph";
    case "cline":
      return "Cline";
    case "windsurf":
      return "Windsurf";
    case "zed":
      return "Zed";
    case "trae":
      return "Trae";
    default:
      return providerId;
  }
}
