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
    default:
      return providerId;
  }
}
