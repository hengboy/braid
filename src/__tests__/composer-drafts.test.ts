import type { AgentExtensionEntry, AttachmentInfo } from "@braid/protocol-ts";
import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import {
  clearThreadDraft,
  readThreadDraft,
  readThreadInput,
  useThreadDraftIds,
  writeThreadDraft,
  writeThreadInput,
} from "../features/thread/composer-drafts";

const STORAGE_KEY = "braid.composer-drafts";

function attachmentFixture(id = "att-1"): AttachmentInfo {
  return {
    attachment_id: id,
    thread_id: "thread-a",
    name: "notes.txt",
    mime_type: "text/plain",
    size_bytes: 11,
    sha256: "a".repeat(64),
    created_at: 1,
  };
}

function extensionFixture(name = "review"): AgentExtensionEntry {
  return {
    kind: "command",
    name,
    description: "Review code for correctness.",
    source: "project",
    invocation: "/prompts:review",
  };
}

describe("composer drafts", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("notifies only when a conversation gains or loses its draft", () => {
    const { result } = renderHook(() => useThreadDraftIds());
    expect(result.current.size).toBe(0);

    act(() => writeThreadDraft("thread-a", "half"));
    expect(result.current.has("thread-a")).toBe(true);
    const firstSnapshot = result.current;

    act(() => writeThreadDraft("thread-a", "half typed"));
    // Editing the text rewrites the entry without changing the id set.
    expect(result.current).toBe(firstSnapshot);
    expect(readThreadDraft("thread-a")).toBe("half typed");

    act(() => clearThreadDraft("thread-a"));
    expect(result.current.has("thread-a")).toBe(false);
    expect(readThreadDraft("thread-a")).toBe("");
  });

  it("drops a blank draft and ignores malformed storage", () => {
    writeThreadDraft("thread-b", "hello");
    writeThreadDraft("thread-b", "   ");
    expect(readThreadDraft("thread-b")).toBe("");

    localStorage.setItem(STORAGE_KEY, "{not json");
    expect(readThreadDraft("thread-b")).toBe("");

    localStorage.setItem(STORAGE_KEY, JSON.stringify({ "thread-c": 42 }));
    expect(readThreadDraft("thread-c")).toBe("");

    writeThreadDraft("thread-c", "recovered");
    expect(readThreadDraft("thread-c")).toBe("recovered");
  });

  it("round-trips full composer state through localStorage", () => {
    const attachments = [
      attachmentFixture("att-1"),
      attachmentFixture("att-2"),
    ];
    const selectedExtensions = [extensionFixture("review")];
    const input = {
      text: "review this",
      attachments,
      selectedExtensions,
      providerId: "claude",
      modelId: "claude-model-1",
      reasoningEffort: "high",
      permissionMode: "full_access" as const,
    };

    writeThreadInput("thread-full", input);
    // The parsed-from-storage reader sees every field.
    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}");
    expect(stored["thread-full"]).toEqual(input);
    expect(readThreadInput("thread-full")).toEqual(input);
    expect(readThreadDraft("thread-full")).toBe("review this");

    clearThreadDraft("thread-full");
    expect(readThreadInput("thread-full")).toBeUndefined();
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
  });

  it("migrates legacy string entries as text-only drafts", () => {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({ "thread-legacy": "old draft" }),
    );
    expect(readThreadInput("thread-legacy")).toEqual({ text: "old draft" });
    expect(readThreadDraft("thread-legacy")).toBe("old draft");

    // A mixed map keeps legacy strings readable while new writes use objects.
    writeThreadInput("thread-new", {
      text: "new draft",
      attachments: [],
      selectedExtensions: [],
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: null,
      permissionMode: "supervised",
    });
    expect(readThreadInput("thread-legacy")).toEqual({ text: "old draft" });
    expect(readThreadInput("thread-new")?.providerId).toBe("codex");
  });

  it("invalidates malformed fields without crashing or dropping valid content", () => {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        "thread-bad": {
          text: "kept",
          attachments: [
            { attachment_id: "", name: "broken" },
            "not an attachment",
            { attachment_id: "att-stale" },
          ],
          selectedExtensions: [
            { kind: "skill", name: "missing-invocation" },
            {
              kind: "bogus",
              name: "odd",
              description: 7,
              source: "bogus",
              invocation: "$odd",
            },
          ],
          providerId: 12,
          modelId: ["not", "a", "string"],
          reasoningEffort: { value: "high" },
          permissionMode: "root",
        },
        "thread-empty": {
          text: "   ",
          attachments: [],
          permissionMode: "auto",
        },
        "thread-array": [1, 2, 3],
      }),
    );

    const draft = readThreadInput("thread-bad");
    expect(draft?.text).toBe("kept");
    expect(draft?.attachments).toEqual([
      expect.objectContaining({
        attachment_id: "att-stale",
        name: "att-stale",
        mime_type: "application/octet-stream",
      }),
    ]);
    expect(draft?.selectedExtensions).toEqual([
      {
        kind: "unknown",
        name: "odd",
        description: "",
        source: "unknown",
        invocation: "$odd",
      },
    ]);
    expect(draft?.providerId).toBeUndefined();
    expect(draft?.modelId).toBeUndefined();
    expect(draft?.reasoningEffort).toBeUndefined();
    expect(draft?.permissionMode).toBeUndefined();

    expect(readThreadInput("thread-empty")).toBeUndefined();
    expect(readThreadInput("thread-array")).toBeUndefined();

    localStorage.setItem(STORAGE_KEY, "not json");
    expect(readThreadInput("thread-bad")).toBeUndefined();
  });

  it("marks attachment and extension drafts in the sidebar id set", () => {
    const { result } = renderHook(() => useThreadDraftIds());
    const base = {
      text: "",
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: null,
      permissionMode: "supervised" as const,
    };

    act(() =>
      writeThreadInput("thread-attachment", {
        ...base,
        attachments: [attachmentFixture()],
        selectedExtensions: [],
      }),
    );
    expect(result.current.has("thread-attachment")).toBe(true);

    act(() =>
      writeThreadInput("thread-extension", {
        ...base,
        attachments: [],
        selectedExtensions: [extensionFixture()],
      }),
    );
    expect(result.current.has("thread-extension")).toBe(true);

    act(() =>
      writeThreadInput("thread-attachment", {
        ...base,
        attachments: [],
        selectedExtensions: [],
      }),
    );
    expect(result.current.has("thread-attachment")).toBe(false);
    expect(readThreadInput("thread-attachment")).toBeUndefined();
  });
});
