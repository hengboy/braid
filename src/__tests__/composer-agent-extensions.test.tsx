import type {
  AgentExtensionList,
  HostDescriptor,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { filterAgentExtensions } from "@/features/thread/agentExtensions";
import { Composer } from "@/features/thread/Composer";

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
  return {
    host_id: "host-1",
    display_name: "Local",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "1",
    protocol_version: 1,
    min_compatible_protocol: 1,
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
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
      supports_sdk_bridge: false,
      supports_remote_fs: false,
      supports_diagnostics: false,
      supports_pr_sync: false,
      supports_handoff: false,
      supports_issue_sync: false,
    },
  };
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
    />,
  );
  return { onSubmit, onLoadAgentExtensions };
}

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

describe("composer agent extensions", () => {
  it("lists skills and commands with type, description and source", async () => {
    const user = userEvent.setup();
    const { onLoadAgentExtensions } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    const rows = within(list).getAllByRole("option");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("/skill:bro");
    // The type prefix stays muted while the name carries the emphasis.
    expect(within(rows[0]).getByText("/skill:").className).toContain(
      "text-muted-foreground",
    );
    expect(within(rows[0]).getByText("bro").className).toContain(
      "font-semibold",
    );
    expect(rows[0]).toHaveTextContent(
      "Restate the last message in plain human language.",
    );
    expect(rows[1]).toHaveTextContent("/command:review");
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
  });

  it("filters as the query grows and inserts an icon-and-name chip", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/rev");

    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(within(list).getAllByRole("option")).toHaveLength(1);
    await user.keyboard("{Enter}");

    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    expect(composer).toHaveValue("");
    expect(
      screen.getByRole("button", { name: "Remove review" }),
    ).toBeInTheDocument();
  });

  it("renders the selected skill and command as pills beside the text field", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}{Escape}");

    const pills = screen.getByTestId("composer-extensions");
    // The pill lives in the same row as the text field instead of a separate
    // block above the message content.
    expect(pills.parentElement).toBe(composer.parentElement);
    const pill = pills.querySelector('[data-extension-kind="command"]');
    expect(pill).not.toBeNull();
    // The styled pill names the command with an icon, not the raw `/command:`
    // token the agent receives.
    expect(within(pills).getByText("review").className).toContain(
      "font-medium",
    );
    expect(pills.textContent).not.toContain("/command:");
    expect(pill?.querySelector("svg")).not.toBeNull();
  });

  it("sends the agent-native invocation ahead of the draft", async () => {
    const user = userEvent.setup();
    const { onSubmit } = renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/rev");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{Enter}");
    await user.type(composer, "src/app.ts{Enter}");

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ text: "/prompts:review src/app.ts" }),
    );
  });

  it("navigates rows with the arrow keys before the textarea sends", async () => {
    const user = userEvent.setup();
    renderComposer();
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    await user.keyboard("{ArrowDown}{Enter}");

    expect(
      screen.getByRole("button", { name: "Remove review" }),
    ).toBeInTheDocument();
  });

  it("refetches the catalog after the selected agent changes", async () => {
    const user = userEvent.setup();
    const onLoadAgentExtensions = vi.fn(
      async (_providerId: string) => extensionList,
    );
    renderComposer({ onLoadAgentExtensions });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "/");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    expect(onLoadAgentExtensions).toHaveBeenCalledWith("codex");
    await user.keyboard("{Escape}");
    await user.clear(composer);

    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = screen.getByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: /Claude/ }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(
      within(models).getByRole("option", { name: /Claude Model/ }),
    );

    await user.type(composer, "/");
    await screen.findByRole("listbox", { name: "Skills and commands" });
    expect(onLoadAgentExtensions).toHaveBeenLastCalledWith("claude");
  });

  it("keeps the slash menu closed when the provider cannot list extensions", async () => {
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

    await user.type(screen.getByLabelText("Message"), "/");

    expect(
      screen.queryByRole("listbox", { name: "Skills and commands" }),
    ).toBeNull();
    expect(onLoadAgentExtensions).not.toHaveBeenCalled();
  });
});
