import { describe, expect, it } from "vitest";
import { agentBrand } from "@/components/agentic/agent-logo";
import { providerFallbackName } from "@/lib/providers";

describe("providerFallbackName", () => {
  it("names the built-in providers", () => {
    expect(providerFallbackName("codex")).toBe("Codex");
    expect(providerFallbackName("claude")).toBe("Claude Code");
    expect(providerFallbackName("claude_sdk")).toBe("Claude SDK");
    expect(providerFallbackName("opencode")).toBe("OpenCode");
    expect(providerFallbackName("antigravity")).toBe("Antigravity");
  });

  it("keeps an unknown provider id readable", () => {
    expect(providerFallbackName("acp-agent")).toBe("acp-agent");
  });

  it("maps Antigravity provider ids to the antigravity brand", () => {
    expect(agentBrand("antigravity")).toBe("antigravity");
    expect(agentBrand("antigravity-pro")).toBe("antigravity");
    expect(agentBrand("agy")).toBe("antigravity");
  });
});
