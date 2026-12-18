import type {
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
  title: "Provider preflight",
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

function scopeFixture(): SessionAccessScope {
  return {
    thread_id: "thread-1",
    workspace_root: "/Users/me/worktree",
    isolation_mode: "strict",
    ssh_agent_access: false,
    capabilities: [],
    policy_epoch: 1,
    grants: [],
  };
}

function providerSummary(
  providerId: string,
  displayName: string,
  modelId: string,
  modelLabel: string,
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
      supports_agent_extensions: false,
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

function twoProviderDescriptor(): HostDescriptor {
  return makeHostDescriptor({
    available_providers: [
      providerSummary("codex", "Codex", "gpt-5", "GPT-5"),
      providerSummary("claude", "Claude", "sonnet", "Sonnet"),
    ],
    capabilities: {
      workspace_isolation: true,
      session_path_grants: true,
      sandbox_backend: "seatbelt",
    },
  });
}

function grantableResult(path: string): PathPreflightResult {
  return {
    requested_path: path,
    canonical_path: path,
    allowed: true,
    is_directory: false,
    rule: "grantable",
    reason: null,
  };
}

function alreadyCoveredResult(path: string): PathPreflightResult {
  return {
    requested_path: path,
    canonical_path: path,
    allowed: true,
    is_directory: false,
    rule: "already_covered",
    reason: null,
  };
}

function blockedResult(path: string, reason: string): PathPreflightResult {
  return {
    requested_path: path,
    canonical_path: path,
    allowed: false,
    is_directory: false,
    rule: "blocked",
    reason,
  };
}

describe("composer provider-aware path preflight", () => {
  it("forwards the selected provider to onPreflightPath", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (path: string, _provider?: string) =>
      grantableResult(path),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={twoProviderDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    const path = "/Users/me/notes/spec.md";
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path, "codex"));
  });

  it("re-runs preflight with the switched provider from the model picker", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(async (path: string, _provider?: string) =>
      grantableResult(path),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={twoProviderDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    const path = "/Users/me/notes/spec.md";
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path, "codex"));

    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: "Claude" }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path, "claude"));
  });

  it("hides the previous provider's verdict while the switched provider preflight is pending", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/.claude/settings.json";
    let resolveClaude: (result: PathPreflightResult) => void = () => undefined;
    let resolveCodex: (result: PathPreflightResult) => void = () => undefined;
    const preflight = vi.fn(
      (candidate: string, provider?: string) =>
        new Promise<PathPreflightResult>((resolve) => {
          if (provider === "claude") {
            resolveClaude = resolve;
            return;
          }
          if (provider === "codex") {
            resolveCodex = resolve;
            return;
          }
          resolve(grantableResult(candidate));
        }),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={twoProviderDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: "Claude" }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path, "claude"));
    await act(async () => {
      resolveClaude(alreadyCoveredResult(path));
    });
    expect(await screen.findByText("Already in scope")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Models" }));
    const switchedAgents = await screen.findByRole("listbox", {
      name: "Agents",
    });
    await user.click(
      within(switchedAgents).getByRole("option", { name: "Codex" }),
    );
    const switchedModels = screen.getByRole("listbox", { name: "Models" });
    await user.click(
      within(switchedModels).getByRole("option", { name: "GPT-5" }),
    );

    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path, "codex"));
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
    expect(screen.getByText("Checking host policy…")).toBeInTheDocument();

    await act(async () => {
      resolveCodex(blockedResult(path, "another provider's configuration"));
    });
    expect(
      await screen.findByText("Blocked by host policy"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/another provider's configuration/),
    ).toBeInTheDocument();
    expect(screen.queryByText("Already in scope")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("does not confirm a previous provider's grantable verdict after switching providers", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/.claude/settings.json";
    let resolveCodex: (result: PathPreflightResult) => void = () => undefined;
    const preflight = vi.fn(
      (candidate: string, provider?: string) =>
        new Promise<PathPreflightResult>((resolve) => {
          if (provider === "codex") {
            resolveCodex = resolve;
            return;
          }
          resolve(grantableResult(candidate));
        }),
    );
    const onSubmit = vi.fn();
    render(
      <Composer
        thread={threadFixture}
        descriptor={twoProviderDescriptor()}
        running={false}
        onSubmit={onSubmit}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agents = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(agents).getByRole("option", { name: "Claude" }));
    const models = screen.getByRole("listbox", { name: "Models" });
    await user.click(within(models).getByRole("option", { name: "Sonnet" }));

    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      `open ${path}`,
    );
    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path, "claude"));
    await user.click(await screen.findByRole("button", { name: "Allow RO" }));
    expect(
      screen.getByText("Read-only access for this session"),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Models" }));
    const switchedAgents = await screen.findByRole("listbox", {
      name: "Agents",
    });
    await user.click(
      within(switchedAgents).getByRole("option", { name: "Codex" }),
    );
    const switchedModels = screen.getByRole("listbox", { name: "Models" });
    await user.click(
      within(switchedModels).getByRole("option", { name: "GPT-5" }),
    );

    await waitFor(() => expect(preflight).toHaveBeenCalledWith(path, "codex"));
    expect(
      screen.queryByText("Read-only access for this session"),
    ).not.toBeInTheDocument();
    expect(screen.getByText("Checking host policy…")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit.mock.calls[0]?.[0]).not.toHaveProperty(
      "confirmedPathGrants",
    );
    resolveCodex(blockedResult(path, "another provider's configuration"));
  });

  it("sends the selected provider with thread_id for an existing thread preflight", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/notes/spec.md";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method === "path_preflight_check") {
        return { ok: true, data: grantableResult(path) };
      }
      return undefined;
    });
    render(
      <ThreadWorkspace
        thread={threadFixture}
        descriptor={twoProviderDescriptor()}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        accessScope={scopeFixture()}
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
          thread_id: "thread-1",
          provider: "codex",
          path,
        }),
      ),
    );
  });

  it("keeps draft preflight host-level without a provider", async () => {
    const user = userEvent.setup();
    const path = "/Users/me/data/file.txt";
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method === "path_preflight_check") {
        return { ok: true, data: grantableResult(path) };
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
    const preflightCommand = onCommand.mock.calls
      .map(([command]) => command)
      .find((command) => command?.method === "path_preflight_check");
    expect(preflightCommand).not.toHaveProperty("provider");
  });
});
