import type { AttachmentInfo, Thread } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BrowserDrawOverlay } from "../features/browser/annotate/draw/BrowserDrawOverlay";
import {
  addShape,
  canRedo,
  canUndo,
  clear,
  composeAnnotatedPng,
  createDrawHistory,
  DEFAULT_DRAW_COLOR,
  DEFAULT_DRAW_STROKE_WIDTH,
  DRAW_COLORS,
  DRAW_STROKE_WIDTHS,
  type DrawShape,
  eraseShapeAt,
  HIGHLIGHTER_ALPHA,
  HIGHLIGHTER_WIDTH_MULTIPLIER,
  hitTestShape,
  redo,
  removeShape,
  renderDrawShapes,
  undo,
} from "../features/browser/annotate/draw/draw-model";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import type {
  ComposerAnnotation,
  ComposerContext,
} from "../lib/composer-annotations";
import {
  mergeComposerAttachments,
  requestComposerAnnotationInsert,
  requestComposerContextInsert,
  requestComposerInsert,
  subscribeComposerInsert,
} from "../lib/composer-insert";
import { I18nProvider } from "../lib/i18n";

function attachmentFixture(
  overrides: Partial<AttachmentInfo> = {},
): AttachmentInfo {
  return {
    attachment_id: "att-1",
    thread_id: "thread-attach",
    name: "note-1.txt",
    mime_type: "text/plain",
    size_bytes: 12,
    sha256: "a".repeat(64),
    created_at: 1,
    ...overrides,
  };
}

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-attach",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Attach target",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

type MockCanvasContext = {
  globalAlpha: number;
  strokeStyle: string;
  fillStyle: string;
  lineWidth: number;
  lineCap: string;
  lineJoin: string;
  font: string;
  textBaseline: string;
  save: ReturnType<typeof vi.fn>;
  restore: ReturnType<typeof vi.fn>;
  beginPath: ReturnType<typeof vi.fn>;
  closePath: ReturnType<typeof vi.fn>;
  moveTo: ReturnType<typeof vi.fn>;
  lineTo: ReturnType<typeof vi.fn>;
  arc: ReturnType<typeof vi.fn>;
  ellipse: ReturnType<typeof vi.fn>;
  stroke: ReturnType<typeof vi.fn>;
  fill: ReturnType<typeof vi.fn>;
  strokeRect: ReturnType<typeof vi.fn>;
  fillText: ReturnType<typeof vi.fn>;
};

function createMockContext(): {
  ctx: MockCanvasContext;
  context: CanvasRenderingContext2D;
} {
  const ctx: MockCanvasContext = {
    globalAlpha: 1,
    strokeStyle: "",
    fillStyle: "",
    lineWidth: 1,
    lineCap: "butt",
    lineJoin: "miter",
    font: "",
    textBaseline: "alphabetic",
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    closePath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    arc: vi.fn(),
    ellipse: vi.fn(),
    stroke: vi.fn(),
    fill: vi.fn(),
    strokeRect: vi.fn(),
    fillText: vi.fn(),
  };
  return { ctx, context: ctx as unknown as CanvasRenderingContext2D };
}

const RED = DRAW_COLORS[0].hex;

describe("composer insert attachments", () => {
  afterEach(() => {
    window.localStorage.clear();
  });

  it("dispatches text with attachments and stays backward compatible", () => {
    const listener = vi.fn();
    const unsubscribe = subscribeComposerInsert(listener);
    const attachment = attachmentFixture();

    requestComposerInsert("thread-attach", "Review this screenshot", [
      attachment,
    ]);
    expect(listener).toHaveBeenCalledTimes(1);
    expect(listener.mock.calls[0][0]).toEqual({
      threadId: "thread-attach",
      text: "Review this screenshot",
      attachments: [attachment],
    });

    requestComposerInsert("thread-attach", "Plain text");
    expect(listener.mock.calls[1][0]).toEqual({
      threadId: "thread-attach",
      text: "Plain text",
    });

    requestComposerInsert("thread-attach", "", [attachment]);
    expect(listener.mock.calls[2][0]).toEqual({
      threadId: "thread-attach",
      text: "",
      attachments: [attachment],
    });

    requestComposerInsert("thread-attach", "   ");
    requestComposerInsert("", "hello");
    expect(listener).toHaveBeenCalledTimes(3);

    unsubscribe();
    requestComposerInsert("thread-attach", "After unsubscribe");
    expect(listener).toHaveBeenCalledTimes(3);
  });

  it("deduplicates attachments by id and caps them at 32", () => {
    const first = attachmentFixture();
    const second = attachmentFixture({
      attachment_id: "att-2",
      name: "note-2.txt",
    });
    const third = attachmentFixture({
      attachment_id: "att-3",
      name: "note-3.txt",
    });
    const existing = [first, second];
    const incoming = [second, third];

    const merged = mergeComposerAttachments(existing, incoming);
    expect(merged.map((item) => item.attachment_id)).toEqual([
      "att-1",
      "att-2",
      "att-3",
    ]);
    expect(existing).toHaveLength(2);
    expect(incoming).toEqual([second, third]);

    const many = Array.from({ length: 40 }, (_, index) =>
      attachmentFixture({
        attachment_id: `att-${index}`,
        name: `file-${index}.txt`,
      }),
    );
    const capped = mergeComposerAttachments([], many);
    expect(capped).toHaveLength(32);
    expect(capped[capped.length - 1]?.attachment_id).toBe("att-31");
    expect(
      mergeComposerAttachments(
        [],
        [attachmentFixture({ attachment_id: "" }), first],
      ).map((item) => item.attachment_id),
    ).toEqual(["att-1"]);
  });

  it("merges injected attachments in ThreadWorkspace and keeps text when only attachments arrive", async () => {
    const first = attachmentFixture();
    const second = attachmentFixture({
      attachment_id: "att-2",
      name: "note-2.txt",
    });
    const third = attachmentFixture({
      attachment_id: "att-3",
      name: "note-3.txt",
    });
    render(
      <ThreadWorkspace
        thread={threadFixture()}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );

    act(() => {
      requestComposerInsert("thread-attach", "Review this shot", [
        first,
        second,
      ]);
    });
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveTextContent(
      "Review this shot",
    );
    expect(screen.getByTitle("note-1.txt")).toBeInTheDocument();
    expect(screen.getByTitle("note-2.txt")).toBeInTheDocument();

    act(() => {
      requestComposerInsert("thread-attach", "", [second, third]);
    });
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveTextContent(
      "Review this shot",
    );
    expect(screen.getAllByTitle("note-2.txt")).toHaveLength(1);
    expect(screen.getByTitle("note-3.txt")).toBeInTheDocument();

    const stored = JSON.parse(
      window.localStorage.getItem("braid.composer-drafts") ?? "{}",
    ) as Record<string, { text: string; attachments?: AttachmentInfo[] }>;
    expect(stored["thread-attach"]?.text).toBe("Review this shot");
    expect(
      stored["thread-attach"]?.attachments?.map((item) => item.attachment_id),
    ).toEqual(["att-1", "att-2", "att-3"]);
  });

  it("merges inserted annotations and contexts into the ThreadWorkspace draft", () => {
    const annotation: ComposerAnnotation = {
      id: "ann-1",
      url: "https://example.com/page",
      title: "Example",
      tagName: "button",
      selector: "#save",
      sourceFile: "src/App.tsx",
      reactComponents: ["SaveButton"],
      textSnippet: "Save",
      comment: "Make it blue",
      rect: { x: 1, y: 2, width: 30, height: 40 },
      thumbnailDataUrl: null,
      attachment: attachmentFixture({ attachment_id: "att-ann" }),
    };
    const context: ComposerContext = {
      id: "ctx-1",
      url: "https://example.com/page",
      title: "Example",
      formatted: '<button> "Save" · example.com',
      thumbnailDataUrl: null,
      attachment: attachmentFixture({ attachment_id: "att-ctx" }),
    };
    render(
      <ThreadWorkspace
        thread={threadFixture()}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );

    act(() => {
      requestComposerInsert("thread-attach", "Keep this text", [
        attachmentFixture(),
      ]);
      requestComposerAnnotationInsert("thread-attach", annotation);
      requestComposerContextInsert("thread-attach", context);
    });

    expect(screen.getByTestId("composer-comments-header")).toHaveTextContent(
      "1 Comment",
    );
    expect(
      screen.getByText('<button> "Save" · example.com'),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("composer-context-attachment"),
    ).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveTextContent(
      "Keep this text",
    );

    const stored = JSON.parse(
      window.localStorage.getItem("braid.composer-drafts") ?? "{}",
    ) as Record<
      string,
      {
        text?: string;
        attachments?: AttachmentInfo[];
        annotations?: ComposerAnnotation[];
        contexts?: ComposerContext[];
      }
    >;
    expect(stored["thread-attach"]?.text).toBe("Keep this text");
    expect(
      stored["thread-attach"]?.attachments?.map((item) => item.attachment_id),
    ).toEqual(["att-1"]);
    expect(
      stored["thread-attach"]?.annotations?.map((item) => item.id),
    ).toEqual(["ann-1"]);
    expect(stored["thread-attach"]?.contexts?.map((item) => item.id)).toEqual([
      "ctx-1",
    ]);
  });
});

describe("draw model", () => {
  it("exposes the palette, stroke widths and highlighter constants", () => {
    expect(DRAW_COLORS).toHaveLength(7);
    expect(DRAW_STROKE_WIDTHS).toEqual([2, 4, 8]);
    expect(DEFAULT_DRAW_COLOR).toBe(RED);
    expect(DEFAULT_DRAW_STROKE_WIDTH).toBe(4);
    expect(HIGHLIGHTER_WIDTH_MULTIPLIER).toBe(4);
    expect(HIGHLIGHTER_ALPHA).toBe(0.35);
  });

  it("renders every tool with the expected canvas state", () => {
    const pen = createMockContext();
    renderDrawShapes(pen.context, [
      {
        id: "pen-single",
        kind: "pen",
        color: RED,
        strokeWidth: 4,
        points: [{ x: 17, y: 19 }],
      },
    ]);
    expect(pen.ctx.lineWidth).toBe(4);
    expect(pen.ctx.globalAlpha).toBe(1);
    expect(pen.ctx.strokeStyle).toBe(RED);
    expect(pen.ctx.arc).toHaveBeenCalledWith(17, 19, 2, 0, Math.PI * 2);
    expect(pen.ctx.fill).toHaveBeenCalled();

    const penLine = createMockContext();
    renderDrawShapes(penLine.context, [
      {
        id: "pen-line",
        kind: "pen",
        color: RED,
        strokeWidth: 2,
        points: [
          { x: 1, y: 2 },
          { x: 3, y: 4 },
        ],
      },
    ]);
    expect(penLine.ctx.moveTo).toHaveBeenCalledWith(1, 2);
    expect(penLine.ctx.lineTo).toHaveBeenCalledWith(3, 4);
    expect(penLine.ctx.stroke).toHaveBeenCalled();

    const highlighter = createMockContext();
    renderDrawShapes(highlighter.context, [
      {
        id: "highlighter",
        kind: "highlighter",
        color: RED,
        strokeWidth: 4,
        points: [
          { x: 1, y: 2 },
          { x: 30, y: 40 },
        ],
      },
    ]);
    expect(highlighter.ctx.lineWidth).toBe(16);
    expect(highlighter.ctx.globalAlpha).toBe(0.35);
    expect(highlighter.ctx.lineTo).toHaveBeenCalledWith(30, 40);
    expect(highlighter.ctx.stroke).toHaveBeenCalled();

    const arrow = createMockContext();
    renderDrawShapes(arrow.context, [
      {
        id: "arrow",
        kind: "arrow",
        color: RED,
        strokeWidth: 4,
        start: { x: 0, y: 0 },
        end: { x: 100, y: 0 },
      },
    ]);
    expect(arrow.ctx.moveTo).toHaveBeenCalledWith(0, 0);
    expect(arrow.ctx.closePath).toHaveBeenCalled();
    expect(arrow.ctx.stroke).toHaveBeenCalled();
    expect(arrow.ctx.fill).toHaveBeenCalled();

    const rect = createMockContext();
    renderDrawShapes(rect.context, [
      {
        id: "rect",
        kind: "rect",
        color: RED,
        strokeWidth: 8,
        start: { x: 40, y: 60 },
        end: { x: 10, y: 20 },
      },
    ]);
    expect(rect.ctx.strokeRect).toHaveBeenCalledWith(10, 20, 30, 40);
    expect(rect.ctx.lineWidth).toBe(8);

    const ellipse = createMockContext();
    renderDrawShapes(ellipse.context, [
      {
        id: "ellipse",
        kind: "ellipse",
        color: RED,
        strokeWidth: 4,
        start: { x: 0, y: 0 },
        end: { x: 100, y: 60 },
      },
    ]);
    expect(ellipse.ctx.ellipse).toHaveBeenCalledWith(
      50,
      30,
      50,
      30,
      0,
      0,
      Math.PI * 2,
    );
    expect(ellipse.ctx.stroke).toHaveBeenCalled();

    const text = createMockContext();
    renderDrawShapes(text.context, [
      {
        id: "text",
        kind: "text",
        color: RED,
        strokeWidth: 4,
        x: 10,
        y: 20,
        text: "Hello\nWorld",
      },
    ]);
    expect(text.ctx.fillStyle).toBe(RED);
    expect(text.ctx.font).toContain("600 20px");
    expect(text.ctx.textBaseline).toBe("top");
    expect(text.ctx.fillText).toHaveBeenNthCalledWith(1, "Hello", 10, 20);
    expect(text.ctx.fillText).toHaveBeenNthCalledWith(2, "World", 10, 45);
  });

  it("hit-tests every shape kind and returns the topmost shape", () => {
    const pen: DrawShape = {
      id: "pen",
      kind: "pen",
      color: RED,
      strokeWidth: 4,
      points: [
        { x: 0, y: 0 },
        { x: 100, y: 0 },
      ],
    };
    expect(hitTestShape([pen], 50, 3)?.id).toBe("pen");
    expect(hitTestShape([pen], 50, 20)).toBeNull();

    const highlighter: DrawShape = {
      id: "highlighter",
      kind: "highlighter",
      color: RED,
      strokeWidth: 4,
      points: [
        { x: 0, y: 0 },
        { x: 100, y: 0 },
      ],
    };
    expect(hitTestShape([highlighter], 50, 11)?.id).toBe("highlighter");
    expect(hitTestShape([pen], 50, 11)).toBeNull();

    const arrow: DrawShape = {
      id: "arrow",
      kind: "arrow",
      color: RED,
      strokeWidth: 4,
      start: { x: 0, y: 0 },
      end: { x: 100, y: 0 },
    };
    expect(hitTestShape([arrow], 50, 0)?.id).toBe("arrow");
    expect(hitTestShape([arrow], 50, 40)).toBeNull();

    const rect: DrawShape = {
      id: "rect",
      kind: "rect",
      color: RED,
      strokeWidth: 4,
      start: { x: 0, y: 0 },
      end: { x: 100, y: 60 },
    };
    expect(hitTestShape([rect], 50, 0)?.id).toBe("rect");
    expect(hitTestShape([rect], 50, 30)).toBeNull();

    const ellipse: DrawShape = {
      id: "ellipse",
      kind: "ellipse",
      color: RED,
      strokeWidth: 4,
      start: { x: 0, y: 0 },
      end: { x: 100, y: 60 },
    };
    expect(hitTestShape([ellipse], 0, 30)?.id).toBe("ellipse");
    expect(hitTestShape([ellipse], 50, 30)).toBeNull();
    expect(hitTestShape([ellipse], 200, 200)).toBeNull();

    const text: DrawShape = {
      id: "text",
      kind: "text",
      color: RED,
      strokeWidth: 4,
      x: 10,
      y: 20,
      text: "Hello\nWorld",
    };
    expect(hitTestShape([text], 20, 30)?.id).toBe("text");
    expect(hitTestShape([text], 200, 200)).toBeNull();

    const top: DrawShape = {
      ...rect,
      id: "rect-top",
      start: { x: 100, y: 0 },
      end: { x: 200, y: 60 },
    };
    expect(hitTestShape([rect, top], 100, 30)?.id).toBe("rect-top");
  });

  it("erases whole shapes and keeps undo, redo and clear immutable", () => {
    const rect: DrawShape = {
      id: "rect",
      kind: "rect",
      color: RED,
      strokeWidth: 4,
      start: { x: 0, y: 0 },
      end: { x: 100, y: 60 },
    };
    const pen: DrawShape = {
      id: "pen",
      kind: "pen",
      color: RED,
      strokeWidth: 4,
      points: [
        { x: 0, y: 100 },
        { x: 100, y: 100 },
      ],
    };

    const initial = createDrawHistory([rect]);
    const withPen = addShape(initial, pen);
    expect(initial.present).toEqual([rect]);
    expect(withPen.present.map((shape) => shape.id)).toEqual(["rect", "pen"]);
    expect(canUndo(withPen)).toBe(true);
    expect(canRedo(withPen)).toBe(false);

    const missed = eraseShapeAt(withPen, 500, 500);
    expect(missed).toBe(withPen);

    const erased = eraseShapeAt(withPen, 50, 100);
    expect(erased.present.map((shape) => shape.id)).toEqual(["rect"]);

    const undone = undo(erased);
    expect(undone.present.map((shape) => shape.id)).toEqual(["rect", "pen"]);
    expect(canRedo(undone)).toBe(true);

    const redone = redo(undone);
    expect(redone.present.map((shape) => shape.id)).toEqual(["rect"]);

    const cleared = clear(redone);
    expect(cleared.present).toEqual([]);
    expect(canUndo(cleared)).toBe(true);
    expect(undo(cleared).present.map((shape) => shape.id)).toEqual(["rect"]);

    expect(removeShape(withPen, "missing")).toBe(withPen);
  });

  it("composes annotated PNGs with progressive downscaling", async () => {
    const widths: number[] = [];
    const scales: Array<[number, number]> = [];
    const drawImages: Array<[number, number, number, number]> = [];
    const createCanvas = (width: number, height: number) => {
      widths.push(width);
      const ctx = {
        clearRect: vi.fn(),
        drawImage: vi.fn(
          (
            _image: unknown,
            dx: number,
            dy: number,
            targetWidth: number,
            targetHeight: number,
          ) => {
            drawImages.push([dx, dy, targetWidth, targetHeight]);
          },
        ),
        save: vi.fn(),
        restore: vi.fn(),
        scale: vi.fn((x: number, y: number) => {
          scales.push([x, y]);
        }),
        beginPath: vi.fn(),
        moveTo: vi.fn(),
        lineTo: vi.fn(),
        stroke: vi.fn(),
        arc: vi.fn(),
        fill: vi.fn(),
      };
      return {
        width,
        height,
        getContext: () => ctx,
      } as unknown as HTMLCanvasElement;
    };
    const background = {
      width: 1000,
      height: 500,
    } as unknown as HTMLCanvasElement;
    const shape: DrawShape = {
      id: "line",
      kind: "pen",
      color: RED,
      strokeWidth: 2,
      points: [
        { x: 1, y: 1 },
        { x: 2, y: 2 },
      ],
    };
    const encodePng = vi.fn(
      async (canvas: HTMLCanvasElement) =>
        new Blob([new Uint8Array(canvas.width)], { type: "image/png" }),
    );

    const blob = await composeAnnotatedPng(background, [shape], {
      createCanvas,
      encodePng,
      maxBytes: 1,
    });
    expect(widths).toEqual([1000, 850, 700, 550, 400]);
    expect(scales).toEqual([
      [1, 1],
      [0.85, 0.85],
      [0.7, 0.7],
      [0.55, 0.55],
      [0.4, 0.4],
    ]);
    expect(drawImages[0]).toEqual([0, 0, 1000, 500]);
    expect(drawImages[4]).toEqual([0, 0, 400, 200]);
    expect(encodePng).toHaveBeenCalledTimes(5);
    expect(blob.size).toBe(400);

    widths.length = 0;
    scales.length = 0;
    encodePng.mockClear();
    const stopped = await composeAnnotatedPng(background, [], {
      createCanvas,
      encodePng,
      maxBytes: 900,
    });
    expect(widths).toEqual([1000, 850]);
    expect(encodePng).toHaveBeenCalledTimes(2);
    expect(stopped.size).toBe(850);
  });
});

describe("BrowserDrawOverlay", () => {
  const originalToBlob = HTMLCanvasElement.prototype.toBlob;

  beforeEach(() => {
    Object.defineProperty(HTMLCanvasElement.prototype, "toBlob", {
      configurable: true,
      writable: true,
      value(callback: BlobCallback) {
        callback(new Blob(["png"], { type: "image/png" }));
      },
    });
  });

  afterEach(() => {
    Object.defineProperty(HTMLCanvasElement.prototype, "toBlob", {
      configurable: true,
      writable: true,
      value: originalToBlob,
    });
    window.localStorage.clear();
  });

  it("switches tools, colors and stroke widths", async () => {
    const user = userEvent.setup();
    render(
      <BrowserDrawOverlay
        open
        backgroundUrl={null}
        onClose={() => undefined}
      />,
    );

    const pen = screen.getByRole("button", { name: "Pen" });
    const arrow = screen.getByRole("button", { name: "Arrow" });
    expect(pen).toHaveAttribute("aria-pressed", "true");
    expect(arrow).toHaveAttribute("aria-pressed", "false");

    await user.click(arrow);
    expect(arrow).toHaveAttribute("aria-pressed", "true");
    expect(pen).toHaveAttribute("aria-pressed", "false");

    const blue = screen.getByRole("button", { name: "Blue" });
    await user.click(blue);
    expect(blue).toHaveAttribute("aria-pressed", "true");

    const width8 = screen.getByRole("button", { name: "Stroke width 8px" });
    await user.click(width8);
    expect(width8).toHaveAttribute("aria-pressed", "true");

    expect(
      screen.getAllByRole("button", {
        name: /^(Red|Orange|Yellow|Green|Blue|Black|White)$/,
      }),
    ).toHaveLength(7);
    expect(
      screen.getAllByRole("button", { name: /^Stroke width / }),
    ).toHaveLength(3);
  });

  it("closes through the shared Escape layer", async () => {
    const onClose = vi.fn();
    render(<BrowserDrawOverlay open backgroundUrl={null} onClose={onClose} />);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });

  it("exports the annotated PNG and invokes onAttachToThread", async () => {
    const user = userEvent.setup();
    const onAttachToThread = vi.fn(async (_blob: Blob) => {});
    render(
      <BrowserDrawOverlay
        open
        backgroundUrl={null}
        onClose={() => undefined}
        onAttachToThread={onAttachToThread}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Attach to thread" }));
    await waitFor(() => expect(onAttachToThread).toHaveBeenCalledTimes(1));
    const blob = onAttachToThread.mock.calls[0][0];
    expect(blob).toBeInstanceOf(Blob);
    expect(blob.type).toBe("image/png");
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Attached to thread",
    );
  });

  it("renders the localized Chinese toolbar labels", () => {
    render(
      <I18nProvider language="zh">
        <BrowserDrawOverlay
          open
          backgroundUrl={null}
          onClose={() => undefined}
        />
      </I18nProvider>,
    );

    expect(screen.getByRole("button", { name: "画笔" })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "附加到会话" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "复制 PNG" }),
    ).toBeInTheDocument();
  });
});
