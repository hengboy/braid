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
import type {
  ComposerAnnotation,
  ComposerContext,
} from "../lib/composer-annotations";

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

function annotationFixture(
  overrides: Partial<ComposerAnnotation> = {},
): ComposerAnnotation {
  return {
    id: "ann-1",
    url: "https://example.com/page",
    title: "Example page",
    tagName: "button",
    selector: "#save",
    sourceFile: "src/App.tsx",
    reactComponents: ["App", "SaveButton"],
    textSnippet: "Save",
    comment: "Make it blue",
    rect: { x: 1, y: 2, width: 30, height: 40 },
    thumbnailDataUrl: "data:image/png;base64,AAAA",
    attachment: attachmentFixture("att-ann"),
    ...overrides,
  };
}

function contextFixture(
  overrides: Partial<ComposerContext> = {},
): ComposerContext {
  return {
    id: "ctx-1",
    url: "https://example.com/page",
    title: "Example page",
    formatted: '<button> "Save" · example.com',
    thumbnailDataUrl: "data:image/png;base64,BBBB",
    attachment: attachmentFixture("att-ctx"),
    ...overrides,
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

  it("round-trips pending annotations and contexts", () => {
    const annotations = [annotationFixture()];
    const contexts = [contextFixture()];
    const input = {
      text: "",
      attachments: [],
      selectedExtensions: [],
      annotations,
      contexts,
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: null,
      permissionMode: "supervised" as const,
    };

    writeThreadInput("thread-annotations", input);
    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}");
    expect(stored["thread-annotations"]).toEqual(input);
    expect(readThreadInput("thread-annotations")).toEqual(input);

    clearThreadDraft("thread-annotations");
    expect(readThreadInput("thread-annotations")).toBeUndefined();
  });

  it("sanitizes malformed annotations and contexts and ignores duplicate ids", () => {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        "thread-annotations-bad": {
          text: "",
          annotations: [
            { id: "" },
            "not an annotation",
            {
              id: "ann-good",
              url: 12,
              title: "Example",
              tagName: "div",
              selector: "#x",
              sourceFile: "src/x.tsx",
              reactComponents: ["A", "B", "C", "D", "E", "F", "G", 7],
              textSnippet: "Hi",
              comment: "Note",
              rect: { x: 1, y: "bad", width: null },
              thumbnailDataUrl: "x".repeat(500_010),
              attachment: { attachment_id: "att-a", name: "a.png" },
            },
            { id: "ann-good", comment: "duplicate" },
          ],
          contexts: [
            { id: "", formatted: "broken" },
            {
              id: "ctx-good",
              url: "https://example.com",
              formatted: '<div> "Hi" · example.com',
              thumbnailDataUrl: 12,
            },
            { id: "ctx-good", formatted: "duplicate" },
          ],
        },
      }),
    );

    const draft = readThreadInput("thread-annotations-bad");
    expect(draft?.annotations).toHaveLength(1);
    const annotation = draft?.annotations?.[0];
    expect(annotation).toEqual(
      expect.objectContaining({
        id: "ann-good",
        url: "",
        title: "Example",
        tagName: "div",
        selector: "#x",
        sourceFile: "src/x.tsx",
        textSnippet: "Hi",
        comment: "Note",
        rect: { x: 1, y: 0, width: 0, height: 0 },
        attachment: expect.objectContaining({
          attachment_id: "att-a",
          name: "a.png",
        }),
      }),
    );
    expect(annotation?.reactComponents).toEqual(["A", "B", "C", "D", "E", "F"]);
    expect(annotation?.thumbnailDataUrl).toHaveLength(500_000);
    expect(draft?.contexts).toEqual([
      expect.objectContaining({
        id: "ctx-good",
        url: "https://example.com",
        formatted: '<div> "Hi" · example.com',
        thumbnailDataUrl: null,
        attachment: null,
      }),
    ]);
  });

  it("marks annotation-only and context-only drafts in the sidebar id set", () => {
    const { result } = renderHook(() => useThreadDraftIds());
    const base = {
      text: "",
      attachments: [],
      selectedExtensions: [],
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: null,
      permissionMode: "supervised" as const,
    };

    act(() =>
      writeThreadInput("thread-annotation", {
        ...base,
        annotations: [annotationFixture()],
        contexts: [],
      }),
    );
    expect(result.current.has("thread-annotation")).toBe(true);

    act(() =>
      writeThreadInput("thread-context", {
        ...base,
        annotations: [],
        contexts: [contextFixture()],
      }),
    );
    expect(result.current.has("thread-context")).toBe(true);

    act(() =>
      writeThreadInput("thread-empty-pending", {
        ...base,
        annotations: [],
        contexts: [],
      }),
    );
    expect(result.current.has("thread-empty-pending")).toBe(false);
    expect(readThreadInput("thread-empty-pending")).toBeUndefined();

    act(() => clearThreadDraft("thread-annotation"));
    expect(result.current.has("thread-annotation")).toBe(false);
  });
});
