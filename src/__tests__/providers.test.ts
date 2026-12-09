import { describe, expect, it } from "vitest";
import { providerFallbackName } from "@/lib/providers";

describe("providerFallbackName", () => {
  it("names the built-in providers", () => {
    expect(providerFallbackName("codex")).toBe("Codex");
    expect(providerFallbackName("claude")).toBe("Claude Code");
    expect(providerFallbackName("claude_sdk")).toBe("Claude SDK");
    expect(providerFallbackName("opencode")).toBe("OpenCode");
  });

  it("keeps an unknown provider id readable", () => {
    expect(providerFallbackName("acp-agent")).toBe("acp-agent");
  });
});
