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

  it("names common ACP providers that advertise no display name", () => {
    expect(providerFallbackName("gemini-cli")).toBe("Gemini CLI");
    expect(providerFallbackName("cursor-agent")).toBe("Cursor");
    expect(providerFallbackName("qwen-code")).toBe("Qwen Code");
    expect(providerFallbackName("kimi-cli")).toBe("Kimi CLI");
    expect(providerFallbackName("moonshot")).toBe("Kimi CLI");
    expect(providerFallbackName("github-copilot")).toBe("GitHub Copilot");
    expect(providerFallbackName("amp")).toBe("Amp");
    expect(providerFallbackName("cline")).toBe("Cline");
    expect(providerFallbackName("windsurf")).toBe("Windsurf");
    expect(providerFallbackName("zed")).toBe("Zed");
    expect(providerFallbackName("trae")).toBe("Trae");
  });

  it("maps Antigravity provider ids to the antigravity brand", () => {
    expect(agentBrand("antigravity")).toBe("antigravity");
    expect(agentBrand("antigravity-pro")).toBe("antigravity");
    expect(agentBrand("agy")).toBe("antigravity");
  });

  it("maps recognized ACP agent ids to their own brand", () => {
    expect(agentBrand("gemini")).toBe("gemini");
    expect(agentBrand("gemini-cli")).toBe("gemini");
    expect(agentBrand("google")).toBe("gemini");
    expect(agentBrand("cursor")).toBe("cursor");
    expect(agentBrand("cursor-agent")).toBe("cursor");
    expect(agentBrand("qwen")).toBe("qwen");
    expect(agentBrand("qwen-code")).toBe("qwen");
    expect(agentBrand("kimi-cli")).toBe("kimi");
    expect(agentBrand("moonshot-ai")).toBe("kimi");
    expect(agentBrand("github-copilot")).toBe("copilot");
    expect(agentBrand("copilot")).toBe("copilot");
    expect(agentBrand("amp")).toBe("amp");
    expect(agentBrand("sourcegraph")).toBe("sourcegraph");
    expect(agentBrand("sourcegraph-amp")).toBe("sourcegraph");
    expect(agentBrand("cline")).toBe("cline");
    expect(agentBrand("windsurf")).toBe("windsurf");
    expect(agentBrand("zed")).toBe("zed");
    expect(agentBrand("trae-agent")).toBe("trae");
    expect(agentBrand("Amp")).toBe("amp");
  });

  it("keeps unknown ACP ids on the generic brand", () => {
    expect(agentBrand("acp-agent")).toBe("generic");
    expect(agentBrand("goose")).toBe("generic");
  });
});
