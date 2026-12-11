import type { SubagentItem, SubagentItemKind } from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { buildSubagentSegments } from "../features/thread/subagent-segments";

function item(overrides: Partial<SubagentItem> = {}): SubagentItem {
  return {
    item_id: "item-1",
    ordinal: 0,
    sequence: 0,
    kind: "message",
    text: "",
    text_truncated: false,
    blob_sha256: null,
    created_at: 0,
    ...overrides,
  };
}

describe("buildSubagentSegments", () => {
  it("concatenates mid-word deltas with no separator", () => {
    const segments = buildSubagentSegments([
      item({ item_id: "a", text: "Let me check the reason" }),
      item({ item_id: "b", sequence: 1, text: "innned" }),
      item({ item_id: "c", sequence: 2, text: " projects and" }),
    ]);

    expect(segments).toHaveLength(1);
    expect(segments[0]).toMatchObject({
      kind: "message",
      key: "a",
      text: "Let me check the reasoninnned projects and",
      truncated: false,
    });
  });

  it("keeps leading-space fragments inside the merged run", () => {
    const segments = buildSubagentSegments([
      item({ item_id: "a", text: "Done." }),
      item({ item_id: "b", sequence: 1, text: " Next up" }),
    ]);

    expect(segments).toHaveLength(1);
    expect(segments[0]).toMatchObject({ text: "Done. Next up" });
  });

  it("starts a new segment when the kind changes", () => {
    const segments = buildSubagentSegments([
      item({ item_id: "m1", ordinal: 0, kind: "message", text: "Plan" }),
      item({
        item_id: "m2",
        ordinal: 0,
        sequence: 1,
        kind: "message",
        text: "ning",
      }),
      item({
        item_id: "r1",
        ordinal: 1,
        sequence: 0,
        kind: "reasoning",
        text: "thinking ",
      }),
      item({
        item_id: "r2",
        ordinal: 1,
        sequence: 1,
        kind: "reasoning",
        text: "hard",
      }),
      item({ item_id: "m3", ordinal: 2, kind: "message", text: " done" }),
    ]);

    expect(segments.map((segment) => [segment.kind, segment.key])).toEqual([
      ["message", "m1"],
      ["reasoning", "r1"],
      ["message", "m3"],
    ]);
    expect(segments[0]).toMatchObject({ text: "Planning" });
    expect(segments[1]).toMatchObject({ text: "thinking hard" });
    expect(segments[2]).toMatchObject({ text: " done" });
  });

  it("breaks reasoning runs around tool items", () => {
    const segments = buildSubagentSegments([
      item({ item_id: "r1", ordinal: 0, kind: "reasoning", text: "before" }),
      item({ item_id: "t1", ordinal: 1, kind: "tool", text: "bash ls" }),
      item({ item_id: "r2", ordinal: 2, kind: "reasoning", text: "after" }),
    ]);

    expect(segments.map((segment) => segment.kind)).toEqual([
      "reasoning",
      "tool",
      "reasoning",
    ]);
    expect(segments[0]).toMatchObject({ key: "r1", text: "before" });
    expect(segments[2]).toMatchObject({ key: "r2", text: "after" });
  });

  it("isolates a truncated reasoning item from its neighbours", () => {
    const segments = buildSubagentSegments([
      item({ item_id: "r1", ordinal: 0, kind: "reasoning", text: "start" }),
      item({
        item_id: "r2",
        ordinal: 1,
        kind: "reasoning",
        text: "…cut",
        text_truncated: true,
      }),
      item({ item_id: "r3", ordinal: 2, kind: "reasoning", text: "end" }),
    ]);

    expect(segments.map((segment) => segment.kind)).toEqual([
      "reasoning",
      "reasoning",
      "reasoning",
    ]);
    expect(segments[0]).toMatchObject({
      key: "r1",
      text: "start",
      truncated: false,
    });
    expect(segments[1]).toMatchObject({
      key: "r2",
      text: "…cut",
      truncated: true,
    });
    expect(segments[2]).toMatchObject({
      key: "r3",
      text: "end",
      truncated: false,
    });
  });

  it("sorts by ordinal then sequence without mutating the input", () => {
    const input = [
      item({ item_id: "c", ordinal: 2, text: "!" }),
      item({ item_id: "b", ordinal: 1, sequence: 1, text: " world" }),
      item({ item_id: "a", ordinal: 1, sequence: 0, text: "Hello" }),
    ];
    const before = [...input];

    const segments = buildSubagentSegments(input);

    expect(input).toEqual(before);
    expect(segments.map((segment) => segment.key)).toEqual(["a"]);
    expect(segments[0]).toMatchObject({ text: "Hello world!" });
  });

  it("keeps unknown and fallback kinds as single unknown segments", () => {
    const segments = buildSubagentSegments([
      item({ item_id: "u1", ordinal: 0, kind: "unknown", text: "opaque" }),
      item({
        item_id: "u2",
        ordinal: 1,
        kind: "notice" as unknown as SubagentItemKind,
        text: "fallback",
      }),
    ]);

    expect(segments.map((segment) => [segment.kind, segment.key])).toEqual([
      ["unknown", "u1"],
      ["unknown", "u2"],
    ]);
  });

  it("returns an empty list for empty input", () => {
    expect(buildSubagentSegments([])).toEqual([]);
  });
});
