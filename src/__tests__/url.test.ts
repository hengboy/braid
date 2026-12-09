import { describe, expect, it } from "vitest";
import { isHttpUrl } from "@/lib/url";

describe("isHttpUrl", () => {
  it("accepts absolute http and https URLs", () => {
    expect(isHttpUrl("http://example.com/a")).toBe(true);
    expect(isHttpUrl("https://example.com")).toBe(true);
  });

  it("rejects every other scheme and unparseable text", () => {
    for (const raw of [
      "javascript:alert(1)",
      "data:text/html,x",
      "ftp://example.com",
      "/relative/path",
      "example.com",
      "",
    ]) {
      expect(isHttpUrl(raw)).toBe(false);
    }
  });
});
