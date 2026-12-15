import type { ToolCallProgress } from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  aggregateAttributedChangedFiles,
  aggregateChangedFiles,
} from "@/components/agentic/tool-diff";

function fileChangeTool(path: string): ToolCallProgress {
  return {
    tool_call_id: `tc-${path}`,
    name: "edit",
    category: "file_change",
    status: "completed",
    title: `Edit ${path}`,
    input: JSON.stringify({
      file_path: path,
      oldString: "const value = 1;",
      newString: "const value = 2;",
    }),
    output_preview: null,
    blob_sha256: null,
    metadata: {
      files: [{ path, additions: null, deletions: null, diff: null }],
      todos: [],
    },
  };
}

describe("aggregateChangedFiles", () => {
  it("summarises only paths contained in the workspace", () => {
    const files = aggregateChangedFiles(
      [
        fileChangeTool("/work/braid/src/app.ts"),
        fileChangeTool("src/lib.ts"),
        fileChangeTool("/tmp/scratch.ts"),
        fileChangeTool("../outside.ts"),
        fileChangeTool("src/../../outside.ts"),
        fileChangeTool("src/../src/nested/deep.ts"),
      ],
      "/work/braid",
    );

    expect(files.map((file) => file.path)).toEqual([
      "src/app.ts",
      "src/lib.ts",
      "src/../src/nested/deep.ts",
    ]);
  });

  it("falls back to the project root when the worktree path no longer matches", () => {
    const files = aggregateChangedFiles(
      [
        fileChangeTool("/repo/src/app.ts"),
        fileChangeTool("/work/braid/src/lib.ts"),
      ],
      ["/stale-worktree", "/repo", "/work/braid"],
    );

    expect(files.map((file) => file.path)).toEqual([
      "src/app.ts",
      "src/lib.ts",
    ]);
  });

  it("keeps absolute paths when the workspace root is unknown", () => {
    const files = aggregateChangedFiles(
      [fileChangeTool("/tmp/scratch.ts"), fileChangeTool("src/lib.ts")],
      null,
    );

    expect(files.map((file) => file.path)).toEqual([
      "/tmp/scratch.ts",
      "src/lib.ts",
    ]);
  });

  it("treats an empty root list as an unknown workspace", () => {
    const files = aggregateChangedFiles(
      [fileChangeTool("/tmp/scratch.ts")],
      [],
    );

    expect(files.map((file) => file.path)).toEqual(["/tmp/scratch.ts"]);
  });
});

describe("aggregateAttributedChangedFiles", () => {
  it("keeps per-contributor stats for one file", () => {
    const files = aggregateAttributedChangedFiles(
      [fileChangeTool("/repo/src/app.ts"), fileChangeTool("/repo/src/app.ts")],
      ["/repo"],
      { kind: "main", label: "Main", turnOrdinal: 2 },
    );

    expect(files).toHaveLength(1);
    expect(files[0]?.contributors).toHaveLength(1);
    expect(files[0]?.contributors[0]?.editCount).toBe(2);
    expect(files[0]?.contributors[0]?.turnOrdinal).toBe(2);
    expect(files[0]?.editCount).toBe(2);
  });
});
