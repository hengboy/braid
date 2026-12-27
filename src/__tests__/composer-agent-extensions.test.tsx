import type {
  AgentExtensionList,
  AgentTeamRunSummary,
  FileSearchResponse,
  HostDescriptor,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  composeExtensionMessage,
  filterAgentExtensions,
  matchExtensionTrigger,
  removeExtensionTokens,
  splitExtensionSegments,
} from "@/features/thread/agentExtensions";
import { Composer } from "@/features/thread/Composer";
import { makeHostDescriptor } from "./host-fixtures";

function providerSummary(
  providerId: string,
  displayName: string,
  modelId: string,
  modelLabel: string,
  supportsAgentExtensions: boolean,
): HostDescriptor["available_providers"][number] {
  return {
    provider_id: providerId,
    display_name: displayName,
    version: null,
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: false,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: supportsAgentExtensions,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: ["supervised", "full_access"],
    },
    models: [
      {
        model_id: modelId,
        display_name: modelLabel,
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ],
  };
}

function descriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: "host-1",
    display_name: "Local",
    server_version: "1",
    available_providers: [
      providerSummary("codex", "Codex", "codex-model-1", "Codex Model", true),
      providerSummary(
        "claude",
        "Claude",
        "claude-model-1",
        "Claude Model",
        true,
      ),
    ],
    capabilities: {
      supports_pty: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
    },
  });
}

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Slash menu",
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

function workspaceFixture(): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind: "worktree",
    status: "active",
    branch_name: "braid/slash",
    worktree_path: "/worktrees/braid/slash",
    created_at: 1,
    updated_at: 1,
  };
}

const extensionList: AgentExtensionList = {
  supported: true,
  extensions: [
    {
      kind: "skill",
      name: "bro",
      description: "Restate the last message in plain human language.",
      source: "user",
      invocation: "$bro",
    },
    {
      kind: "command",
      name: "review",
      description: "Review code for correctness and missing tests.",
      source: "project",
      invocation: "/prompts:review",
    },
  ],
};

function renderComposer(
  overrides: {
    onSubmit?: (draft: { text: string }) => void;
    onLoadAgentExtensions?: (providerId: string) => Promise<AgentExtensionList>;
    agentTeamRuns?: readonly AgentTeamRunSummary[];
    onSearchFiles?: (query: string) => Promise<FileSearchResponse>;
  } = {},
) {
  const onSubmit = overrides.onSubmit ?? vi.fn();
  const onLoadAgentExtensions =
    overrides.onLoadAgentExtensions ?? vi.fn(async () => extensionList);
  render(
    <Composer
      thread={threadFixture()}
      descriptor={descriptor()}
      running={false}
      onSubmit={onSubmit}
      workspace={workspaceFixture()}
      onLoadAgentExtensions={onLoadAgentExtensions}
      agentTeamRuns={overrides.agentTeamRuns}
      onSearchFiles={overrides.onSearchFiles}
    />,
  );
  return { onSubmit, onLoadAgentExtensions };
}

function agentTeamRunFixture(): AgentTeamRunSummary {
  return {
    run_id: "run-1",
    parent_thread_id: "thread-1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    role_id: "reviewer",
    title: "Review auth flow",
    provider: "claude",
    provider_session_id: null,
    model: "claude-sonnet-4-20250514",
    reasoning_effort: "high",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
    workspace_id: "ws-1",
    worktree_branch: null,
    worktree_merge_state: "none",
    merge_conflict: null,
    task_packet: {
      goal: "Review auth",
      read_scope: [],
      write_scope: [],
      anchor_refs: [],
      verify_commands: [],
      expected_verdict: null,
    },
    status: "running",
    verdict: null,
    result_summary: null,
    error_code: null,
    error_message: null,
    usage: null,
    changed_files: [],
    review_round: 0,
    summarized_to_lead: false,
    item_count: 0,
    last_sequence: 0,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_000_100,
    finished_at: null,
    parent_run_id: null,
    depth: 0,
    auto_feedback: false,
  };
}

describe("matchExtensionTrigger", () => {
  it("triggers on @ tokens but never on slashes, paths or emails", () => {
    expect(matchExtensionTrigger("@", 1)).toEqual({ start: 0, query: "" });
    expect(matchExtensionTrigger("@review", 7)).toEqual({
      start: 0,
      query: "review",
    });
    expect(matchExtensionTrigger("@skill:foo", 10)).toEqual({
      start: 0,
      query: "skill:foo",
    });
    expect(matchExtensionTrigger("run @rev", 8)).toEqual({
      start: 4,
      query: "rev",
    });
    expect(matchExtensionTrigger("line\n@review", 12)).toEqual({
      start: 5,
      query: "review",
    });
    expect(matchExtensionTrigger("@command:foo/bar", 16)).toEqual({
      start: 0,
      query: "command:foo/bar",
    });
    expect(matchExtensionTrigger("/", 1)).toBeNull();
    expect(matchExtensionTrigger("/review", 7)).toBeNull();
    expect(matchExtensionTrigger("/private/tmp/x", 14)).toBeNull();
    expect(matchExtensionTrigger("/Users/me/notes.md", 17)).toBeNull();
    expect(matchExtensionTrigger("see /Users/me/notes.md", 21)).toBeNull();
    expect(matchExtensionTrigger("word/notcommand", 15)).toBeNull();
    expect(matchExtensionTrigger("user@example.com", 16)).toBeNull();
    expect(matchExtensionTrigger("word@notcommand", 15)).toBeNull();
  });
});

describe("agent extension filtering", () => {
  it("matches only the type and name", () => {
    const names = (query: string) =>
      filterAgentExtensions(extensionList.extensions, query).map(
        (entry) => entry.name,
      );

    expect(names("skill")).toEqual(["bro"]);
    expect(names("BRO")).toEqual(["bro"]);
    expect(names("command")).toEqual(["review"]);
    // The description, source and provider invocation stay out of the search surface.
    expect(names("plain human")).toEqual([]);
    expect(names("user")).toEqual([]);
    expect(names("prompts:review")).toEqual([]);
  });
});

describe("composeExtensionMessage", () => {
  const review = extensionList.extensions[1];

  it("expands standalone tokens but not the prefix of a longer name", () => {
    expect(composeExtensionMessage("@command:review", [review])).toBe(
      "/prompts:review",
    );
    expect(composeExtensionMessage("@command:reviewer", [review])).toBe(
      "@command:reviewer",
    );
    expect(composeExtensionMessage("@command:reviews", [review])).toBe(
      "@command:reviews",
    );
  });

  it("expands every occurrence in place", () => {
    expect(
      composeExtensionMessage("one @command:review two @command:review", [
        review,
      ]),
    ).toBe("one /prompts:review two /prompts:review");
  });
});

describe("splitExtensionSegments", () => {
  const [skill, review] = extensionList.extensions;

  /** Compact description of one split, so an order change stays visible. */
  function shape(text: string): string[] {
    return splitExtensionSegments(text, extensionList.extensions).map(
      (segment) =>
        segment.kind === "text" ? `text:${segment.text}` : segment.entry.name,
    );
  }

  it("keeps plain text as one run", () => {
    expect(shape("just words")).toEqual(["text:just words"]);
    expect(shape("")).toEqual([]);
  });

  it("splits a token at the start, middle and end", () => {
    expect(shape("@command:review now")).toEqual(["review", "text: now"]);
    expect(shape("run @command:review now")).toEqual([
      "text:run ",
      "review",
      "text: now",
    ]);
    expect(shape("run @skill:bro")).toEqual(["text:run ", "bro"]);
  });

  it("splits every standalone occurrence", () => {
    expect(shape("@skill:bro then @skill:bro")).toEqual([
      "bro",
      "text: then ",
      "bro",
    ]);
  });

  it("leaves a token inside a longer name as text", () => {
    expect(shape("@command:reviewer")).toEqual(["text:@command:reviewer"]);
    expect(shape("x@command:review")).toEqual(["text:x@command:review"]);
  });

  it("keeps the longest token when two share a start", () => {
    const longer = { ...review, name: "review:deep" };
    const entries = [review, longer];
    expect(
      splitExtensionSegments("@command:review:deep now", entries).map(
        (segment) =>
          segment.kind === "text" ? `text:${segment.text}` : segment.entry.name,
      ),
    ).toEqual(["review:deep", "text: now"]);
    expect(skill.kind).toBe("skill");
  });
});

describe("removeExtensionTokens", () => {
  const review = extensionList.extensions[1];

  it("removes the token and one separator space, keeping other text", () => {
    expect(removeExtensionTokens("@command:review ", [review])).toBe("");
    expect(removeExtensionTokens("@command:review", [review])).toBe("");
    expect(removeExtensionTokens("run @command:review ", [review])).toBe("run");
    expect(removeExtensionTokens("run @command:review args", [review])).toBe(
      "run args",
    );
    expect(removeExtensionTokens("keep me", [review])).toBe("keep me");
  });
});

describe("composer agent extensions", () => {
  it("lists skills and commands with type, description and source", async () => {
    const user = userEvent.setup();
    const { onLoadAgentExtensions } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(list).getByRole("group", { name: "Skills" })).toBeVisible();
    expect(within(list).getByRole("group", { name: "Commands" })).toBeVisible();
    const rows = within(list).getAllByRole("option");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("@skill:bro");
    // The type prefix stays muted while the name carries the emphasis.
    expect(within(rows[0]).getByText("@skill:").className).toContain(
      "text-muted-foreground",
    );
    expect(within(rows[0]).getByText("bro").className).toContain(
      "font-semibold",
    );
    expect(rows[0]).toHaveTextContent(
      "Restate the last message in plain human language.",
    );
    expect(rows[1]).toHaveTextContent("@command:review");
    expect(rows[1]).toHaveTextContent(
      "Review code for correctness and missing tests.",
    );
    expect(onLoadAgentExtensions).toHaveBeenCalledWith("codex");
    // The description keeps its full text in the tooltip while the row
    // ellipsizes it.
    const description = within(rows[0]).getByTitle(
      "Restate the last message in plain human language.",
    );
    expect(description.className).toContain("truncate");
    expect(within(rows[0]).getByTitle("User")).toBeInTheDocument();
    expect(within(rows[1]).getByTitle("Project")).toBeInTheDocument();
    // The highlighted row stands out from its own hover tone with the outline
    // the sidebar uses for a selected conversation.
    expect(rows[0]).toHaveAttribute("aria-selected", "true");
    expect(rows[0].className).toContain("ring-1");

    expect(rows[1]).not.toHaveAttribute("aria-selected", "true");
    expect(rows[1].className).not.toContain("ring-1");
  });

  it("groups mixed extension kinds as Skills before Commands", async () => {
    const user = userEvent.setup();
    const mixed: AgentExtensionList = {
      supported: true,
      extensions: [extensionList.extensions[1], extensionList.extensions[0]],
    };
    renderComposer({
      onLoadAgentExtensions: vi.fn(async () => mixed),
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const skills = within(list).getByRole("group", { name: "Skills" });
    const commands = within(list).getByRole("group", { name: "Commands" });
    expect(
      within(skills).getByRole("option", { name: /@skill:bro/ }),
    ).toBeInTheDocument();
    expect(
      within(commands).getByRole("option", { name: /@command:review/ }),
    ).toBeInTheDocument();
    const options = within(list).getAllByRole("option");
    expect(options[0]).toHaveTextContent("@skill:bro");
    expect(options[1]).toHaveTextContent("@command:review");
  });

  it("lists existing Agent Team runs under Agents and inserts a reference pill", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer({
      agentTeamRuns: [agentTeamRunFixture()],
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const agents = within(list).getByRole("group", { name: "Agents" });
    const option = within(agents).getByRole("option", {
      name: /@Review auth flow \(Agent Team run run-1\)/,
    });
    expect(option).toHaveTextContent("Review auth flow");
    expect(option).toHaveTextContent(
      "reviewer · Running · claude/claude-sonnet-4-20250514",
    );
    await user.click(option);

    const pill = composer.querySelector(
      '[data-token="@Review auth flow (Agent Team run run-1)"]',
    );
    expect(pill).not.toBeNull();
    expect(pill).toHaveAttribute("data-extension-kind", "agent");
    await user.keyboard("please{Enter}");
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: "@Review auth flow (Agent Team run run-1) please",
      }),
    );
  });

  it("keeps Agents hidden until the thread has an existing Agent Team run", async () => {
    const user = userEvent.setup();
    renderComposer();
    await user.type(screen.getByLabelText("Message"), "@");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(list).queryByRole("group", { name: "Agents" })).toBeNull();
  });

  it("searches files for the @ query and inserts the matched path", async () => {
    const user = userEvent.setup();
    const onSearchFiles = vi.fn(
      async (query: string): Promise<FileSearchResponse> => ({
        entries: query.includes("app")
          ? [{ path: "src/app.ts", name: "app.ts" }]
          : [],
        truncated: false,
      }),
    );
    const { onSubmit } = renderComposer({ onSearchFiles });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@app");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const files = await within(list).findByRole("group", { name: "Files" });
    const option = within(files).getByRole("option", {
      name: "@src/app.ts",
    });
    await user.click(option);
    expect(onSearchFiles).toHaveBeenCalledWith("app");
    expect(composer.textContent).toBe("@src/app.ts ");
    await user.type(composer, "please{Enter}");
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "@src/app.ts please" }),
    );
  });

  it("filters as the query grows and inserts the visible token in place", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@rev");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(list).getAllByRole("option")).toHaveLength(1);
    await user.keyboard("{Enter}");

    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    // The token now renders in place as one atomic pill (icon + name) whose
    // serialized draft value is still the agent token.
    const pill = composer.querySelector('[data-token="@command:review"]');
    expect(pill).not.toBeNull();
    expect(pill).toHaveAttribute("data-extension-kind", "command");
    expect(composer.textContent).toBe("review ");
    // Still no pinned chip row beside the field.
    expect(screen.queryByTestId("composer-extensions")).toBeNull();
    expect(screen.queryByRole("button", { name: "Remove review" })).toBeNull();
  });

  it("keeps typed text separated from the token when text follows the trigger", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.click(composer);
    await user.keyboard("Please review  now");
    // Land between the two spaces, so the typed trigger is followed by text.
    await user.keyboard("{ArrowLeft}{ArrowLeft}{ArrowLeft}{ArrowLeft}");
    await user.keyboard(" @rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}");
    await user.keyboard("src{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: "Please review  /prompts:review src now",
      }),
    );
  });

  it("keeps a mid-message selection where the user typed it", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "Please review @rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}");

    expect(
      composer.querySelector('[data-token="@command:review"]'),
    ).not.toBeNull();
    expect(composer.textContent).toBe("Please review review ");
    await user.type(composer, "src/app.ts{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        text: "Please review /prompts:review src/app.ts",
      }),
    );
  });

  it("expands the selection to its agent-native invocation on send", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}");
    await user.type(composer, "src/app.ts{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "/prompts:review src/app.ts" }),
    );
  });

  it("navigates rows with the arrow keys before the field sends", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{ArrowDown}{Enter}");

    expect(
      composer.querySelector('[data-token="@command:review"]'),
    ).not.toBeNull();
  });

  it("refetches the catalog and clears the stale token after the agent changes", async () => {
    const user = userEvent.setup();
    const onLoadAgentExtensions = vi.fn(
      async (_providerId: string) => extensionList,
    );
    renderComposer({ onLoadAgentExtensions });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    expect(onLoadAgentExtensions).toHaveBeenCalledWith("codex");
    await user.keyboard("{Enter}");
    expect(
      composer.querySelector('[data-token="@command:review"]'),
    ).not.toBeNull();

    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = screen.getByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: /Claude/ }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(
      within(models).getByRole("option", { name: /Claude Model/ }),
    );

    // The previous provider's visible token and its separator are stripped, so
    // neither the pill nor a stale invocation-map entry survives the switch.
    expect(composer.querySelector("[data-token]")).toBeNull();
    expect(composer.textContent).toBe("");

    await user.type(composer, "@");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    expect(onLoadAgentExtensions).toHaveBeenLastCalledWith("claude");
  });

  it("keeps the @ menu closed for a slash or an absolute path", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    await user.type(composer, "private/tmp/x");
    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
  });

  it("keeps the @ menu closed when the provider cannot list extensions", async () => {
    const user = userEvent.setup();
    const onLoadAgentExtensions = vi.fn(async () => extensionList);
    render(
      <Composer
        thread={threadFixture()}
        descriptor={{
          ...descriptor(),
          available_providers: [
            providerSummary(
              "codex",
              "Codex",
              "codex-model-1",
              "Codex Model",
              false,
            ),
          ],
        }}
        running={false}
        onSubmit={vi.fn()}
        workspace={workspaceFixture()}
        onLoadAgentExtensions={onLoadAgentExtensions}
      />,
    );

    await user.type(screen.getByLabelText("Message"), "@");

    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    expect(onLoadAgentExtensions).not.toHaveBeenCalled();
  });
});
