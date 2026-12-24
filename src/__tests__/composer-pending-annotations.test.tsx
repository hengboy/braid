import type { AttachmentInfo, Thread } from "@braid/protocol-ts";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ComponentProps } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Composer, type ComposerInputState } from "../features/thread/Composer";
import {
  type ComposerAnnotation,
  type ComposerContext,
  formatComposerAnnotationsAsMarkdown,
} from "../lib/composer-annotations";
import { requestComposerAnnotationUpdate } from "../lib/composer-insert";

function attachmentFixture(
  attachmentId: string,
  name = `${attachmentId}.png`,
): AttachmentInfo {
  return {
    attachment_id: attachmentId,
    thread_id: "thread-annotate",
    name,
    mime_type: "image/png",
    size_bytes: 12,
    sha256: "a".repeat(64),
    created_at: 1,
  };
}

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-annotate",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Annotate target",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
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
    reactComponents: ["SaveButton"],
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

function renderComposer(
  options: {
    initialInput?: Partial<ComposerInputState>;
    onSubmit?: ComponentProps<typeof Composer>["onSubmit"];
    onInputChange?: (input: ComposerInputState) => void;
    onEditAnnotation?: (annotation: ComposerAnnotation) => void;
    thread?: Thread;
  } = {},
) {
  const onSubmit = options.onSubmit ?? vi.fn();
  const onInputChange = options.onInputChange ?? vi.fn();
  render(
    <Composer
      thread={options.thread ?? threadFixture()}
      running={false}
      onSubmit={onSubmit}
      initialInput={options.initialInput}
      onInputChange={onInputChange}
      onEditAnnotation={options.onEditAnnotation}
    />,
  );
  return { onSubmit, onInputChange };
}

afterEach(() => {
  window.localStorage.clear();
});

describe("composer pending annotations", () => {
  it("starts collapsed, expands to page rows and edits or deletes annotations", async () => {
    const user = userEvent.setup();
    const annotation = annotationFixture();
    const onEditAnnotation = vi.fn();
    renderComposer({
      initialInput: {
        text: "",
        attachments: [],
        selectedExtensions: [],
        annotations: [annotation],
        contexts: [],
      },
      onEditAnnotation,
    });

    expect(screen.getByTestId("composer-comments-header")).toHaveTextContent(
      "1 Comment",
    );
    expect(screen.queryByTestId("composer-comments-popover")).toBeNull();

    await user.click(screen.getByTestId("composer-comments-toggle"));
    const popover = screen.getByRole("dialog", {
      name: "Pending annotations",
    });
    expect(popover).toHaveAttribute("data-testid", "composer-comments-popover");
    expect(within(popover).getByText("Example page")).toBeInTheDocument();

    const item = within(popover).getByTestId("composer-annotation-item");
    expect(item).toHaveTextContent("Save");
    expect(item).toHaveTextContent("Make it blue");
    expect(
      within(item).getByTestId("composer-annotation-thumb"),
    ).toHaveAttribute("src", annotation.thumbnailDataUrl ?? "");

    await user.click(within(item).getByTestId("composer-annotation-edit"));
    expect(onEditAnnotation).toHaveBeenCalledWith(annotation);

    await user.click(within(item).getByTestId("composer-annotation-remove"));
    expect(screen.queryByTestId("composer-annotation-item")).toBeNull();
    expect(screen.queryByTestId("composer-comments-header")).toBeNull();
  });

  it("opens an annotation thumbnail in a lightbox without closing the list", async () => {
    const user = userEvent.setup();
    const annotation = annotationFixture();
    renderComposer({
      initialInput: {
        text: "",
        attachments: [],
        selectedExtensions: [],
        annotations: [annotation],
        contexts: [],
      },
    });

    await user.click(screen.getByTestId("composer-comments-toggle"));
    const thumb = screen.getByTestId("composer-annotation-thumb");
    expect(
      screen.getByRole("button", { name: "Open image Save" }),
    ).toContainElement(thumb);

    await user.click(thumb);
    const lightbox = screen.getByRole("dialog", { name: "Image: Save" });
    expect(within(lightbox).getByRole("img")).toHaveAttribute(
      "src",
      annotation.thumbnailDataUrl ?? "",
    );
    await user.click(within(lightbox).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Image: Save" })).toBeNull();
    expect(
      screen.getByRole("dialog", { name: "Pending annotations" }),
    ).toBeInTheDocument();

    await user.click(thumb);
    expect(
      screen.getByRole("dialog", { name: "Image: Save" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Image: Save" })).toBeNull();
    });
    expect(
      screen.getByRole("dialog", { name: "Pending annotations" }),
    ).toBeInTheDocument();
  });

  it("shows the plural count, placeholder preview and disables edit when unavailable", async () => {
    const user = userEvent.setup();
    renderComposer({
      initialInput: {
        text: "",
        attachments: [],
        selectedExtensions: [],
        annotations: [
          annotationFixture({ thumbnailDataUrl: null }),
          annotationFixture({
            id: "ann-2",
            selector: "#cancel",
            textSnippet: "",
            comment: "",
          }),
        ],
        contexts: [],
      },
    });

    expect(screen.getByTestId("composer-comments-header")).toHaveTextContent(
      "2 Comments",
    );
    await user.click(screen.getByTestId("composer-comments-toggle"));
    const items = screen.getAllByTestId("composer-annotation-item");
    expect(items).toHaveLength(2);
    const first = items[0] as HTMLElement;
    expect(within(first).queryByTestId("composer-annotation-thumb")).toBeNull();
    expect(within(first).getByText("No element preview")).toBeInTheDocument();
    const editButton = within(first).getByTestId("composer-annotation-edit");
    expect(editButton).toBeDisabled();
    expect(editButton).toHaveAttribute(
      "title",
      "Editing annotations is unavailable",
    );
    // A missing comment falls back to the locator summary.
    expect(items[1]).toHaveTextContent("#cancel");
  });

  it("renders context tiles and quote lines and removes the pair from either control", async () => {
    const user = userEvent.setup();
    const first = contextFixture({
      id: "ctx-a",
      formatted: '<button> "Save" · example.com',
    });
    const second = contextFixture({
      id: "ctx-b",
      formatted: '<a> "Docs" · example.com',
      thumbnailDataUrl: null,
    });
    renderComposer({
      initialInput: {
        text: "",
        attachments: [],
        selectedExtensions: [],
        annotations: [],
        contexts: [first, second],
      },
    });

    expect(screen.getAllByTestId("composer-context-attachment")).toHaveLength(
      2,
    );
    expect(screen.getAllByTestId("composer-context-quote")).toHaveLength(2);
    expect(screen.getByText(first.formatted)).toBeInTheDocument();
    expect(screen.getByText(second.formatted)).toBeInTheDocument();

    const firstRemove = screen.getAllByTestId(
      "composer-context-line-remove",
    )[0];
    expect(firstRemove).toBeDefined();
    if (firstRemove) {
      await user.click(firstRemove);
    }
    expect(screen.queryByText(first.formatted)).toBeNull();
    expect(screen.getAllByTestId("composer-context-attachment")).toHaveLength(
      1,
    );
    expect(screen.getAllByTestId("composer-context-quote")).toHaveLength(1);

    await user.click(screen.getByTestId("composer-context-remove"));
    expect(screen.queryByTestId("composer-context-attachment")).toBeNull();
    expect(screen.queryByTestId("composer-context-quote")).toBeNull();
  });

  it("sends annotations, contexts and typed text with deduplicated attachment ids and clears the draft", async () => {
    const user = userEvent.setup();
    const annotations = [
      annotationFixture({ attachment: attachmentFixture("att-ann") }),
      annotationFixture({
        id: "ann-2",
        selector: "#cancel",
        attachment: attachmentFixture("att-shared"),
      }),
    ];
    const contexts = [
      contextFixture({ attachment: attachmentFixture("att-ctx") }),
      contextFixture({
        id: "ctx-2",
        formatted: '<a> "Docs" · example.com',
        attachment: attachmentFixture("att-shared"),
      }),
    ];
    const { onSubmit, onInputChange } = renderComposer({
      initialInput: {
        text: "",
        attachments: [
          attachmentFixture("att-shared"),
          attachmentFixture("att-normal"),
        ],
        selectedExtensions: [],
        annotations,
        contexts,
      },
    });

    const field = screen.getByRole("textbox", { name: "Message" });
    await user.type(field, "Please fix it");
    await user.keyboard("{Enter}");

    const expectedMessage = [
      formatComposerAnnotationsAsMarkdown(annotations),
      contexts.map((context) => context.formatted).join("\n"),
      "Please fix it",
    ].join("\n\n");
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: expectedMessage,
        attachments: ["att-ann", "att-shared", "att-ctx", "att-normal"],
      }),
    );
    await waitFor(() => {
      expect(screen.queryByTestId("composer-comments-header")).toBeNull();
    });
    expect(screen.queryByTestId("composer-context-quote")).toBeNull();
    expect(screen.queryByTestId("composer-context-attachment")).toBeNull();
    expect(field.textContent).toBe("");
    expect(onInputChange).toHaveBeenLastCalledWith(
      expect.objectContaining({
        text: "",
        annotations: [],
        contexts: [],
      }),
    );
  });

  it("allows sending with only pending annotations", async () => {
    const user = userEvent.setup();
    const annotation = annotationFixture();
    const { onSubmit } = renderComposer({
      initialInput: {
        text: "",
        attachments: [],
        selectedExtensions: [],
        annotations: [annotation],
        contexts: [],
      },
    });

    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: formatComposerAnnotationsAsMarkdown([annotation]),
        attachments: ["att-ann"],
      }),
    );
  });

  it("keeps pending annotations and contexts when the submission is refused", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn(async () => false);
    renderComposer({
      initialInput: {
        text: "",
        attachments: [],
        selectedExtensions: [],
        annotations: [annotationFixture()],
        contexts: [contextFixture()],
      },
      onSubmit,
    });

    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId("composer-comments-header")).toBeInTheDocument();
    expect(screen.getByTestId("composer-context-quote")).toBeInTheDocument();
  });

  it("updates a pending annotation comment from the annotation update event", async () => {
    const user = userEvent.setup();
    const annotation = annotationFixture({ comment: "old comment" });
    renderComposer({
      initialInput: {
        text: "",
        attachments: [],
        selectedExtensions: [],
        annotations: [annotation],
        contexts: [],
      },
    });

    act(() => {
      requestComposerAnnotationUpdate(
        threadFixture().thread_id,
        annotation.id,
        "new comment",
      );
    });
    await user.click(screen.getByTestId("composer-comments-toggle"));
    const item = screen.getByTestId("composer-annotation-item");
    expect(item).toHaveTextContent("new comment");
    expect(item).not.toHaveTextContent("old comment");
  });
});
