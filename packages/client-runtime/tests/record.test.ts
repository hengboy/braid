import { describe, expect, it } from "vitest";
import { isRecord } from "../src/record";

describe("isRecord", () => {
  it("accepts a plain JSON object", () => {
    const value = { type: "snapshot", sequence: 1 };
    expect(isRecord(value)).toBe(true);
  });

  it("rejects every value that is not a JSON object", () => {
    for (const value of [null, undefined, "text", 1, true, [], [1, 2]]) {
      expect(isRecord(value)).toBe(false);
    }
  });
});
