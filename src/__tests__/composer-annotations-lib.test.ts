import type { AttachmentInfo, BrowserGrabPayload } from "@braid/protocol-ts";
import { describe, expect, it, vi } from "vitest";
import {
  attachGrabAnnotationToComposer,
  attachGrabContextToComposer,
  blobToThumbnailDataUrl,
  formatGrabPayloadAsContextLine,
  formatGrabPayloadAsMarkdown,
} from "../features/browser/annotate/grab/grab-context";
import {
  type ComposerAnnotation,
  type ComposerContext,
  composerAnnotationSummary,
  formatComposerAnnotationsAsMarkdown,
  formatElementContextLine,
  formatElementContextMarkdown,
  groupComposerAnnotationsByPage,
  mergeComposerAnnotations,
  mergeComposerContexts,
  nextComposerItemId,
  parseComposerAnnotationsFromMessage,
} from "../lib/composer-annotations";
import {
  requestComposerAnnotationInsert,
  requestComposerAnnotationUpdate,
  requestComposerContextInsert,
  subscribeComposerAnnotationUpdate,
  subscribeComposerInsert,
} from "../lib/composer-insert";

function annotationFixture(
  overrides: Partial<ComposerAnnotation> = {},
): ComposerAnnotation {
  return {
    id: "annotation-1",
    url: "https://example.com",
    title: "Example",
    tagName: "button",
    selector: "#save",
    sourceFile: "src/SaveButton.tsx",
    reactComponents: ["SaveButton", "Form"],
    textSnippet: "Save",
    comment: "Make it blue",
    rect: { x: 10, y: 20, width: 30, height: 40 },
    thumbnailDataUrl: null,
    attachment: null,
    ...overrides,
  };
}

function contextFixture(
  overrides: Partial<ComposerContext> = {},
): ComposerContext {
  return {
    id: "context-1",
    url: "https://example.com",
    title: "Example",
    formatted: '<button> "Save" · example.com',
    thumbnailDataUrl: null,
    attachment: null,
    ...overrides,
  };
}

function attachmentFixture(
  overrides: Partial<AttachmentInfo> = {},
): AttachmentInfo {
  return {
    attachment_id: "att-grab",
    thread_id: "thread-1",
    name: "DIV-screenshot.png",
    mime_type: "image/png",
    size_bytes: 3,
    sha256: "b".repeat(64),
    created_at: 1,
    ...overrides,
  };
}

function grabPayloadFixture(
  overrides: Partial<BrowserGrabPayload> = {},
): BrowserGrabPayload {
  return {
    url: "https://www.google.com/search?q=braid",
    title: "Google",
    tag_name: "DIV",
    selector: "div.hero > button",
    element_path: "body > div.hero > button",
    role: "button",
    accessible_name: "生成图片",
    text_snippet: "  生成图片  ",
    html_snippet: "<div>生成图片</div>",
    css_classes: ["hero"],
    react_components: ["App", "HeroCard"],
    source_file: "src/HeroCard.tsx",
    computed_styles: {},
    nearby_text: "",
    rect: { x: 128, y: 72, width: 256, height: 144 },
    screenshot_blob_sha256: null,
    captured_at: 1,
    ...overrides,
  };
}

describe("element context formatting", () => {
  it("formats a compact quote line with lowercased tag and hostname", () => {
    expect(
      formatElementContextLine({
        tagName: "DIV",
        textSnippet: " 生成图片 ",
        url: "https://www.google.com/search?q=braid",
      }),
    ).toBe('<div> "生成图片" · www.google.com');
  });

  it("omits quotes and host when the text or URL is unusable", () => {
    expect(
      formatElementContextLine({
        tagName: "button",
        textSnippet: "",
        url: "not a url",
      }),
    ).toBe("<button>");
    expect(
      formatElementContextLine({
        tagName: "button",
        textSnippet: "",
        url: "https://example.com/path",
      }),
    ).toBe("<button> · example.com");
  });

  it("renders the simplified Markdown block and omits blank fields", () => {
    const markdown = formatElementContextMarkdown({
      url: "https://example.com",
      title: "Example",
      selector: "#save",
      sourceFile: "src/SaveButton.tsx",
      reactComponents: ["SaveButton", "Form"],
      textSnippet: "Save",
      comment: "Make it blue",
    });
    expect(markdown).toBe(
      [
        "## Element context",
        "- URL: https://example.com",
        "- Title: Example",
        "- Selector: `#save`",
        "- Source: `src/SaveButton.tsx` (SaveButton > Form)",
        "- Text: Save",
        "- Comment: Make it blue",
      ].join("\n"),
    );

    const minimal = formatElementContextMarkdown({
      url: "https://example.com",
      title: "",
      selector: "#save",
      comment: "   ",
    });
    expect(minimal).toBe(
      [
        "## Element context",
        "- URL: https://example.com",
        "- Selector: `#save`",
      ].join("\n"),
    );
    expect(minimal).not.toContain("- Title:");
    expect(minimal).not.toContain("- Comment:");
  });

  it("renders the supported Source variants", () => {
    expect(
      formatElementContextMarkdown({
        url: "",
        title: "",
        selector: "",
        sourceFile: "src/Only.tsx",
      }),
    ).toBe(["## Element context", "- Source: `src/Only.tsx`"].join("\n"));
    expect(
      formatElementContextMarkdown({
        url: "",
        title: "",
        selector: "",
        reactComponents: ["Comp", "Form"],
      }),
    ).toBe(["## Element context", "- Source: Comp > Form"].join("\n"));
  });

  it("formats grab payloads with the simplified block and comment option", () => {
    const payload = grabPayloadFixture();
    expect(formatGrabPayloadAsContextLine(payload)).toBe(
      '<div> "生成图片" · www.google.com',
    );
    const markdown = formatGrabPayloadAsMarkdown(payload, {
      comment: "这里文案不对",
    });
    expect(markdown).toContain("## Element context");
    expect(markdown).toContain("- URL: https://www.google.com/search?q=braid");
    expect(markdown).toContain("- Selector: `div.hero > button`");
    expect(markdown).toContain("- Source: `src/HeroCard.tsx` (App > HeroCard)");
    expect(markdown).toContain("- Text: 生成图片");
    expect(markdown).toContain("- Comment: 这里文案不对");
    expect(markdown).not.toContain("- Tag:");
    expect(markdown).not.toContain("### Computed styles");
  });

  it("falls back to accessible name for the context line when text is empty", () => {
    expect(
      formatGrabPayloadAsContextLine(
        grabPayloadFixture({
          tag_name: "IMG",
          text_snippet: "   ",
          accessible_name: " 生成图片 ",
          url: "https://www.google.com",
        }),
      ),
    ).toBe('<img> "生成图片" · www.google.com');
  });
});

describe("element context parsing", () => {
  it("round-trips two annotations and preserves typed rest text", () => {
    const first = annotationFixture({
      id: "a",
      url: "https://example.com/one",
      title: "One",
      selector: 'button[data-action="save"]',
      sourceFile: "src/One.tsx",
      reactComponents: ["One", "Form"],
      textSnippet: "保存，继续",
      comment: "这里文案不对！",
    });
    const second = annotationFixture({
      id: "b",
      url: "https://example.com/two",
      title: "Two",
      selector: "#hero",
      sourceFile: "src/Two.tsx",
      reactComponents: ["Two", "Hero"],
      textSnippet: "",
      comment: "",
    });
    const markdown = formatComposerAnnotationsAsMarkdown([first, second]);
    const parsed = parseComposerAnnotationsFromMessage(
      `Please fix these\n\n${markdown}\n\nAlso check spacing`,
    );
    expect(parsed.annotations).toEqual([
      {
        url: first.url,
        title: first.title,
        selector: first.selector,
        sourceFile: "src/One.tsx",
        reactComponents: ["One", "Form"],
        textSnippet: "保存，继续",
        comment: "这里文案不对！",
      },
      {
        url: second.url,
        title: second.title,
        selector: second.selector,
        sourceFile: "src/Two.tsx",
        reactComponents: ["Two", "Hero"],
        textSnippet: "",
        comment: "",
      },
    ]);
    expect(parsed.rest).toBe("Please fix these\n\nAlso check spacing");
  });

  it("parses source variants and keeps blank fields empty", () => {
    const parsed = parseComposerAnnotationsFromMessage(
      [
        "## Element context",
        "- URL: https://example.com",
        "- Selector: `#save`",
        "- Source: `src/Only.tsx`",
      ].join("\n"),
    );
    expect(parsed.annotations).toEqual([
      {
        url: "https://example.com",
        title: "",
        selector: "#save",
        sourceFile: "src/Only.tsx",
        reactComponents: [],
        textSnippet: "",
        comment: "",
      },
    ]);
    expect(parsed.rest).toBe("");

    const componentsOnly = parseComposerAnnotationsFromMessage(
      [
        "## Element context",
        "- URL: https://example.com",
        "- Selector: #save",
        "- Source: Comp > Form",
        "- Comment: hello",
      ].join("\n"),
    );
    expect(componentsOnly.annotations[0]).toMatchObject({
      sourceFile: "",
      reactComponents: ["Comp", "Form"],
      comment: "hello",
    });
  });

  it("ignores fenced blocks and weak signatures while keeping them in rest", () => {
    const fencedBackticks = [
      "```markdown",
      "## Element context",
      "- URL: https://example.com",
      "- Selector: `#save`",
      "- Title: x",
      "```",
    ].join("\n");
    expect(parseComposerAnnotationsFromMessage(fencedBackticks)).toEqual({
      annotations: [],
      rest: fencedBackticks,
    });

    const fencedTildes = [
      "~~~",
      "## Element context",
      "- Title: x",
      "~~~",
    ].join("\n");
    expect(parseComposerAnnotationsFromMessage(fencedTildes)).toEqual({
      annotations: [],
      rest: fencedTildes,
    });

    const weakProse = [
      "## Element context",
      "- Title: x",
      "- Comment: note",
    ].join("\n");
    expect(parseComposerAnnotationsFromMessage(weakProse)).toEqual({
      annotations: [],
      rest: weakProse,
    });

    const mixed = [
      "## Element context",
      "- URL: https://example.com",
      "- Selector: `#save`",
      "",
      "## Element context",
      "- Title: only text",
    ].join("\n");
    const parsed = parseComposerAnnotationsFromMessage(mixed);
    expect(parsed.annotations).toHaveLength(1);
    expect(parsed.annotations[0]?.url).toBe("https://example.com");
    expect(parsed.rest).toBe("## Element context\n- Title: only text");
  });

  it("returns non-annotation text untouched and ignores malformed blocks", () => {
    expect(parseComposerAnnotationsFromMessage("plain text\nline 2")).toEqual({
      annotations: [],
      rest: "plain text\nline 2",
    });
    expect(parseComposerAnnotationsFromMessage("")).toEqual({
      annotations: [],
      rest: "",
    });
    const malformed = [
      "## Element context",
      "not a field",
      "- Unknown: value",
    ].join("\n");
    expect(parseComposerAnnotationsFromMessage(malformed)).toEqual({
      annotations: [],
      rest: malformed,
    });
    expect(parseComposerAnnotationsFromMessage("## Element context")).toEqual({
      annotations: [],
      rest: "## Element context",
    });
  });

  it("groups annotations by page and summarizes each row", () => {
    const a = annotationFixture({ id: "a", comment: " Hello " });
    const b = annotationFixture({
      id: "b",
      url: "https://example.com/two",
      title: "Two",
      comment: "",
    });
    const c = annotationFixture({
      id: "c",
      reactComponents: ["Card", "Row"],
      sourceFile: "src/Card.tsx",
      selector: "#card",
      comment: "",
    });
    const groups = groupComposerAnnotationsByPage([a, b, c]);
    expect(groups).toHaveLength(2);
    expect(groups[0]?.annotations.map((item) => item.id)).toEqual(["a", "c"]);
    expect(groups[1]?.annotations.map((item) => item.id)).toEqual(["b"]);
    expect(groups[0]?.url).toBe("https://example.com");
    expect(groups[0]?.title).toBe("Example");

    expect(composerAnnotationSummary(a)).toBe("Hello");
    expect(composerAnnotationSummary(b)).toBe(
      "SaveButton · src/SaveButton.tsx · #save",
    );
    expect(composerAnnotationSummary(c)).toBe("Card · src/Card.tsx · #card");
  });
});

describe("composer annotation merging", () => {
  it("replaces rows with the same id and appends new rows in order", () => {
    const existing = [
      annotationFixture({ id: "a", comment: "one" }),
      annotationFixture({ id: "b", comment: "two" }),
    ];
    const incoming = [
      annotationFixture({ id: "b", comment: "updated" }),
      annotationFixture({ id: "c", comment: "three" }),
    ];
    const merged = mergeComposerAnnotations(existing, incoming);
    expect(merged.map((item) => item.id)).toEqual(["a", "b", "c"]);
    expect(merged[1]?.comment).toBe("updated");
    expect(existing).toHaveLength(2);
    expect(mergeComposerAnnotations(existing, undefined)).toEqual(existing);
  });

  it("replaces and appends contexts by id too", () => {
    const existing = [
      contextFixture({ id: "ctx-1", title: "One" }),
      contextFixture({ id: "ctx-2", title: "Two" }),
    ];
    const incoming = [
      contextFixture({ id: "ctx-2", title: "Two updated" }),
      contextFixture({ id: "ctx-3", title: "Three" }),
    ];
    const merged = mergeComposerContexts(existing, incoming);
    expect(merged.map((item) => item.id)).toEqual(["ctx-1", "ctx-2", "ctx-3"]);
    expect(merged[1]?.title).toBe("Two updated");
    expect(existing).toHaveLength(2);
    expect(mergeComposerContexts(existing, undefined)).toEqual(existing);
  });

  it("generates distinct item ids with the requested prefix", () => {
    const first = nextComposerItemId("annotation");
    const second = nextComposerItemId("annotation");
    expect(first).not.toBe(second);
    expect(first).toMatch(/^annotation-/);
    expect(nextComposerItemId("context")).toMatch(/^context-/);
  });
});

describe("composer insert events", () => {
  it("dispatches annotation and context inserts as dedicated requests", () => {
    const listener = vi.fn();
    const unsubscribe = subscribeComposerInsert(listener);
    const annotation = annotationFixture();
    const context = contextFixture();
    try {
      requestComposerAnnotationInsert("thread-1", annotation);
      requestComposerContextInsert("thread-1", context);
      expect(listener).toHaveBeenCalledTimes(2);
      expect(listener.mock.calls[0]?.[0]).toEqual({
        threadId: "thread-1",
        text: "",
        annotations: [annotation],
      });
      expect(listener.mock.calls[1]?.[0]).toEqual({
        threadId: "thread-1",
        text: "",
        contexts: [context],
      });
      requestComposerAnnotationInsert("", annotation);
      expect(listener).toHaveBeenCalledTimes(2);
    } finally {
      unsubscribe();
    }
  });

  it("dispatches annotation updates through their own subscription", () => {
    const listener = vi.fn();
    const unsubscribe = subscribeComposerAnnotationUpdate(listener);
    try {
      requestComposerAnnotationUpdate("thread-1", "annotation-1", "new note");
      expect(listener).toHaveBeenCalledTimes(1);
      expect(listener.mock.calls[0]?.[0]).toEqual({
        threadId: "thread-1",
        annotationId: "annotation-1",
        comment: "new note",
      });
      requestComposerAnnotationUpdate("", "annotation-1", "ignored");
      expect(listener).toHaveBeenCalledTimes(1);
    } finally {
      unsubscribe();
    }
    requestComposerAnnotationUpdate("thread-1", "annotation-1", "after");
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it("validates malformed update payloads in the subscription", () => {
    const listener = vi.fn();
    const unsubscribe = subscribeComposerAnnotationUpdate(listener);
    try {
      window.dispatchEvent(
        new CustomEvent("braid:composer-annotation-update", {
          detail: { threadId: "thread-1", annotationId: 12, comment: "x" },
        }),
      );
      window.dispatchEvent(
        new CustomEvent("braid:composer-annotation-update", {
          detail: null,
        }),
      );
      expect(listener).not.toHaveBeenCalled();
    } finally {
      unsubscribe();
    }
  });
});

describe("grab composer attachments", () => {
  it("reads a screenshot blob into a thumbnail data URL", async () => {
    const dataUrl = await blobToThumbnailDataUrl(
      new Blob(["png"], { type: "image/png" }),
    );
    expect(dataUrl).toMatch(/^data:image\/png;base64,/);
  });

  it("inserts a pending annotation with rect, comment, thumbnail and attachment", async () => {
    const listener = vi.fn();
    const unsubscribe = subscribeComposerInsert(listener);
    const attachment = attachmentFixture();
    const uploaded: File[] = [];
    const upload = vi.fn(async (_threadId: string, file: File) => {
      uploaded.push(file);
      return attachment;
    });
    const payload = grabPayloadFixture();
    try {
      await attachGrabAnnotationToComposer({
        threadId: "thread-1",
        payload,
        screenshotBlob: new Blob(["png"], { type: "image/png" }),
        comment: "  Make it blue  ",
        viewport: { width: 640, height: 360 },
        onUploadAttachment: upload,
      });
      expect(upload).toHaveBeenCalledTimes(1);
      expect(uploaded[0]?.name).toBe("DIV-screenshot.png");
      expect(uploaded[0]?.type).toBe("image/png");
      expect(listener).toHaveBeenCalledTimes(1);
      const detail = listener.mock.calls[0]?.[0] as {
        threadId: string;
        text: string;
        annotations?: ComposerAnnotation[];
        attachments?: unknown;
        contexts?: unknown;
      };
      expect(detail.threadId).toBe("thread-1");
      expect(detail.text).toBe("");
      expect(detail.attachments).toBeUndefined();
      expect(detail.contexts).toBeUndefined();
      expect(detail.annotations).toHaveLength(1);
      const annotation = detail.annotations?.[0];
      expect(annotation).toMatchObject({
        url: payload.url,
        title: payload.title,
        tagName: "DIV",
        selector: "div.hero > button",
        sourceFile: "src/HeroCard.tsx",
        reactComponents: ["App", "HeroCard"],
        textSnippet: "生成图片",
        comment: "Make it blue",
        rect: { x: 20, y: 20, width: 40, height: 40 },
        attachment,
      });
      expect(annotation?.id).toMatch(/^annotation-/);
      expect(annotation?.thumbnailDataUrl).toMatch(/^data:image\/png;base64,/);
    } finally {
      unsubscribe();
    }
  });

  it("inserts context with formatted quote line and attached screenshot", async () => {
    const listener = vi.fn();
    const unsubscribe = subscribeComposerInsert(listener);
    const attachment = attachmentFixture({ name: "DIV-screenshot.png" });
    const upload = vi.fn(async () => attachment);
    const payload = grabPayloadFixture();
    try {
      await attachGrabContextToComposer({
        threadId: "thread-1",
        payload,
        screenshotBlob: new Blob(["png"], { type: "image/png" }),
        onUploadAttachment: upload,
      });
      expect(upload).toHaveBeenCalledTimes(1);
      expect(listener).toHaveBeenCalledTimes(1);
      const detail = listener.mock.calls[0]?.[0] as {
        threadId: string;
        text: string;
        contexts?: ComposerContext[];
        annotations?: unknown;
        attachments?: unknown;
      };
      expect(detail.threadId).toBe("thread-1");
      expect(detail.text).toBe("");
      expect(detail.annotations).toBeUndefined();
      expect(detail.attachments).toBeUndefined();
      expect(detail.contexts).toHaveLength(1);
      const context = detail.contexts?.[0];
      expect(context?.id).toMatch(/^context-/);
      expect(context).toMatchObject({
        url: payload.url,
        title: payload.title,
        formatted: '<div> "生成图片" · www.google.com',
        attachment,
      });
      expect(context?.thumbnailDataUrl).toMatch(/^data:image\/png;base64,/);
    } finally {
      unsubscribe();
    }
  });

  it("leaves media empty without a blob and propagates upload errors", async () => {
    const listener = vi.fn();
    const unsubscribe = subscribeComposerInsert(listener);
    const payload = grabPayloadFixture();
    try {
      await attachGrabContextToComposer({
        threadId: "thread-1",
        payload,
      });
      expect(listener).toHaveBeenCalledTimes(1);
      const detail = listener.mock.calls[0]?.[0] as {
        contexts?: ComposerContext[];
      };
      expect(detail.contexts?.[0]?.attachment).toBeNull();
      expect(detail.contexts?.[0]?.thumbnailDataUrl).toBeNull();

      listener.mockClear();
      await expect(
        attachGrabContextToComposer({
          threadId: "thread-1",
          payload,
          screenshotBlob: new Blob(["png"], { type: "image/png" }),
          onUploadAttachment: async () => {
            throw new Error("upload failed");
          },
        }),
      ).rejects.toThrow("upload failed");
      expect(listener).not.toHaveBeenCalled();
    } finally {
      unsubscribe();
    }
  });
});
