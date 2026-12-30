import type {
  Activity,
  Approval,
  AttachmentInfo,
  SubagentSummary,
  ToolCallProgress,
  Turn,
  TurnItem,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { MarkdownText } from "@/components/agentic/markdown-text";
import { MessageBubble } from "@/components/agentic/message-bubble";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";
import {
  type ComposerAnnotation,
  formatComposerAnnotationsAsMarkdown,
} from "@/lib/composer-annotations";

const platformHarness = vi.hoisted(() => ({
  saveTextFile: vi.fn(
    async (_request: {
      suggestedName: string;
      content: string;
    }): Promise<string | null> => "/tmp/reply.md",
  ),
}));

vi.mock("@/platform", () => ({
  platformMode: "web",
  getPlatform: vi.fn(async () => ({
    saveTextFile: platformHarness.saveTextFile,
  })),
}));

function makeTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    reasoning_effort: "high",
    user_message: { text: "Implement the timeline redesign", attachments: [] },
    usage: null,
    error_code: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: 1_700_000_012_000,
    assistant_message: "Done.",
    reasoning_summary: null,
    assistant_blob_sha256: null,
    checkpoint_id: null,
    tool_calls: [],
    items: [],
    rolled_back_at: null,
    rolled_back_by_checkpoint_id: null,
    ...overrides,
  };
}

function makeSubagent(
  overrides: Partial<SubagentSummary> = {},
): SubagentSummary {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    title: "Implement timeline diff view",
    status: "completed",
    progress: null,
    result_preview: "Updated diff view and verified unit tests.",
    error_code: null,
    started_at: 1_700_000_002_000,
    finished_at: 1_700_000_005_200,
    capabilities: {
      native_child_events: true,
      steer: false,
      cancel: false,
      child_approval: false,
      session_fork: false,
    },
    item_count: 4,
    last_sequence: 4,
    isolated_browser_only: false,
    ...overrides,
  };
}

function composerAnnotationFixture(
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
    thumbnailDataUrl: null,
    attachment: null,
    ...overrides,
  };
}

function attachmentFixture(
  overrides: Partial<AttachmentInfo> = {},
): AttachmentInfo {
  return {
    attachment_id: "att-1",
    thread_id: "thread-1",
    name: "shot.txt",
    mime_type: "text/plain",
    size_bytes: 4,
    sha256: "a".repeat(64),
    created_at: 1,
    ...overrides,
  };
}

describe("user message composer annotations", () => {
  it("shows a comment pill, hides annotation markdown and renders typed text with attachments", async () => {
    const user = userEvent.setup();
    const annotation = composerAnnotationFixture();
    const raw = `${formatComposerAnnotationsAsMarkdown([annotation])}\n\nPlease fix the button`;
    const { container } = render(
      <MessageBubble
        author="user"
        text={raw}
        attachments={[attachmentFixture()]}
        getAttachment={vi.fn(async () => new Blob())}
      />,
    );

    const pill = screen.getByTestId("message-comments-pill");
    expect(pill).toHaveTextContent("1 Comment");
    expect(pill).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("message-comments-detail")).toBeNull();
    expect(container.textContent).not.toContain("Element context");
    expect(container.textContent).not.toContain("Make it blue");
    expect(screen.getByText("Please fix the button")).toBeInTheDocument();
    expect(screen.getByTitle("shot.txt")).toBeInTheDocument();

    await user.click(pill);
    expect(pill).toHaveAttribute("aria-expanded", "true");
    const detail = screen.getByTestId("message-comments-detail");
    const item = within(detail).getByTestId("message-comments-item");
    expect(item).toHaveTextContent("Example page");
    expect(item).toHaveTextContent("Save");
    expect(item).toHaveTextContent("Make it blue");
  });

  it("renders a comment-only turn without the user bubble and hides annotation screenshots", () => {
    const annotation = composerAnnotationFixture();
    const { container } = render(
      <MessageBubble
        author="user"
        text={formatComposerAnnotationsAsMarkdown([annotation])}
        attachments={[
          attachmentFixture({
            name: "annotation-shot.png",
            mime_type: "image/png",
          }),
        ]}
        getAttachment={vi.fn(async () => new Blob())}
      />,
    );

    const article = container.querySelector('[data-message-author="user"]');
    expect(article?.className).not.toContain("bg-surface-muted/90");
    expect(screen.queryByTitle("annotation-shot.png")).toBeNull();
    expect(screen.getByTestId("message-comments-pill")).toHaveTextContent(
      "1 Comment",
    );
  });

  it("keeps non-image attachments visible on a comment-only turn", () => {
    const annotation = composerAnnotationFixture();
    render(
      <MessageBubble
        author="user"
        text={formatComposerAnnotationsAsMarkdown([annotation])}
        attachments={[
          attachmentFixture({
            attachment_id: "att-shot",
            name: "annotation-shot.png",
            mime_type: "image/png",
          }),
          attachmentFixture({
            attachment_id: "att-pdf",
            name: "notes.pdf",
            mime_type: "application/pdf",
          }),
        ]}
        getAttachment={vi.fn(async () => new Blob())}
      />,
    );

    expect(screen.queryByTitle("annotation-shot.png")).toBeNull();
    expect(screen.getByTitle("notes.pdf")).toBeInTheDocument();
  });

  it("renders a context-only turn with styled context lines", () => {
    const { container } = render(
      <MessageBubble
        author="user"
        text={'<div> "生成图片" · www.google.com'}
      />,
    );

    const contextLines = screen.getByTestId("message-context-lines");
    expect(contextLines).toHaveTextContent('<div> "生成图片" · www.google.com');
    expect(screen.queryByTestId("message-comments-pill")).toBeNull();
    expect(container.textContent).toContain(
      '<div> "生成图片" · www.google.com',
    );
  });

  it("styles bare tag context lines", () => {
    render(<MessageBubble author="user" text="<button>" />);
    expect(screen.getByTestId("message-context-lines")).toHaveTextContent(
      "<button>",
    );
  });

  it("keeps a context-shaped line inside later typed text", () => {
    const annotation = composerAnnotationFixture();
    const raw = [
      formatComposerAnnotationsAsMarkdown([annotation]),
      "",
      '<button> "Save" · example.com',
      "",
      "Fix this snippet:",
      "",
      "```html",
      '<button> "Save" · example.com',
      "```",
    ].join("\n");
    const { container } = render(<MessageBubble author="user" text={raw} />);

    const contextLines = screen.getByTestId("message-context-lines");
    expect(
      contextLines.textContent?.match(/<button> "Save" · example\.com/g),
    ).toHaveLength(1);
    expect(
      container.textContent?.match(/<button> "Save" · example\.com/g),
    ).toHaveLength(2);
    expect(container.textContent).toContain("Fix this snippet:");
  });

  it("pluralises comments, lists every entry and styles context lines in the remaining text", async () => {
    const user = userEvent.setup();
    const annotations = [
      composerAnnotationFixture(),
      composerAnnotationFixture({
        id: "ann-2",
        textSnippet: "",
        selector: "#cancel",
        comment: "",
      }),
    ];
    const raw = `${formatComposerAnnotationsAsMarkdown(annotations)}\n\n<button> "Save" · example.com\n\nAlso check the header`;
    const { container } = render(<MessageBubble author="user" text={raw} />);

    const pill = screen.getByTestId("message-comments-pill");
    expect(pill).toHaveTextContent("2 Comments");
    const contextLines = screen.getByTestId("message-context-lines");
    expect(contextLines).toHaveTextContent('<button> "Save" · example.com');
    expect(container.textContent).toContain("Also check the header");

    await user.click(pill);
    const items = within(
      screen.getByTestId("message-comments-detail"),
    ).getAllByTestId("message-comments-item");
    expect(items).toHaveLength(2);
    expect(items[1]).toHaveTextContent("#cancel");
    expect(items[1]).toHaveTextContent("No comment");
  });

  it("leaves a plain user message unchanged", () => {
    const { container } = render(
      <MessageBubble author="user" text="Plain prompt" />,
    );

    expect(screen.queryByTestId("message-comments-pill")).toBeNull();
    expect(screen.getByText("Plain prompt")).toBeInTheDocument();
    expect(
      container.querySelector('[data-message-author="user"]')?.className,
    ).toContain("bg-surface-muted/90");
  });
});

describe("session detail timeline redesign", () => {
  it("keeps the first user prompt clear of the timeline top edge", () => {
    const earlyActivity: Activity = {
      activity_id: "act-early",
      thread_id: "thread-1",
      turn_id: null,
      kind: "system",
      summary: "Workspace ready",
      payload: null,
      created_at: 1_699_999_999_000,
    };
    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            turn_id: "turn-first",
            user_message: { text: "First prompt", attachments: [] },
          }),
          makeTurn({
            turn_id: "turn-second",
            ordinal: 2,
            user_message: { text: "Second prompt", attachments: [] },
          }),
        ]}
        activities={[earlyActivity]}
      />,
    );

    const turns = container.querySelectorAll("[data-turn-id]");
    expect(turns).toHaveLength(2);
    expect(turns[0]).toHaveClass("pt-6");
    expect(
      turns[0]?.querySelector('[data-message-author="user"]'),
    ).not.toBeNull();
    expect(turns[1]).toHaveClass("py-3");
    expect(turns[1]).not.toHaveClass("pt-6");
  });

  it("renders separate Brain thinking rows per reasoning item and expandable Q&A + delegation rows", async () => {
    const user = userEvent.setup();
    const onOpenSubagent = vi.fn();

    const items: TurnItem[] = [
      {
        item_id: "i-1",
        ordinal: 0,
        kind: "reasoning",
        text: "First check the existing layout constraints.",
        created_at: 1_700_000_001_000,
      },
      {
        item_id: "i-2",
        ordinal: 1,
        kind: "user_question",
        approval_id: "app-q1",
        payload: {
          questions: [
            {
              id: "q1",
              text: "Which icon should Thinking use?",
              answer: "Keep Braid brain",
            },
          ],
          answers: ["Keep Braid brain"],
        },
        created_at: 1_700_000_002_000,
      },
      {
        item_id: "i-3",
        ordinal: 2,
        kind: "reasoning",
        text: "Confirmed brain icon; delegating implementation next.",
        created_at: 1_700_000_003_000,
      },
      {
        item_id: "i-4",
        ordinal: 3,
        kind: "subagent",
        subagent_id: "sa-1",
        text: "Implement timeline diff view",
        created_at: 1_700_000_004_000,
      },
      {
        item_id: "i-5",
        ordinal: 4,
        kind: "assistant_text",
        text: "All steps completed.",
        created_at: 1_700_000_006_000,
      },
    ];

    const turn = makeTurn({ items, assistant_message: "All steps completed." });

    const { container } = render(
      <VirtualTimeline
        turns={[turn]}
        subagents={[makeSubagent()]}
        onOpenSubagent={onOpenSubagent}
      />,
    );

    // The finished reply offers the save control; the user's own prompt never does.
    const saveButtons = screen.getAllByRole("button", {
      name: "Save as Markdown file",
    });
    expect(saveButtons).toHaveLength(1);
    expect(
      saveButtons[0]?.closest('[data-message-author="assistant"]'),
    ).not.toBeNull();

    // The saved name comes from the turn's prompt, and the body is the reply text.
    await user.click(saveButtons[0] as HTMLElement);
    await waitFor(() =>
      expect(platformHarness.saveTextFile).toHaveBeenCalledWith(
        expect.objectContaining({
          suggestedName: expect.stringMatching(/^Implement-the-/),
          content: "All steps completed.",
        }),
      ),
    );

    const thoughts = container.querySelectorAll("details[data-work-reasoning]");
    expect(thoughts).toHaveLength(2);
    expect(thoughts[0]?.querySelector(".lucide-brain")).not.toBeNull();
    expect(thoughts[1]?.querySelector(".lucide-brain")).not.toBeNull();
    expect(container.querySelector(".lucide-lightbulb")).toBeNull();

    // Answered user input renders as a left-aligned expandable row.
    const questionRow = container.querySelector("[data-question-reply]");
    expect(questionRow).not.toBeNull();
    expect(questionRow?.textContent).toContain(
      "Which icon should Thinking use?",
    );
    expect(questionRow?.textContent).toContain("Keep Braid brain");

    const toggleQuestion = within(questionRow as HTMLElement).getAllByRole(
      "button",
    )[0]!;
    await user.click(toggleQuestion);
    expect(toggleQuestion).toHaveAttribute("aria-expanded", "true");

    // Subagent delegation row uses English UI copy and opens the trace tab on click.
    const delegationRow = container.querySelector(
      '[data-subagent-delegation="sa-1"]',
    );
    expect(delegationRow).not.toBeNull();
    expect(delegationRow?.textContent).toContain("Delegated implementation");
    expect(delegationRow?.textContent).toContain("Done");
    await user.click(
      within(delegationRow as HTMLElement).getByRole("button", {
        name: "Open trace",
      }),
    );
    expect(onOpenSubagent).toHaveBeenCalledWith("sa-1");
  });

  it("renders a read-only Waiting for your input row in the timeline for pending questions", async () => {
    const user = userEvent.setup();
    const onFocusPendingQuestion = vi.fn();

    const pending: Approval = {
      approval_id: "app-pending",
      thread_id: "thread-1",
      turn_id: "turn-1",
      kind: "user_input_question",
      status: "pending",
      request: {
        tool_name: null,
        command: null,
        payload: {
          questions: [
            {
              id: "q1",
              text: "Should commit file lists hide git diff counts?",
              options: [{ label: "Yes, hide diff counts", value: "yes" }],
            },
          ],
        },
      },
      created_at: 1_700_000_002_000,
      decision: null,
      resolved_by_client: null,
      resolved_at: null,
    };

    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ status: "running", assistant_message: null })]}
        approvals={[pending]}
        onFocusPendingQuestion={onFocusPendingQuestion}
      />,
    );

    const row = container.querySelector("[data-user-input-pending]");
    expect(row).not.toBeNull();
    expect(row?.textContent).toContain("Waiting for your input");
    expect(row?.querySelector('[data-status-ring="waiting"]')).not.toBeNull();
    expect(row?.textContent).toContain(
      "Should commit file lists hide git diff counts?",
    );

    await user.click(
      within(row as HTMLElement).getByRole("button", { name: /^Waiting · 1$/ }),
    );
    expect(onFocusPendingQuestion).toHaveBeenCalledTimes(1);

    // Expanding shows the read-only preview of options without a submit form.
    await user.click(
      within(row as HTMLElement).getByRole("button", {
        name: "Preview pending questions",
      }),
    );
    expect(row?.textContent).toContain("Yes, hide diff counts");
  });

  it("expands edit tool groups to file diffs (including input fallback) and appends Changed files summary", async () => {
    const user = userEvent.setup();
    const onOpenDiff = vi.fn();

    const editTool: ToolCallProgress = {
      tool_call_id: "tc-edit-1",
      name: "edit",
      category: "file_change",
      title: "",
      status: "completed",
      input: JSON.stringify({
        file_path: "src/app/example.ts",
        oldString: "const value = 1;",
        newString: "const value = 2;\nconst next = 3;",
      }),
      output_preview: null,
      blob_sha256: null,
      metadata: {
        files: [
          {
            path: "src/app/example.ts",
            additions: null,
            deletions: null,
            diff: null,
          },
        ],
        todos: [],
      },
    };
    const skillTool: ToolCallProgress = {
      tool_call_id: "tc-skill-1",
      name: "skill",
      category: "skill",
      title: "",
      status: "completed",
      input: JSON.stringify({ id: "git-commit" }),
      output_preview:
        '<skill_content name="git-commit">\n# Git Commit Skill\nCreate a scoped commit.\n</skill_content>',
      blob_sha256: null,
      metadata: { files: [], todos: [] },
    };

    const turn = makeTurn({ tool_calls: [skillTool, editTool] });
    const { container } = render(
      <VirtualTimeline turns={[turn]} onOpenDiff={onOpenDiff} />,
    );

    // Skill tool never degrades to bare "skill"; expanding reveals its skill name and brief.
    const workGroup = container.querySelector('[data-tool-group="work"]');
    expect(workGroup).not.toBeNull();
    await user.click(
      within(workGroup as HTMLElement).getByRole("button", {
        name: /used 1 skill/i,
      }),
    );
    expect(workGroup?.textContent).toContain("Skill · git-commit");
    expect(workGroup?.textContent).toContain("Git Commit Skill");

    // Edit group expands to the file list with computed +2 / -1 and inline unified diff.
    const editGroup = container.querySelector('[data-tool-group="edit"]');
    expect(editGroup).not.toBeNull();
    expect(editGroup?.textContent).toContain("Edited 1 file");
    expect(editGroup?.textContent).toContain("+2");
    expect(editGroup?.textContent).toContain("-1");

    await user.click(
      within(editGroup as HTMLElement).getByRole("button", {
        name: /Edited 1 file/i,
      }),
    );
    const fileRowBtn = editGroup
      ?.querySelector('[title="src/app/example.ts"]')
      ?.closest("button");
    expect(fileRowBtn).not.toBeNull();
    await user.click(fileRowBtn as HTMLElement);
    expect(editGroup?.textContent).toContain("-const value = 1;");
    expect(editGroup?.textContent).toContain("+const value = 2;");

    // Turn-end Changed files summary card is appended automatically.
    const summaryCard = container.querySelector("[data-changed-files-summary]");
    expect(summaryCard).not.toBeNull();
    await user.click(
      within(summaryCard as HTMLElement).getByRole("button", {
        name: "Open Review",
      }),
    );
    expect(onOpenDiff).toHaveBeenCalledTimes(1);
  });

  it("separates glued Status headings, folds Verification details, and renders user Markdown commit file lists without diff stats", async () => {
    const user = userEvent.setup();
    const glued = [
      "Implementation finished cleanly.## Status",
      "Completed",
      "## Summary",
      "Redesigned the conversation timeline layout.",
      "## Evidence",
      "- `pnpm typecheck` passed",
      "- `pnpm test` passed",
      "## Open items",
      "- Follow up on desktop smoke check.",
    ].join("\n");

    const { container } = render(
      <MarkdownText text={glued} enhanceCompletionReport />,
    );

    expect(container.textContent).toContain("Implementation finished cleanly.");
    const report = container.querySelector("[data-completion-report]");
    expect(report).not.toBeNull();
    expect(report?.textContent).toContain("Done");
    expect(report?.textContent).toContain(
      "Redesigned the conversation timeline layout.",
    );
    expect(report?.textContent).toContain("Open items");

    // Verification details start folded and expand on click.
    expect(report?.textContent).not.toContain("pnpm typecheck");
    const toggle = within(report as HTMLElement).getByRole("button", {
      name: /Verification details \(2 items\)/i,
    });
    await user.click(toggle);
    expect(report?.textContent).toContain("pnpm typecheck");

    // User commit prompt renders Markdown preview and commit file list without +A / -D stats.
    const commitPrompt = [
      "## Commit scope",
      "",
      "Please commit these **verified** files:",
      "",
      "```",
      "src/components/agentic/thought-row.tsx",
      "src/features/thread/turn-segments.ts (NEW)",
      "```",
    ].join("\n");
    const { container: userContainer } = render(
      <MessageBubble author="user" text={commitPrompt} />,
    );

    expect(
      within(userContainer).getByRole("heading", {
        level: 2,
        name: "Commit scope",
      }),
    ).toBeInTheDocument();
    expect(within(userContainer).getByText("verified").tagName).toBe("STRONG");
    const commitCard = userContainer.querySelector(
      "[data-commit-files-summary]",
    );
    expect(commitCard).not.toBeNull();
    expect(commitCard?.textContent).toContain("Changed files");
    expect(commitCard?.textContent).toContain("2 files");
    expect(commitCard?.textContent).toContain("NEW");
    // Must not fabricate git diff line stats on commit file lists.
    expect(commitCard?.textContent).not.toMatch(/\+\d+\s*-\d+/);
  });

  it("places an answered question activity inside the turn when legacy turn.items is empty", () => {
    const activity: Activity = {
      activity_id: "act-q1",
      thread_id: "thread-1",
      turn_id: "turn-1",
      kind: "user_question",
      summary: "Answered question",
      payload: {
        questions: [{ text: "Deploy now?", answer: "Yes" }],
        answers: ["Yes"],
      },
      created_at: 1_700_000_005_000,
    };

    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ items: [] })]}
        activities={[activity]}
      />,
    );

    expect(container.querySelector("[data-question-reply]")).not.toBeNull();
    expect(screen.getByText("Deploy now?")).toBeInTheDocument();
    expect(screen.getByText("Yes")).toBeInTheDocument();
  });

  it("deduplicates user_question item vs activity, suppresses raw question tool, and hydrates subagent Task from launcher tool", async () => {
    const user = userEvent.setup();
    const questionTool: ToolCallProgress = {
      tool_call_id: "tc-q",
      name: "question",
      category: "unknown",
      title: null,
      status: "completed",
      input: JSON.stringify({
        questions: [{ header: "enableBanner", question: "Enable banner?" }],
      }),
      output_preview: null,
      blob_sha256: null,
      metadata: null,
    };
    const launcherTool: ToolCallProgress = {
      tool_call_id: "tc-sa",
      name: "subagent",
      category: "subagent",
      title: "Subagent",
      status: "completed",
      input: JSON.stringify({
        agent: "scout",
        description: "Review greeting, suggest banner",
        prompt: "Read-only: inspect src/greeting.ts and suggest one banner.",
      }),
      output_preview: null,
      blob_sha256: null,
      metadata: null,
    };
    const items: TurnItem[] = [
      {
        item_id: "i-qtool",
        ordinal: 0,
        kind: "tool_call",
        tool_call_id: "tc-q",
        created_at: 1_700_000_001_000,
      },
      {
        item_id: "i-q",
        ordinal: 1,
        kind: "user_question",
        approval_id: "app-q1",
        payload: {
          questions: [
            { id: "q0", text: "enableBanner", answer: "Enable banner" },
          ],
          answers: ["Enable banner"],
        },
        created_at: 1_700_000_002_000,
      },
      {
        item_id: "i-sa",
        ordinal: 2,
        kind: "subagent",
        subagent_id: "sa-1",
        created_at: 1_700_000_003_000,
      },
    ];
    const duplicateActivity: Activity = {
      activity_id: "act-q1",
      thread_id: "thread-1",
      turn_id: "turn-1",
      kind: "user_question",
      summary: "enableBanner",
      payload: {
        questions: [
          { id: "q0", text: "enableBanner", answer: "Enable banner" },
        ],
        answers: ["Enable banner"],
      },
      created_at: 1_700_000_002_500,
    };

    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ items, tool_calls: [questionTool, launcherTool] })]}
        activities={[duplicateActivity]}
        subagents={[
          makeSubagent({
            parent_tool_call_id: "tc-sa",
            title: "Review greeting, suggest banner",
          }),
        ]}
        onOpenSubagent={vi.fn()}
      />,
    );

    // Must render exactly one answered question row (no duplicate) and no raw question tool group.
    expect(container.querySelectorAll("[data-question-reply]")).toHaveLength(1);
    expect(container.querySelector('[data-tool-group="work"]')).toBeNull();

    // Subagent row resolves `agent: "scout"` -> "Delegated research" and shows Task + Result when expanded.
    const delegation = container.querySelector(
      '[data-subagent-delegation="sa-1"]',
    );
    expect(delegation).not.toBeNull();
    expect(delegation?.textContent).toContain("Delegated research");
    await user.click(
      within(delegation as HTMLElement).getByRole("button", {
        name: /Delegated research/i,
      }),
    );
    expect(delegation?.textContent).toContain("Task");
    expect(delegation?.textContent).toContain(
      "Read-only: inspect src/greeting.ts and suggest one banner.",
    );
    expect(delegation?.textContent).toContain("Result");
    expect(
      within(delegation as HTMLElement).getByRole("button", {
        name: "Open trace",
      }),
    ).toBeVisible();
  });
});
