import { describe, expect, it } from "vitest";
import { originRejectionHint } from "../remote-hosts";

describe("remote host origin rejection guidance", () => {
  it("names the app origin and the exact config action", () => {
    const hint = originRejectionHint("app://braid");
    expect(hint).toContain("app://braid");
    expect(hint).toContain("allowed_origins");
    expect(hint).toContain("config.toml");
    expect(hint).toContain("restart");
  });

  it("does not embed credentials or arbitrary text", () => {
    const hint = originRejectionHint("app://braid");
    expect(hint).not.toContain("token");
  });
});
