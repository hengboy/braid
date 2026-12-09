import { describe, expect, it } from "vitest";
import { describeError, failureOf } from "@/lib/errors";

describe("describeError", () => {
  it("prefers an Error message", () => {
    expect(describeError(new Error("socket closed"))).toBe("socket closed");
  });

  it("reads the message of a bare failure payload", () => {
    expect(describeError({ message: "denied" })).toBe("denied");
  });

  it("falls back to the caller's copy before stringifying the value", () => {
    expect(describeError({}, "The request failed.")).toBe(
      "The request failed.",
    );
    expect(describeError("plain text")).toBe("plain text");
  });
});

describe("failureOf", () => {
  it("returns null for a result that carries no failure", () => {
    expect(failureOf({ ok: true, data: { thread_id: "thread-1" } })).toBeNull();
    expect(failureOf(null)).toBeNull();
  });

  it("reads a nested message before its code", () => {
    expect(
      failureOf({ ok: false, error: { code: "denied", message: "no" } }),
    ).toBe("no");
    expect(failureOf({ error: { code: "denied" } })).toBe("denied");
  });

  it("names a rejection that carries no detail", () => {
    expect(failureOf({ status: "failed" })).toBe(
      "The host rejected the command.",
    );
  });
});
