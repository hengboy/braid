import { describe, expect, it } from "vitest";
import { asRecord, isRecord } from "../src/record";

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

describe("asRecord", () => {
  it("returns the same object for a plain JSON object", () => {
    const value = { ok: true, data: { id: "thread-1" } };
    expect(asRecord(value)).toBe(value);
  });

  it("rejects every value that is not a JSON object", () => {
    for (const value of [null, undefined, "text", 1, true, [], [1, 2]]) {
      expect(asRecord(value)).toBeNull();
    }
  });

  it("keeps a member readable after narrowing", () => {
    expect(asRecord({ message: "denied" })?.message).toBe("denied");
  });
});
