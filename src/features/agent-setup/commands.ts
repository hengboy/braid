import type { ProviderHealthStatus, ProviderSummary } from "@braid/protocol-ts";
import { providerFallbackName } from "@/lib/providers";

/** Preview order for the first-class agents the first-run guide leads with. */
export const FIRST_CLASS_PROVIDER_ORDER = [
  "claude",
  "codex",
  "opencode",
  "antigravity",
] as const;

/** Detection-only setup guidance for each first-class agent CLI. */
export type AgentSetupCommand = {
  install: string;
  login: string;
  hint?: string;
};

export const AGENT_SETUP_COMMANDS: Record<string, AgentSetupCommand> = {
  claude: {
    install: "npm install -g @anthropic-ai/claude-code",
    login: "claude auth login",
  },
  codex: {
    install: "npm install -g @openai/codex",
    login: "codex login",
  },
  opencode: {
    install: "npm install -g opencode-ai",
    login: "opencode auth login",
  },
  antigravity: {
    install: "npm install -g @google/antigravity",
    login: "agy",
    hint: "Run agy and sign in.",
  },
};

export function providerDisplayName(
  provider: Pick<ProviderSummary, "provider_id" | "display_name">,
): string {
  return provider.display_name || providerFallbackName(provider.provider_id);
}

export function isFirstClassProvider(providerId: string): boolean {
  return (FIRST_CLASS_PROVIDER_ORDER as readonly string[]).includes(providerId);
}

export function providerHealthLabel(status: ProviderHealthStatus): string {
  switch (status) {
    case "ready":
      return "Ready";
    case "unauthenticated":
      return "Sign in";
    case "not_installed":
      return "Not installed";
    case "error":
      return "Error";
    default:
      return "Checking…";
  }
}

export function providerSetupActionLabel(status: ProviderHealthStatus): string {
  switch (status) {
    case "unauthenticated":
      return "Sign in";
    case "not_installed":
      return "Set up";
    case "error":
      return "Details";
    default:
      return "Checking…";
  }
}
