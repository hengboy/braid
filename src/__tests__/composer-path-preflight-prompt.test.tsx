import type {
  AgentExtensionList,
  HostAccessScopeDefaults,
  HostDescriptor,
  PathPreflightResult,
  SessionAccessScope,
  Thread,
} from "@braid/protocol-ts";
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Composer } from "../features/thread/Composer";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { makeHostDescriptor } from "./host-fixtures";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const threadFixture: Thread = {
  thread_id: "thread-1",
  project_id: "project-1",
  workspace_id: "ws-1",
  title: "Isolation",
  status: "idle",
  provider: "codex",
  provider_session_id: null,
  model: "gpt-5",
  reasoning_effort: null,
  permission_mode: "full_access",
  interaction_mode: "normal",
  queue_held: false,
  last_event_seq: 0,
  updated_at: 1,
  queued_count: 0,
};

const projectFixture = {
  project_id: "project-1",
  name: "Demo",
  root_path: "/Users/me/demo",
  default_branch: "main",
  created_at: 1,
  updated_at: 1,
};

function scopeFixture(
  overrides: Partial<SessionAccessScope> = {},
): SessionAccessScope {
  return {
    thread_id: "thread-1",
    workspace_root: "/Users/me/worktree",
    isolation_mode: "strict",
    ssh_agent_access: false,
    capabilities: [],
    policy_epoch: 2,
    grants: [
      {
        grant_id: "grant-1",
        canonical_path: "/Users/me/projects/backend",
        is_directory: true,
        access_mode: "read_only",
        scope: "session",
        source: "pre_grant_panel",
        source_turn_id: null,
        policy_epoch: 1,
        created_at: 1,
        updated_at: 1,
      },
      {
        grant_id: "grant-2",
        canonical_path: "/Users/me/Documents/API-Specs",
        is_directory: true,
        access_mode: "read_write",
        scope: "session",
        source: "user_template",
        source_turn_id: null,
        policy_epoch: 2,
        created_at: 2,
        updated_at: 2,
      },
    ],
    ...overrides,
  };
}

function directoryGrant(canonicalPath: string) {
  return {
    grant_id: `grant:${canonicalPath}`,
    canonical_path: canonicalPath,
    is_directory: true,
    access_mode: "read_only" as const,
    scope: "session" as const,
    source: "pre_grant_panel" as const,
    source_turn_id: null,
    policy_epoch: 1,
    created_at: 1,
    updated_at: 1,
  };
}

function composerDescriptor(): HostDescriptor {
  return makeHostDescriptor({
    capabilities: {
      workspace_isolation: true,
      session_path_grants: true,
      sandbox_backend: "seatbelt",
    },
  });
}

function providerSummary(
  supportsAgentExtensions: boolean,
): HostDescriptor["available_providers"][number] {
  return {
    provider_id: "codex",
    display_name: "Codex",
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
        model_id: "gpt-5",
        display_name: "GPT-5",
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ],
  };
}

function extensionDescriptor(): HostDescriptor {
  return makeHostDescriptor({
    available_providers: [providerSummary(true)],
    capabilities: {
      supports_pty: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
    },
  });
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

function grantableResult(
  path: string,
  canonicalPath = path,
): PathPreflightResult {
  return {
    requested_path: path,
    canonical_path: canonicalPath,
    allowed: true,
    is_directory: false,
    rule: "grantable",
    reason: null,
  };
}

describe("composer path preflight prompt", () => {
  it("keeps an authorized path already in scope when host preflight answers grantable", async () => {
    const user = userEvent.setup();
    let resolvePreflight: (result: PathPreflightResult) => void = () =>
      undefined;
    const preflight = vi.fn(
      (_path: string) =>
        new Promise<PathPreflightResult>((resolve) => {
          resolvePreflight = resolve;
        }),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "open /Users/me/projects/backend/src/main.rs",
    );
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    await waitFor(() => expect(preflight).toHaveBeenCalledTimes(1));
    expect(preflight).toHaveBeenCalledWith(
      "/Users/me/projects/backend/src/main.rs",
    );
    await act(async () => {
      resolvePreflight(
        grantableResult("/Users/me/projects/backend/src/main.rs"),
      );
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("Unauthorized path")).not.toBeInTheDocument();
  });

  it("lets a host grantable answer win when the canonical path escapes the grant", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (_path: string) =>
      grantableResult(
        "/Users/me/projects/backend/escape",
        "/Users/me/secrets/escaped",
      ),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "open /Users/me/projects/backend/escape",
    );
    expect(
      await screen.findByRole("button", { name: "Allow RO" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Unauthorized path")).toBeInTheDocument();
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
  });

  it("keeps an authorized path already in scope when host preflight fails", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn().mockRejectedValue(new Error("offline"));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "open /Users/me/projects/backend/src/main.rs",
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledTimes(1));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(screen.queryByText(/Host preflight failed/)).not.toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
  });

  it("detects a granted directory with spaces and parentheses as one whole path", async () => {
    const user = userEvent.setup();
    const grantPath = "/Users/me/My Docs (2026)";
    const fullPath = "/Users/me/My Docs (2026)/spec.md";
    const preflight = vi.fn(async (path: string) => grantableResult(path));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture({ grants: [directoryGrant(grantPath)] })}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${fullPath}`,
    );
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(fullPath));
    await waitFor(() => expect(preflight).toHaveBeenCalledTimes(1));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("preflights sibling absolute paths separately when one is already granted", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (path: string) => grantableResult(path));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "compare /Users/me/projects/backend /tmp/other.txt",
    );
    await waitFor(() =>
      expect(preflight).toHaveBeenCalledWith("/tmp/other.txt"),
    );
    expect(preflight).not.toHaveBeenCalledWith(
      "/Users/me/projects/backend /tmp/other.txt",
    );
    expect(
      await screen.findByRole("button", { name: "Allow RO" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(screen.getByText("Unauthorized path")).toBeInTheDocument();
  });

  it("preflights a spaced continuation under a granted directory as already in scope", async () => {
    const user = userEvent.setup();
    const grantPath = "/Users/me/My Docs (2026)";
    const fullPath = "/Users/me/My Docs (2026)/sub folder/spec.md";
    const preflight = vi.fn(async (path: string) => grantableResult(path));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture({ grants: [directoryGrant(grantPath)] })}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${fullPath}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(fullPath));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("Unauthorized path")).not.toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
  });

  it("does not preflight incomplete slash shortcuts", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (path: string) => grantableResult(path));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "try /skill: /skill /command: /command now",
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 320));
    });
    expect(preflight).not.toHaveBeenCalled();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
  });

  it("labels an unauthorized grantable path and offers Allow RO", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (path: string) => grantableResult(path));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "open /Users/me/notes/spec.md",
    );
    expect(await screen.findByText("Unauthorized path")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Allow RO" }),
    ).toBeInTheDocument();
  });

  it("does not preflight the slash filter query while the extension menu is open", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (path: string) => grantableResult(path));
    const onLoadAgentExtensions = vi.fn(async () => extensionList);
    render(
      <Composer
        thread={threadFixture}
        descriptor={extensionDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onLoadAgentExtensions={onLoadAgentExtensions}
        onPreflightPath={preflight}
      />,
    );
    await user.type(screen.getByRole("textbox", { name: "Message" }), "/sk");
    expect(
      await screen.findByRole("listbox", { name: "Skills and commands" }),
    ).toBeInTheDocument();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 320));
    });
    expect(preflight).not.toHaveBeenCalled();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
  });

  it("does not preflight the rest of a path when the caret sits inside the slash token", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (path: string) => grantableResult(path));
    const onLoadAgentExtensions = vi.fn(async () => extensionList);
    render(
      <Composer
        thread={threadFixture}
        descriptor={extensionDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onLoadAgentExtensions={onLoadAgentExtensions}
        onPreflightPath={preflight}
      />,
    );
    const input = screen.getByRole("textbox", { name: "Message" });
    await user.type(input, "/tmp/foo");
    await user.keyboard("{ArrowLeft}{ArrowLeft}{ArrowLeft}{ArrowLeft}");
    expect(
      await screen.findByRole("listbox", { name: "Skills and commands" }),
    ).toBeInTheDocument();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 320));
    });
    expect(preflight).not.toHaveBeenCalled();
    expect(screen.queryByText("/foo")).not.toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("reconciles a draft host grantable answer with the draft authorized paths", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/data/file.txt";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method !== "path_preflight_check") {
        return undefined;
      }
      return {
        ok: true,
        data: grantableResult(path),
      };
    });
    const defaults: HostAccessScopeDefaults = {
      grants: [
        {
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: [],
      revision: 1,
      locked: false,
    };
    render(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn(async () => true)}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={defaults}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "path_preflight_check",
          thread_id: null,
          path,
        }),
      ),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("keeps a draft symlink escape grantable when the host canonical path leaves the draft grant", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/data/link";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method !== "path_preflight_check") {
        return undefined;
      }
      return {
        ok: true,
        data: grantableResult(path, "/Users/me/secrets/escaped"),
      };
    });
    const defaults: HostAccessScopeDefaults = {
      grants: [
        {
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: [],
      revision: 1,
      locked: false,
    };
    render(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn(async () => true)}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={defaults}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "path_preflight_check",
          thread_id: null,
          path,
        }),
      ),
    );
    expect(
      await screen.findByRole("button", { name: "Allow RO" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Unauthorized path")).toBeInTheDocument();
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
  });

  it("does not treat a trailing .. under a granted directory as already in scope", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/projects/backend/..";
    const preflight = vi.fn(async (candidate: string) =>
      grantableResult(candidate),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path));
    expect(
      await screen.findByRole("button", { name: "Allow RO" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Unauthorized path")).toBeInTheDocument();
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
  });

  it("does not preflight fragments of a URL-adjacent known spaced path", async () => {
    const user = userEvent.setup();
    const grantPath = "/Users/me/My Dir/notes (1)";
    const preflight = vi.fn(async (candidate: string) =>
      grantableResult(candidate),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture({ grants: [directoryGrant(grantPath)] })}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `see https://host.example${grantPath}/file.txt now`,
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 320));
    });
    expect(preflight).not.toHaveBeenCalled();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("Unauthorized path")).not.toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
  });

  it("keeps a granted path already in scope when host preflight reports path does not exist", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/data/src/new.ts";
    const preflight = vi.fn(async (candidate: string) => ({
      requested_path: candidate,
      canonical_path: "/Users/me/data/src/new.ts",
      allowed: false,
      is_directory: false,
      rule: "blocked" as const,
      reason: "path does not exist",
    }));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture({
          grants: [directoryGrant("/Users/me/data")],
        })}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("keeps a granted path blocked when the host canonical path escapes the grant", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/data/link/new.txt";
    const preflight = vi.fn(async (candidate: string) => ({
      requested_path: candidate,
      canonical_path: "/Users/me/secrets/new.txt",
      allowed: false,
      is_directory: false,
      rule: "blocked" as const,
      reason: "path does not exist",
    }));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture({
          grants: [directoryGrant("/Users/me/data")],
        })}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Blocked by host policy")).toBeInTheDocument();
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("keeps a locally authorized path blocked when host preflight reports it cannot be resolved", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/projects/backend/src/main.rs";
    const preflight = vi.fn(async (candidate: string) => ({
      requested_path: candidate,
      canonical_path: null,
      allowed: false,
      is_directory: false,
      rule: "blocked" as const,
      reason: "path cannot be resolved",
    }));
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Blocked by host policy")).toBeInTheDocument();
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("reconciles a draft host path-does-not-exist block with the draft authorized paths", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/data/src/new.ts";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method !== "path_preflight_check") {
        return undefined;
      }
      return {
        ok: true,
        data: {
          requested_path: path,
          canonical_path: null,
          allowed: false,
          is_directory: false,
          rule: "blocked",
          reason: "path does not exist",
        },
      };
    });
    const defaults: HostAccessScopeDefaults = {
      grants: [
        {
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: [],
      revision: 1,
      locked: false,
    };
    render(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn(async () => true)}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={defaults}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "path_preflight_check",
          thread_id: null,
          path,
        }),
      ),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("keeps a draft authorized path already in scope when preflight rejects", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/data/file.txt";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method === "path_preflight_check") {
        throw new Error("offline");
      }
      return undefined;
    });
    const defaults: HostAccessScopeDefaults = {
      grants: [
        {
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: [],
      revision: 1,
      locked: false,
    };
    render(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn(async () => true)}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={defaults}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "path_preflight_check",
          thread_id: null,
          path,
        }),
      ),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByText("Already in scope")).toBeInTheDocument();
    expect(screen.queryByText(/Host preflight failed/)).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("adds a draft child grant under an already-covered parent when its project card is clicked", async () => {
    const user = userEvent.setup();
    const childPath = "/Users/me/Documents/registered-project";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method !== "path_preflight_check") {
        return undefined;
      }
      return {
        ok: true,
        data: {
          requested_path: childPath,
          canonical_path: childPath,
          allowed: true,
          is_directory: true,
          rule: "already_covered",
          reason: null,
        },
      };
    });
    const defaults: HostAccessScopeDefaults = {
      grants: [
        {
          canonical_path: "/Users/me/Documents",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: [],
      revision: 1,
      locked: false,
    };
    render(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[
          projectFixture,
          {
            project_id: "project-2",
            name: "Registered",
            root_path: childPath,
            default_branch: "main",
            created_at: 1,
            updated_at: 1,
          },
        ]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn(async () => true)}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={defaults}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(
      within(popover).getByText("Authorized Paths (1)"),
    ).toBeInTheDocument();
    await user.click(within(popover).getByRole("button", { name: "Manage" }));
    await screen.findByRole("dialog", {
      name: "Authorized Paths & Capabilities",
    });
    await user.click(screen.getByRole("button", { name: "RW" }));
    await user.click(screen.getByRole("button", { name: /^Registered/ }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "path_preflight_check",
          thread_id: null,
          path: childPath,
        }),
      ),
    );
    const childCard = await screen.findByRole("button", {
      name: /^Registered/,
    });
    await waitFor(() =>
      expect(childCard).toHaveAttribute("aria-pressed", "true"),
    );
    expect(within(childCard).getByText("RW")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Done" }));
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const reopened = screen.getByTestId("composer-access-scope-popover");
    expect(
      within(reopened).getByText("Authorized Paths (2)"),
    ).toBeInTheDocument();
    const rows = within(reopened).getAllByTestId("access-scope-path-row");
    expect(rows).toHaveLength(2);
    const childRow = rows.find(
      (row) => row.querySelector(`[title="${childPath}"]`) !== null,
    );
    expect(childRow).toBeDefined();
    expect(
      within(childRow as HTMLElement).getByRole("button", {
        name: `Toggle access mode for ${childPath}`,
      }),
    ).toHaveTextContent("RW");
  });

  it("skips a missing draft child path already covered by a parent grant and leaves the draft untouched", async () => {
    const user = userEvent.setup();
    const missingPath = "/Users/me/Documents/missing-project";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method !== "path_preflight_check") {
        return undefined;
      }
      return {
        ok: true,
        data: {
          requested_path: missingPath,
          canonical_path: missingPath,
          allowed: true,
          is_directory: false,
          rule: "already_covered",
          reason: null,
        },
      };
    });
    const defaults: HostAccessScopeDefaults = {
      grants: [
        {
          canonical_path: "/Users/me/Documents",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: [],
      revision: 1,
      locked: false,
    };
    const workspaceProps = {
      thread: undefined,
      selectedProjectId: "project-1",
      projects: [
        projectFixture,
        {
          project_id: "project-2",
          name: "Missing",
          root_path: missingPath,
          default_branch: "main",
          created_at: 1,
          updated_at: 1,
        },
      ],
      turns: [],
      queuedTurns: [],
      approvals: [],
      onComposerSubmit: vi.fn(async () => true),
      onCommand,
      onGetBlob: async () => new Blob(),
      reviewOpen: false,
      onToggleReview: () => undefined,
      onUpdateHostAccessDefaults: vi.fn(),
    };
    const { rerender } = render(
      <ThreadWorkspace {...workspaceProps} hostAccessDefaults={defaults} />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(
      within(popover).getByText("Authorized Paths (1)"),
    ).toBeInTheDocument();
    await user.click(within(popover).getByRole("button", { name: "Manage" }));
    await screen.findByRole("dialog", {
      name: "Authorized Paths & Capabilities",
    });
    const missingCard = screen.getByRole("button", { name: /^Missing/ });
    expect(missingCard).toHaveAttribute("aria-pressed", "false");
    await user.click(missingCard);
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "path_preflight_check",
          thread_id: null,
          path: missingPath,
        }),
      ),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByRole("button", { name: /^Missing/ })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    await user.click(screen.getByRole("button", { name: "Done" }));

    rerender(
      <ThreadWorkspace
        {...workspaceProps}
        hostAccessDefaults={{
          ...defaults,
          revision: 2,
          grants: [
            ...defaults.grants,
            {
              canonical_path: "/Users/me/extra",
              is_directory: true,
              access_mode: "read_only",
            },
          ],
        }}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    await waitFor(() =>
      expect(screen.getByText("Authorized Paths (2)")).toBeInTheDocument(),
    );
  });

  it("keeps a draft modal custom-path verdict when a capability toggle rerenders the workspace", async () => {
    const user = userEvent.setup();
    const customPath = "/Users/me/custom-dir";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method !== "path_preflight_check") {
        return undefined;
      }
      return { ok: true, data: grantableResult(customPath) };
    });
    const preflightCalls = () =>
      onCommand.mock.calls.filter(
        ([command]) =>
          (command as Record<string, unknown>).method ===
          "path_preflight_check",
      );
    render(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn(async () => true)}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    await user.click(within(popover).getByRole("button", { name: "Manage" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Authorized Paths & Capabilities",
    });
    await user.type(
      within(dialog).getByRole("textbox", { name: "Custom path" }),
      customPath,
    );
    await waitFor(() => expect(preflightCalls()).toHaveLength(1), {
      timeout: 2000,
    });
    expect(
      await within(dialog).findByText("Will be added as RO"),
    ).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Add" })).toBeEnabled();

    await user.click(
      within(dialog).getByRole("button", { name: "Terminal Access" }),
    );
    expect(
      within(dialog).getByRole("button", { name: "Terminal Access" }),
    ).toHaveAttribute("aria-pressed", "true");
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 320));
    });
    expect(preflightCalls()).toHaveLength(1);
    expect(within(dialog).getByText("Will be added as RO")).toBeInTheDocument();
    expect(
      within(dialog).queryByText("Checking path…"),
    ).not.toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Add" })).toBeEnabled();
  });
});
